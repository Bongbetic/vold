//! Private paced production coordinator runner for reference measurement.
use std::{
    fs::File,
    io::{self, BufRead, Read, Write},
    os::fd::FromRawFd,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use vold::{
    cleanup::{Entry, Profile},
    pipeline::{
        private_result_stream, DaemonPipeline, FixtureCapture, StageCancellation, StageOutcome,
        StartOutcome,
    },
    supervision::Deadline,
};

fn pcm_duration(samples: usize) -> Option<Duration> {
    if samples > 120 * 16_000 {
        return None;
    }
    Some(Duration::from_nanos(
        (samples as u64).checked_mul(1_000_000_000)? / 16_000,
    ))
}
fn deadline() -> Deadline {
    Deadline(Instant::now() + Duration::from_secs(10))
}
fn socket_snapshot(runtime: &Path) -> serde_json::Value {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let state = |name: &str| -> Option<serde_json::Value> {
        let m = std::fs::symlink_metadata(runtime.join("vold").join(name)).ok()?;
        Some(
            serde_json::json!({"socket":m.file_type().is_socket(),"mode":m.mode() & 0o7777,"uid":m.uid(),"dev":m.dev(),"ino":m.ino()}),
        )
    };
    serde_json::json!({"asr":state("asr.sock"),"llm":state("llm.sock")})
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [home, runtime, worker, fd, profile, dictionary] = args.as_slice() else {
        return Err("invalid arguments".into());
    };
    if [home, runtime, worker, dictionary]
        .iter()
        .any(|p| !Path::new(p).is_absolute())
    {
        return Err("absolute paths required".into());
    }
    let fd: i32 = fd.to_str().ok_or("invalid fd")?.parse()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err("invalid fd".into());
    }
    let mut out = private_result_stream(unsafe { File::from_raw_fd(fd) })?;
    let profile = match profile.to_str() {
        Some("default") => Profile::Default,
        Some("code") => Profile::Code,
        Some("prompt") => Profile::Prompt,
        Some("document") => Profile::Document,
        _ => return Err("invalid profile".into()),
    };
    let dictionary_data = std::fs::read(dictionary)?;
    if dictionary_data.len() > 1_000_000 {
        return Err("dictionary too large".into());
    }
    let rows: Vec<(String, String)> = serde_json::from_slice(&dictionary_data)?;
    if rows.len() > 1000
        || rows
            .iter()
            .any(|(a, b)| a.is_empty() || b.is_empty() || a.len() > 1024 || b.len() > 1024)
    {
        return Err("invalid dictionary".into());
    }
    let entries = rows
        .into_iter()
        .map(|(a, b)| Entry::replacement(&a, &b))
        .collect();
    let runtime = Path::new(runtime);
    let mut daemon = DaemonPipeline::open_reference(
        Path::new(home),
        runtime,
        Path::new(worker),
        FixtureCapture::default(),
        profile,
        entries,
        deadline(),
    )?;
    let mut last_id = None;
    let mut last_terminal: Option<Instant> = None;
    let mut input = io::BufReader::new(io::stdin().lock());
    loop {
        let mut frame = Vec::new();
        let n = (&mut input).take(16_385).read_until(b'\n', &mut frame)?;
        if n == 0 {
            break;
        }
        if n > 16_384 || frame.last() != Some(&b'\n') {
            return Err("invalid frame".into());
        }
        let request: serde_json::Value = serde_json::from_slice(&frame)?;
        let id = request["id"].as_u64().ok_or("invalid id")?;
        if last_id.is_some_and(|last| id <= last) {
            return Err("invalid order".into());
        }
        last_id = Some(id);
        let path = PathBuf::from(request["pcm_path"].as_str().ok_or("invalid input")?);
        if !path.is_absolute() {
            return Err("invalid input".into());
        }
        let mode = request["mode"].as_str().ok_or("invalid mode")?;
        if mode != "dictation" && mode != "command" {
            return Err("invalid mode".into());
        }
        let cohort = request["cohort"].as_str().ok_or("invalid cohort")?;
        let mut idle_elapsed_ms = None;
        let mut unload_called = false;
        match cohort {
            "warm" => (),
            "controlled_cold" => {
                if last_terminal.is_none() {
                    return Err("missing prior utterance".into());
                }
                daemon.idle_unload(deadline())?;
                unload_called = true;
            }
            "actual_idle" => {
                let previous = last_terminal.ok_or("missing prior utterance")?;
                while previous.elapsed() < Duration::from_secs(600) {
                    daemon.tick(Instant::now(), deadline())?;
                    std::thread::sleep(Duration::from_millis(100));
                }
                daemon.tick(Instant::now(), deadline())?;
                idle_elapsed_ms = Some(previous.elapsed().as_millis());
            }
            _ => return Err("invalid cohort".into()),
        }
        let after_idle = socket_snapshot(runtime);
        let mut bytes = Vec::new();
        File::open(&path)?.take(3_840_001).read_to_end(&mut bytes)?;
        if bytes.len() > 3_840_000 || bytes.len() % 2 != 0 {
            bytes.fill(0);
            return Err("invalid PCM".into());
        }
        let mut samples: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|a| i16::from_le_bytes(*a))
            .collect();
        bytes.fill(0);
        let requested_samples = samples.len();
        let pace = pcm_duration(requested_samples).ok_or("invalid PCM")?;
        daemon
            .source_mut()
            .set_samples(std::mem::take(&mut samples))
            .map_err(|_| "fixture error")?;
        let trigger = Instant::now();
        if !matches!(daemon.start(id, deadline())?, StartOutcome::Recording) {
            return Err("pipeline unavailable".into());
        }
        let capture_start = Instant::now();
        let mut terminal = None;
        while capture_start.elapsed() < pace {
            daemon.tick(Instant::now(), deadline())?;
            if let Some((terminal_id, outcome)) = daemon.take_terminal() {
                if terminal_id != id {
                    return Err("terminal mismatch".into());
                }
                terminal = Some(outcome);
                break;
            }
            std::thread::sleep(
                pace.saturating_sub(capture_start.elapsed())
                    .min(Duration::from_millis(50)),
            );
        }
        let stopped = Instant::now();
        let capture_completed = terminal.is_none();
        let outcome = match terminal {
            Some(value) => value,
            None if mode == "command" => daemon.finish_command(
                id,
                request["source"].as_str(),
                &StageCancellation::default(),
            )?,
            None => daemon.finish_dictation(id, &StageCancellation::default())?,
        };
        let ended = Instant::now();
        last_terminal = Some(ended);
        let timing = daemon.stage_timing().unwrap_or_default();
        let (status, fallback_reason, raw_asr, text) = match outcome {
            StageOutcome::Delivered {
                utterance_id,
                fallback_reason,
            } if utterance_id == id => {
                let (raw_id, raw) = daemon.take_raw_asr().ok_or("missing ASR")?;
                let (text_id, text) = daemon.take_completion().ok_or("missing output")?;
                if raw_id != id || text_id != id {
                    return Err("result mismatch".into());
                }
                ("delivered", fallback_reason, Some(raw), Some(text))
            }
            StageOutcome::Cancelled => ("cancelled", None, None, None),
            StageOutcome::NoSpeech => ("no_speech", None, None, None),
            StageOutcome::DeviceDisconnected => ("device_disconnected", None, None, None),
            StageOutcome::AsrTimeout => ("asr_timeout", None, None, None),
            StageOutcome::CudaUnavailable => ("cuda_unavailable", None, None, None),
            StageOutcome::AsrCrashed => ("asr_crashed", None, None, None),
            _ => ("failed", None, None, None),
        };
        let stage2_us = timing
            .stage2_done
            .and_then(|t| t.checked_duration_since(stopped))
            .map(|d| d.as_micros());
        let chunks = daemon
            .stage_chunk_durations()
            .map(|values| values.iter().map(|d| d.as_micros()).collect::<Vec<_>>());
        let record = serde_json::json!({"utterance_id":id,"status":status,"raw_asr":raw_asr,"text":text,"fallback_reason":fallback_reason,"total_chunks":timing.total_chunks,"fallback_chunks":timing.fallback_chunks,"post_vad_ms":timing.post_vad.as_millis(),"asr_ms":timing.asr.as_millis(),"cleanup_ms":timing.cleanup.as_millis(),"stop_to_stage2_done_us":stage2_us,"chunk_durations_us":chunks,"stop_to_terminal_ms":ended.duration_since(stopped).as_millis(),"trigger_to_terminal_ms":ended.duration_since(trigger).as_millis(),"capture_completed":capture_completed,"requested_samples":requested_samples,"paced_capture_us":stopped.duration_since(capture_start).as_micros(),"mode":mode,"cohort":cohort,"idle_elapsed_ms":idle_elapsed_ms,"unload_api_called":unload_called,"unload_confirmed":serde_json::Value::Null,"socket_after_idle":after_idle});
        serde_json::to_writer(&mut out, &record)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    daemon.shutdown()?;
    Ok(())
}
fn main() {
    if run().is_err() {
        eprintln!("paced reference failed");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcm_duration_uses_actual_16khz_sample_count() {
        assert_eq!(pcm_duration(1600), Some(Duration::from_millis(100)));
        assert_eq!(pcm_duration(80_000), Some(Duration::from_secs(5)));
        assert_eq!(
            pcm_duration(1),
            Some(Duration::from_micros(62) + Duration::from_nanos(500))
        );
        assert_eq!(pcm_duration(120 * 16_000 + 1), None);
    }
}
