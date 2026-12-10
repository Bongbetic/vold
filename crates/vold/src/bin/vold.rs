#[cfg(feature = "native-capture")]
fn reference() -> Result<(), ()> {
    use serde::Deserialize;
    use std::{
        fs::File,
        io::{BufRead, BufReader, Read, Write},
        os::fd::{FromRawFd, RawFd},
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };
    use vold::{
        cleanup::Profile,
        pipeline::{
            private_result_stream, reference_profile, DaemonPipeline, FixtureCapture,
            ReferenceRunner,
        },
        supervision::Deadline,
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        id: u64,
        pcm_path: PathBuf,
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (home, runtime, worker, result_fd, mut single, profile) = match args.as_slice() {
        [mode, home, runtime, worker, fd] if mode == "--reference-stream" => {
            (home, runtime, worker, fd, None, Profile::Default)
        }
        [mode, home, runtime, worker, fd, profile] if mode == "--reference-stream" => (
            home,
            runtime,
            worker,
            fd,
            None,
            reference_profile(profile.to_str().ok_or(())?).ok_or(())?,
        ),
        [mode, home, runtime, worker, pcm, fd] if mode == "--reference-pcm" => (
            home,
            runtime,
            worker,
            fd,
            Some(Request {
                id: 1,
                pcm_path: pcm.into(),
            }),
            Profile::Default,
        ),
        _ => return Err(()),
    };
    let one_shot = single.is_some();
    let fd: RawFd = result_fd.to_str().ok_or(())?.parse().map_err(|_| ())?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(());
    }
    // Ownership and close-on-exec are established before any worker launch.
    let mut output = private_result_stream(unsafe { File::from_raw_fd(fd) }).map_err(|_| ())?;
    let deadline = || Deadline(Instant::now() + Duration::from_secs(10));
    let pipeline = DaemonPipeline::open_reference(
        Path::new(home),
        Path::new(runtime),
        Path::new(worker),
        FixtureCapture::default(),
        profile,
        vec![],
        deadline(),
    )
    .map_err(|_| ())?;
    let mut runner = ReferenceRunner::new(pipeline);
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<Request, ()>>(1);
    if !one_shot {
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            let mut input = BufReader::new(stdin.lock());
            loop {
                let mut frame = Vec::new();
                let read = (&mut input).take(16_385).read_until(b'\n', &mut frame);
                let request = match read {
                    Ok(0) => break,
                    Ok(n) if n <= 16_384 && frame.last() == Some(&b'\n') => {
                        serde_json::from_slice::<Request>(&frame).map_err(|_| ())
                    }
                    _ => Err(()),
                };
                let invalid = request.is_err();
                if tx.send(request).is_err() || invalid {
                    break;
                }
            }
        });
    }
    let mut last_id = None;
    loop {
        let request = if let Some(request) = single.take() {
            request
        } else if one_shot {
            break;
        } else {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(request) => request?,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    runner.tick(Instant::now(), deadline()).map_err(|_| ())?;
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        };
        if last_id.is_some_and(|id| request.id <= id) {
            return Err(());
        }
        last_id = Some(request.id);
        if !request.pcm_path.is_absolute() {
            return Err(());
        }
        let mut bytes = Vec::new();
        File::open(&request.pcm_path)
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
        let result = runner
            .process(request.id, samples, deadline())
            .map_err(|_| ())?;
        serde_json::to_writer(&mut output, &result).map_err(|_| ())?;
        output.write_all(b"\n").map_err(|_| ())?;
        output.flush().map_err(|_| ())?;
    }
    runner.shutdown().map_err(|_| ())
}

fn main() {
    #[cfg(feature = "native-capture")]
    if reference().is_ok() {
        return;
    }
    eprintln!("vold: pipeline unavailable");
    std::process::exit(1);
}
