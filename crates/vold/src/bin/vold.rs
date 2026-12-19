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

fn default_paths() -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
    let config_path = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("vold")
        .join("config.toml");
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"))
        .join("vold");
    let data_dir = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("vold");
    (config_path, runtime_dir, data_dir)
}

fn run_daemon(args: &[std::ffi::OsString]) -> Result<(), String> {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use vold::config::VoldConfig;
    use vold::daemon::DesktopDaemon;
    use vold::delivery::{
        probe_data_control_protocols, SystemDirectTyper, WaylandClipboardAdapter,
    };
    use vold::ipc::{ensure_private_dir, ControlServer, EventBroadcaster};
    use vold::session::{
        EvdevPttSource, NiriClientConfig, NiriSessionClient, PttEvent, PttInputSource,
        SessionCache, SessionSource,
    };
    use vold::store::SqliteStore;

    let (mut config_path, mut runtime_dir, mut data_dir) = default_paths();
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--config") if i + 1 < args.len() => {
                config_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            Some("--runtime-dir") if i + 1 < args.len() => {
                runtime_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            Some("--data-dir") if i + 1 < args.len() => {
                data_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            _ => return Err("invalid daemon arguments".into()),
        }
    }

    // Fail closed if compositor lacks Wayland data-control protocol (`AT-54`).
    let protocols = probe_data_control_protocols().unwrap_or_default();
    if protocols.is_empty() {
        return Err("DATA_CONTROL_UNAVAILABLE".into());
    }

    let config = VoldConfig::load_or_default(&config_path)?;
    ensure_private_dir(&runtime_dir).map_err(|e| e.to_string())?;
    ensure_private_dir(&data_dir).map_err(|e| e.to_string())?;

    let ctl_server =
        ControlServer::bind(&runtime_dir.join("ctl.sock")).map_err(|e| e.to_string())?;
    let events =
        EventBroadcaster::bind(&runtime_dir.join("events.sock")).map_err(|e| e.to_string())?;
    let store = SqliteStore::open(&data_dir.join("vold.db")).map_err(|e| e.to_string())?;
    let clipboard = WaylandClipboardAdapter::connect().map_err(|e| e.to_string())?;
    let typer = SystemDirectTyper::detect_from_path();

    let mut niri_client = std::env::var_os("NIRI_SOCKET")
        .filter(|s| !s.is_empty())
        .and_then(|sock| {
            let mut cfg = NiriClientConfig::new(PathBuf::from(sock));
            cfg.layer_poll_interval = if config.privacy.layer_poll_interval_ms > 0 {
                Some(Duration::from_millis(config.privacy.layer_poll_interval_ms))
            } else {
                None
            };
            NiriSessionClient::connect(cfg).ok()
        });
    let session = niri_client
        .as_ref()
        .and_then(|c| c.snapshot().ok())
        .map(SessionCache::from_snapshot)
        .unwrap_or_else(|| SessionCache::new(false));

    let mut ptt = EvdevPttSource::new(config.to_ptt_config()).ok();
    if ptt
        .as_ref()
        .is_none_or(|p| p.filter().attached_count() == 0)
    {
        eprintln!("WARN: PTT_DEVICE_NOT_FOUND");
    }

    let mut daemon = DesktopDaemon::new(config, session, clipboard, typer, events, store)
        .map_err(|e| e.to_string())?;

    loop {
        let _ = daemon.events.accept_subscribers();
        let _ = ctl_server.poll_once(&mut daemon);
        if let Some(client) = niri_client.as_mut() {
            while let Ok(Some(update)) = client.next_update() {
                daemon.on_session_update(update);
            }
            if let Ok(Some(update)) = client.poll_layers_if_due(Instant::now()) {
                daemon.on_session_update(update);
            }
        }
        if let Some(source) = ptt.as_mut() {
            while let Ok(Some(ev)) = source.next_event() {
                match ev {
                    PttEvent::Pressed => {
                        let _ = daemon.trigger_ptt_press();
                    }
                    PttEvent::Released => {
                        let _ = daemon.trigger_ptt_release();
                    }
                    PttEvent::DeviceMissing => {
                        eprintln!("WARN: PTT_DEVICE_NOT_FOUND");
                    }
                    PttEvent::DeviceDisconnected | PttEvent::WakeFromSuspend => {
                        let _ = daemon.policy.handle_wake_from_suspend();
                    }
                    PttEvent::DeviceRecovered => {}
                }
            }
        }
        let _ = daemon.tick_pending_restore(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let is_reference = args
        .first()
        .is_some_and(|a| a == "--reference-stream" || a == "--reference-pcm");
    if is_reference {
        #[cfg(feature = "native-capture")]
        if reference().is_ok() {
            return;
        }
        eprintln!("vold: pipeline unavailable");
        std::process::exit(1);
    }

    if let Err(err) = run_daemon(&args) {
        eprintln!("ERROR: {err}");
        std::process::exit(1);
    }
}
