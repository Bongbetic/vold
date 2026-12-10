#[cfg(feature = "native-capture")]
fn reference() -> Result<(), ()> {
    use std::{
        fs::File,
        io::{Read, Write},
        os::fd::{FromRawFd, RawFd},
        path::Path,
        time::{Duration, Instant},
    };
    use vold::{
        cleanup::Profile,
        pipeline::{DaemonPipeline, FixtureCapture, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [mode, home, runtime, worker, pcm, result_fd] = args.as_slice() else {
        return Err(());
    };
    if mode != "--reference-pcm" {
        return Err(());
    }
    let fd: RawFd = result_fd.to_str().ok_or(())?.parse().map_err(|_| ())?;
    if fd < 3 {
        return Err(());
    }
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || flags & libc::O_ACCMODE == libc::O_RDONLY {
        return Err(());
    }
    let mut bytes = Vec::new();
    File::open(Path::new(pcm))
        .map_err(|_| ())?
        .take(3_840_001)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() > 3_840_000 || bytes.len() % 2 != 0 {
        bytes.fill(0);
        return Err(());
    }
    let samples = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    bytes.fill(0);
    let deadline = || Deadline(Instant::now() + Duration::from_secs(10));
    let mut pipeline = DaemonPipeline::open_reference(
        Path::new(home),
        Path::new(runtime),
        Path::new(worker),
        FixtureCapture::default(),
        Profile::Default,
        vec![],
        deadline(),
    )
    .map_err(|_| ())?;
    pipeline.source_mut().set_samples(samples).map_err(|_| ())?;
    if pipeline.start(1, deadline()).map_err(|_| ())? != StartOutcome::Recording {
        return Err(());
    }
    let outcome = pipeline
        .finish_dictation(1, &StageCancellation::default())
        .map_err(|_| ())?;
    let result = match outcome {
        StageOutcome::Delivered {
            fallback_reason, ..
        } => {
            let text = pipeline
                .destination()
                .and_then(|d| d.completions.last())
                .filter(|(id, _)| *id == 1)
                .map(|(_, text)| text)
                .ok_or(())?;
            serde_json::json!({"status":"delivered", "text": text, "fallback_reason":fallback_reason})
        }
        StageOutcome::Cancelled => serde_json::json!({"status":"cancelled"}),
        StageOutcome::AsrTimeout => serde_json::json!({"status":"asr_timeout"}),
        StageOutcome::CudaUnavailable => serde_json::json!({"status":"cuda_unavailable"}),
        StageOutcome::AsrCrashed => serde_json::json!({"status":"asr_crashed"}),
        _ => serde_json::json!({"status":"failed"}),
    };
    pipeline.shutdown().map_err(|_| ())?;
    // The calling reference harness supplies and owns this dedicated result stream.
    let mut output = unsafe { File::from_raw_fd(fd) };
    serde_json::to_writer(&mut output, &result).map_err(|_| ())?;
    output.write_all(b"\n").map_err(|_| ())?;
    Ok(())
}

fn main() {
    #[cfg(feature = "native-capture")]
    if reference().is_ok() {
        return;
    }
    eprintln!("vold: pipeline unavailable");
    std::process::exit(1);
}
