use std::{
    collections::VecDeque,
    ffi::OsStr,
    fs::{self, File},
    io::Write,
    os::fd::{AsRawFd, FromRawFd},
    path::PathBuf,
    time::{Duration, Instant},
};
use vold::{
    capture::{silero::SileroVad, CaptureSource, SourceError, SpeechDetector},
    cleanup::Profile,
    models::ModelStore,
    pipeline::{
        private_result_stream, DaemonPipeline, StageCancellation, StageOutcome, StartOutcome,
    },
    supervision::Deadline,
};
struct Audio(VecDeque<Vec<i16>>);
impl CaptureSource for Audio {
    fn start(&mut self) -> Result<(), SourceError> {
        Ok(())
    }
    fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
        self.0.pop_front().ok_or(SourceError::InvalidBuffer)
    }
    fn cancel(&mut self) -> Result<(), SourceError> {
        Ok(())
    }
}
struct Vad {
    first: bool,
    real: SileroVad,
}
impl SpeechDetector for Vad {
    fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
        if std::mem::take(&mut self.first) {
            assert_eq!(samples.len(), 80_000);
            return Ok(samples.to_vec());
        }
        self.real.speech(samples)
    }
}
fn monotonic_ns() -> u128 {
    let mut stamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut stamp) },
        0
    );
    stamp.tv_sec as u128 * 1_000_000_000 + stamp.tv_nsec as u128
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [fixture_home, runtime, switch, pcm, output_fd] = args.as_slice() else {
        return Err("expected four paths and result fd".into());
    };
    let fd: i32 = output_fd.to_str().ok_or("invalid fd")?.parse()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err("invalid fd".into());
    }
    let mut output = private_result_stream(unsafe { File::from_raw_fd(fd) })?;
    let generation = ModelStore::production(fixture_home)
        .and_then(|store| store.verified_generation())
        .map_err(|_| "verified fixture missing")?;
    let loader = |name: &str| -> Result<String, &str> {
        let fd = generation
            .artifact_fd(OsStr::new(name))
            .ok_or("artifact missing")?;
        Ok(format!("/proc/self/fd/{}", fd.as_raw_fd()))
    };
    let vad = Vad {
        first: true,
        real: SileroVad::open(
            &loader("libonnxruntime.so.1.22.0")?,
            &loader("silero_vad-v5.1.2.onnx")?,
        )?,
    };
    let input = fs::read(pcm)?;
    if input.len() > 3_840_000 || input.len() % 2 != 0 {
        return Err("invalid fixture".into());
    }
    let mut clip = vec![0; 2048];
    clip.extend(
        input
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]])),
    );
    clip.extend([0; 4096]);
    let capture = Audio(VecDeque::from([vec![10; 80_000], clip]));
    let deadline = || Deadline(Instant::now() + Duration::from_secs(10));
    let mut daemon = DaemonPipeline::open(
        fixture_home,
        runtime,
        switch,
        capture,
        vad,
        Profile::Default,
        vec![],
        deadline(),
    )?;
    assert_eq!(daemon.start(101, deadline())?, StartOutcome::Recording);
    let first = daemon.finish_dictation(101, &StageCancellation::default())?;
    let timed_out_at = monotonic_ns();
    assert!(
        matches!(first, StageOutcome::AsrTimeout),
        "expected the timeout outcome"
    );
    assert!(!runtime.join("vold/tmp/101.pcm").exists());
    assert!(daemon.take_completion().is_none());
    let received: u128 = fs::read_to_string(runtime.join("stall-request.ns"))?
        .trim()
        .parse()?;
    let elapsed = timed_out_at
        .checked_sub(received)
        .ok_or("unexpected monotonic timing")?;
    let stage_duration = daemon.stage_timing().ok_or("missing ASR stage timing")?.asr;
    assert_eq!(
        daemon.start(102, deadline())?,
        StartOutcome::Recording,
        "next trigger was not accepted"
    );
    let second = daemon.finish_dictation(102, &StageCancellation::default())?;
    let StageOutcome::Delivered {
        utterance_id: 102,
        fallback_reason,
    } = second
    else {
        let _kind = match second {
            StageOutcome::AsrTimeout => "asr_timeout",
            StageOutcome::AsrCrashed => "asr_crashed",
            StageOutcome::AsrFailed => "asr_failed",
            StageOutcome::CudaUnavailable => "cuda_unavailable",
            StageOutcome::Cancelled => "cancelled",
            StageOutcome::NoSpeech => "no_speech",
            StageOutcome::DeviceDisconnected => "device_disconnected",
            StageOutcome::CleanupFailed => "cleanup_failed",
            StageOutcome::Delivered { .. } => "uncorrelated",
            _ => "command_error",
        };
        return Err("the second dictation did not deliver".into());
    };
    assert!(daemon
        .take_raw_asr()
        .is_some_and(|(id, text)| id == 102 && !text.trim().is_empty()));
    assert!(daemon
        .take_completion()
        .is_some_and(|(id, text)| id == 102 && !text.trim().is_empty()));
    assert!(!runtime.join("vold/tmp/102.pcm").exists());
    assert!(runtime.join("real-worker-exec").exists());
    daemon.shutdown()?;
    assert!(!runtime.join("vold/asr.sock").exists() && !runtime.join("vold/llm.sock").exists());
    if elapsed > 4_000_000_000 || stage_duration > Duration::from_secs(4) {
        return Err("request-to-terminal duration exceeded 4000 ms".into());
    }
    serde_json::to_writer(
        &mut output,
        &serde_json::json!({
            "kind":"native_at49", "request_to_terminal_us":elapsed / 1000,
            "asr_stage_us":stage_duration.as_micros(), "first_status":"asr_timeout",
            "first_pcm_removed":true, "next_start":"recording", "second_status":"delivered",
            "second_fallback":fallback_reason, "real_worker_exec":true,
            "second_pcm_removed":true, "sockets_removed":true
        }),
    )?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}
