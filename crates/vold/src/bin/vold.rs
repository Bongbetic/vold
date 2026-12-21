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

static SHUTDOWN_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(feature = "native-capture")]
fn resolve_helper_binary(name: &str) -> Option<std::path::PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(feature = "native-capture")]
fn map_start_outcome(outcome: vold::pipeline::StartOutcome) -> vold_contract::Outcome {
    use vold::pipeline::StartOutcome;
    use vold_contract::Outcome;
    match outcome {
        StartOutcome::MicUnavailable => Outcome::MicUnavailable,
        StartOutcome::CudaUnavailable => Outcome::CudaUnavailable,
        StartOutcome::AsrTimeout => Outcome::AsrTimeout,
        StartOutcome::AsrCrashed | StartOutcome::AsrFailed | StartOutcome::Busy => {
            Outcome::AsrCrash
        }
        StartOutcome::Recording => Outcome::NoSpeech,
    }
}

#[cfg(feature = "native-capture")]
fn map_stage_outcome(outcome: &vold::pipeline::StageOutcome) -> vold_contract::Outcome {
    use vold::cleanup::CommandFailure;
    use vold::pipeline::StageOutcome;
    use vold_contract::Outcome;
    match outcome {
        StageOutcome::NoSpeech => Outcome::NoSpeech,
        StageOutcome::DeviceDisconnected => Outcome::DeviceDisconnected,
        StageOutcome::AsrTimeout => Outcome::AsrTimeout,
        StageOutcome::CudaUnavailable => Outcome::CudaUnavailable,
        StageOutcome::AsrCrashed | StageOutcome::AsrFailed | StageOutcome::CleanupFailed => {
            Outcome::AsrCrash
        }
        StageOutcome::Cancelled => Outcome::Cancelled,
        StageOutcome::CommandFailed(CommandFailure::Timeout) => Outcome::CommandTimeout,
        StageOutcome::CommandFailed(CommandFailure::Unavailable) => Outcome::LlmUnavailable,
        StageOutcome::CommandFailed(CommandFailure::SelectionTooLarge) => {
            Outcome::SelectionTooLarge
        }
        StageOutcome::CommandFailed(CommandFailure::Truncated | CommandFailure::InvalidOutput) => {
            Outcome::CommandInvalidOutput
        }
        StageOutcome::CommandFailed(CommandFailure::Cancelled) => Outcome::Cancelled,
        StageOutcome::Delivered { .. } => Outcome::PasteDispatched,
    }
}

#[cfg(feature = "native-capture")]
type NativePipeline = vold::pipeline::DaemonPipeline<
    vold::capture::pipewire_input::PipeWireSource,
    vold::capture::silero::SileroVad,
>;

#[cfg(feature = "native-capture")]
struct WorkerResult {
    pipeline: NativePipeline,
    utterance_id: u64,
    outcome: vold::pipeline::StageOutcome,
    final_text: Option<String>,
    raw_asr: Option<String>,
    fallback_chunks: u32,
    total_chunks: u32,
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
    let mut no_pipeline = false;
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
            Some("--no-pipeline") => {
                no_pipeline = true;
                i += 1;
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
    config.validate()?;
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
        .map(|c| c.cache().clone())
        .unwrap_or_else(|| SessionCache::new(false));

    let mut ptt = EvdevPttSource::new(config.to_ptt_config()).ok();
    let mut ptt_missing_warned = false;
    if ptt
        .as_ref()
        .is_none_or(|p| p.filter().attached_count() == 0)
    {
        eprintln!("WARN: PTT_DEVICE_NOT_FOUND");
        ptt_missing_warned = true;
    }

    let mut daemon = DesktopDaemon::new(config, session, clipboard, typer, events, store)
        .map_err(|e| e.to_string())?;
    daemon.set_config_path(config_path);

    SHUTDOWN_REQUESTED.store(false, std::sync::atomic::Ordering::SeqCst);
    // SAFETY: `handle_shutdown_signal` only stores to an `AtomicBool`.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
    }

    #[cfg(feature = "native-capture")]
    let mut pipeline_slot: Option<NativePipeline> = if no_pipeline {
        None
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let runtime_root = runtime_dir.parent().map(PathBuf::from);
        let asr_exe = resolve_helper_binary("vold-asr");
        let capture_helper = resolve_helper_binary("vold-capture-helper");
        match (home, runtime_root, asr_exe, capture_helper) {
            (Some(h), Some(rr), Some(asr), Some(helper)) => {
                let warmup_timeout = Duration::from_millis(daemon.config.asr.warmup_timeout_ms);
                let idle_unload = (daemon.config.general.idle_unload_sec > 0)
                    .then(|| Duration::from_secs(daemon.config.general.idle_unload_sec));
                let deadline = vold::supervision::Deadline(Instant::now() + warmup_timeout);
                match vold::pipeline::DaemonPipeline::open_native(
                    &h,
                    &rr,
                    &asr,
                    &helper,
                    vold::cleanup::Profile::Default,
                    Vec::new(),
                    deadline,
                ) {
                    Ok(p) => {
                        let mut p = p.with_idle_unload(idle_unload);
                        if let Err(err) = p.prewarm(
                            vold::supervision::Deadline(Instant::now() + warmup_timeout),
                            daemon.config.cleanup_llm.enabled,
                        ) {
                            eprintln!("WARN: PREWARM_FAILED ({})", err.kind());
                        }
                        Some(p)
                    }
                    Err(err) => {
                        eprintln!("WARN: PIPELINE_UNAVAILABLE ({})", err.kind());
                        None
                    }
                }
            }
            _ => {
                eprintln!("WARN: PIPELINE_UNAVAILABLE (missing helper binaries or paths)");
                None
            }
        }
    };
    #[cfg(not(feature = "native-capture"))]
    let _ = no_pipeline;

    #[cfg(feature = "native-capture")]
    let mut active_capture_uid: Option<u64> = None;
    #[cfg(feature = "native-capture")]
    let mut cancel_token: Option<std::sync::Arc<vold::pipeline::StageCancellation>> = None;
    #[cfg(feature = "native-capture")]
    let mut worker_rx: Option<std::sync::mpsc::Receiver<WorkerResult>> = None;
    #[cfg(feature = "native-capture")]
    let mut last_tick = Instant::now();
    #[cfg(feature = "native-capture")]
    let mut last_level_emit: Option<Instant> = None;
    let mut paste_deadline: Option<Instant> = None;

    while !SHUTDOWN_REQUESTED.load(std::sync::atomic::Ordering::Acquire) {
        let _ = daemon.clipboard.pump_nonblocking();
        let _ = daemon.events.accept_subscribers();
        dispatch_control_once(
            &ctl_server,
            &mut daemon,
            |daemon, (wl_display, niri_sock, x11_display)| {
                if let Some(disp) = x11_display.filter(|s| !s.is_empty()) {
                    std::env::set_var("DISPLAY", &disp);
                }
                if !wl_display.is_empty() {
                    std::env::set_var("WAYLAND_DISPLAY", &wl_display);
                    if let Ok(new_clip) = WaylandClipboardAdapter::connect() {
                        daemon.clipboard = new_clip;
                    }
                }
                if !niri_sock.is_empty() {
                    std::env::set_var("NIRI_SOCKET", &niri_sock);
                    let mut cfg = NiriClientConfig::new(PathBuf::from(&niri_sock));
                    cfg.layer_poll_interval = if daemon.config.privacy.layer_poll_interval_ms > 0 {
                        Some(Duration::from_millis(
                            daemon.config.privacy.layer_poll_interval_ms,
                        ))
                    } else {
                        None
                    };
                    if let Ok(client) = NiriSessionClient::connect(cfg) {
                        daemon.session = client.cache().clone();
                        niri_client = Some(client);
                    }
                }
            },
        );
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
                        if !ptt_missing_warned {
                            eprintln!("WARN: PTT_DEVICE_NOT_FOUND");
                            ptt_missing_warned = true;
                        }
                    }
                    PttEvent::DeviceDisconnected | PttEvent::WakeFromSuspend => {
                        let _ = daemon.policy.handle_wake_from_suspend();
                    }
                    PttEvent::DeviceRecovered => {
                        ptt_missing_warned = false;
                    }
                }
            }
        }

        #[cfg(feature = "native-capture")]
        {
            use vold::pipeline::{PipelineNotice, StageOutcome, StartOutcome};
            use vold::supervision::Deadline;
            use vold_contract::{Mode, State};

            if daemon.take_breaker_reset() {
                if let Some(p) = pipeline_slot.as_mut() {
                    p.reset_asr_breaker();
                    p.reset_llama_breaker();
                }
            }

            let cur_state = daemon.state();
            let cur_uid = daemon.policy.active_utterance_id();
            let is_listening = matches!(
                cur_state,
                State::ListeningPtt
                    | State::ListeningToggle
                    | State::ListeningCmdDraft
                    | State::ListeningCmdClip
            );

            // Handle cancellation while listening or processing.
            if cur_state == State::Idle {
                if let Some(token) = cancel_token.as_ref() {
                    let _ = token.cancel();
                }
                if let (Some(uid), Some(p)) = (active_capture_uid.take(), pipeline_slot.as_mut()) {
                    daemon.emit_audio_level(uid, 0.0);
                    last_level_emit = None;
                    if let Some(token) = cancel_token.take() {
                        let _ = p.cancel_capture(uid, &token);
                    }
                }
            }

            // Start native capture when entering a listening state.
            if is_listening {
                if let Some(uid) = cur_uid {
                    if active_capture_uid != Some(uid) {
                        if let Some(p) = pipeline_slot.as_mut() {
                            let dl = Deadline(
                                Instant::now()
                                    + Duration::from_millis(daemon.config.asr.warmup_timeout_ms),
                            );
                            match p.start(uid, dl) {
                                Ok(StartOutcome::Recording) => {
                                    for notice in p.take_notices() {
                                        match notice {
                                            PipelineNotice::ColdWarmup(nid) => {
                                                daemon.notify_cold_warmup(nid)
                                            }
                                            PipelineNotice::Cleared(nid) => {
                                                daemon.clear_cold_warmup(nid)
                                            }
                                        }
                                    }
                                    active_capture_uid = Some(uid);
                                    cancel_token = Some(std::sync::Arc::new(
                                        vold::pipeline::StageCancellation::default(),
                                    ));
                                }
                                Ok(other) => {
                                    for notice in p.take_notices() {
                                        if let PipelineNotice::Cleared(nid) = notice {
                                            daemon.clear_cold_warmup(nid);
                                        }
                                    }
                                    daemon.abort_from_pipeline(uid, map_start_outcome(other));
                                }
                                Err(_) => {
                                    daemon.abort_from_pipeline(
                                        uid,
                                        vold_contract::Outcome::MicUnavailable,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            // Stream live throttled RMS audio levels (~30 Hz) to events.sock while listening (`R4`: scalar only).
            if is_listening {
                if let (Some(uid), Some(p)) = (active_capture_uid, pipeline_slot.as_mut()) {
                    let now = Instant::now();
                    let due = last_level_emit.is_none_or(|prev| {
                        now.saturating_duration_since(prev) >= Duration::from_millis(33)
                    });
                    if due {
                        if let Some(rms) = p.poll_audio_level() {
                            last_level_emit = Some(now);
                            daemon.emit_audio_level(uid, rms);
                        }
                    }
                }
            }

            // Hand off finished capture to background inference worker thread.
            if cur_state == State::Transcribing {
                if let (Some(uid), Some(token)) = (active_capture_uid, cancel_token.clone()) {
                    if cur_uid == Some(uid) {
                        daemon.emit_audio_level(uid, 0.0);
                        last_level_emit = None;
                        if let Some(mut p) = pipeline_slot.take() {
                            let profile = daemon
                                .policy
                                .active_profile()
                                .unwrap_or(vold::cleanup::Profile::Default);
                            let entries = daemon.load_rule_entries();
                            let mode = daemon.policy.active_mode().unwrap_or(Mode::Ptt);
                            let cmd_source = if mode == Mode::CommandClip {
                                daemon.active_command_clip_source()
                            } else {
                                None
                            };
                            let (tx, rx) = std::sync::mpsc::sync_channel(1);
                            worker_rx = Some(rx);
                            active_capture_uid = None;
                            std::thread::spawn(move || {
                                p.set_context(profile, entries);
                                let outcome = match mode {
                                    Mode::CommandClip => {
                                        p.finish_command(uid, cmd_source.as_deref(), &token)
                                    }
                                    Mode::CommandDraft => p.finish_command(uid, None, &token),
                                    Mode::Ptt | Mode::Toggle => p.finish_dictation(uid, &token),
                                }
                                .unwrap_or(StageOutcome::AsrFailed);
                                let timing = p.stage_timing().unwrap_or_default();
                                let final_text = p.take_completion().map(|(_, t)| t);
                                let raw_asr = p.take_raw_asr().map(|(_, t)| t);
                                let _ = tx.send(WorkerResult {
                                    pipeline: p,
                                    utterance_id: uid,
                                    outcome,
                                    final_text,
                                    raw_asr,
                                    fallback_chunks: timing.fallback_chunks as u32,
                                    total_chunks: timing.total_chunks.max(1) as u32,
                                });
                            });
                        }
                    }
                }
            }

            // Reap completed inference worker result.
            if let Some(rx) = worker_rx.as_ref() {
                match rx.try_recv() {
                    Ok(mut res) => {
                        worker_rx = None;
                        for notice in res.pipeline.take_notices() {
                            if let PipelineNotice::Cleared(nid) = notice {
                                daemon.clear_cold_warmup(nid);
                            }
                        }
                        let is_current = daemon.policy.active_utterance_id()
                            == Some(res.utterance_id)
                            && daemon.state() == State::Transcribing;
                        pipeline_slot = Some(res.pipeline);
                        cancel_token = None;
                        if is_current {
                            match res.outcome {
                                StageOutcome::Delivered {
                                    fallback_reason, ..
                                } => {
                                    daemon.clear_cold_warmup(res.utterance_id);
                                    let final_text = res.final_text.unwrap_or_default();
                                    let raw_asr = res.raw_asr.unwrap_or_else(|| final_text.clone());
                                    let processed = vold::daemon::ProcessedUtterance {
                                        raw_asr,
                                        final_text,
                                        fallback_used: fallback_reason.is_some(),
                                        fallback_reason,
                                        fallback_chunks: res.fallback_chunks,
                                        total_chunks: res.total_chunks,
                                    };
                                    if daemon.stage_or_deliver(processed) {
                                        paste_deadline = Some(
                                            Instant::now()
                                                + Duration::from_millis(
                                                    daemon.config.injection.paste_settle_ms,
                                                ),
                                        );
                                    }
                                }
                                other => {
                                    daemon.abort_from_pipeline(
                                        res.utterance_id,
                                        map_stage_outcome(&other),
                                    );
                                }
                            }
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        worker_rx = None;
                        cancel_token = None;
                    }
                }
            }

            // Poll/tick pipeline when owned on main thread.
            if let Some(p) = pipeline_slot.as_mut() {
                let _ = p.poll();
                for notice in p.take_notices() {
                    match notice {
                        PipelineNotice::ColdWarmup(nid) => daemon.notify_cold_warmup(nid),
                        PipelineNotice::Cleared(nid) => daemon.clear_cold_warmup(nid),
                    }
                }
                if let Some((uid, term)) = p.take_terminal() {
                    active_capture_uid = None;
                    cancel_token = None;
                    daemon.abort_from_pipeline(uid, map_stage_outcome(&term));
                }
                let now = Instant::now();
                if now.saturating_duration_since(last_tick) >= Duration::from_secs(1) {
                    last_tick = now;
                    let warmup_timeout = Duration::from_millis(daemon.config.asr.warmup_timeout_ms);
                    let _ = p.tick(now, Deadline(now + warmup_timeout));
                }
            }
        }

        if paste_deadline.is_some_and(|d| Instant::now() >= d) {
            paste_deadline = None;
            if daemon.has_staged() {
                let _ = daemon.finish_pre_paste(Instant::now());
            }
        }
        let _ = daemon.tick_pending_restore(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }

    #[cfg(feature = "native-capture")]
    {
        if let Some(token) = cancel_token.as_ref() {
            let _ = token.cancel();
        }
        if let Some(rx) = worker_rx.take() {
            let dl = Instant::now() + Duration::from_secs(2);
            while Instant::now() < dl {
                match rx.try_recv() {
                    Ok(res) => {
                        pipeline_slot = Some(res.pipeline);
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                }
            }
        }
        if let Some(mut p) = pipeline_slot.take() {
            let _ = p.shutdown();
        }
    }
    Ok(())
}

fn dispatch_control_once<C, T, E>(
    server: &vold::ipc::ControlServer,
    daemon: &mut vold::daemon::DesktopDaemon<C, T, E>,
    apply: impl FnOnce(&mut vold::daemon::DesktopDaemon<C, T, E>, (String, String, Option<String>)),
) where
    C: vold::delivery::ClipboardAdapter,
    T: vold::delivery::DirectTyper,
    E: vold::ipc::EventSink,
{
    let _ = server.poll_once(daemon);
    if let Some(change) = daemon.take_pending_attach() {
        apply(daemon, change);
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

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use vold::delivery::{DeliveryError, DirectTypeBackend, DirectTyper, MockClipboardAdapter};
    use vold::ipc::{EventSink, IpcError};
    use vold_contract::{ControlRequest, ControlRequestWire, DataControlProtocol, Event};
    struct Typer;
    impl DirectTyper for Typer {
        fn backend(&self) -> Option<DirectTypeBackend> {
            None
        }
        fn type_chunk(&mut self, _: &str) -> Result<(), DeliveryError> {
            Ok(())
        }
    }
    struct Events(std::rc::Rc<std::cell::RefCell<Vec<String>>>);
    impl EventSink for Events {
        fn publish(&mut self, event: &Event) -> Result<(), IpcError> {
            if let vold_contract::EventWire::StateChanged { output, .. } = event.as_wire() {
                self.0.borrow_mut().push(output.clone());
            }
            Ok(())
        }
    }

    #[test]
    fn queued_attachment_changes_are_applied_before_the_next_dispatch() {
        for size in [4095, 4096, 4097, 65536] {
        for is_toggle in [true, false] {
        let dir = std::env::temp_dir().join(format!("vold-binary-dispatch-{}-{size}-{is_toggle}", std::process::id()));
        let path = dir.join("ctl.sock");
        let server = vold::ipc::ControlServer::bind(&path).unwrap();
        let config = vold::config::VoldConfig::from_toml_str(include_str!(
            "../../../../config/reference.toml"
        ))
        .unwrap();
        let outputs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut daemon = vold::daemon::DesktopDaemon::new(
            config,
            vold::session::SessionCache::new(false),
            MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            Typer,
            Events(outputs.clone()),
            vold::store::SqliteStore::open_in_memory().unwrap(),
        )
        .unwrap();
        let attach = |name: &str| ControlRequestWire::AttachSession {
            wayland_display: name.into(),
            niri_socket: String::new(),
            display: None,
        };
        let mut applied = Vec::new();
        {
            let second = if is_toggle { ControlRequestWire::Toggle {} } else { attach("second") };
            let connect = || {
                let path = path.clone();
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                std::thread::spawn(move || { let _ = tx.send(UnixStream::connect(path)); });
                rx.recv_timeout(std::time::Duration::from_secs(1)).expect("connect timed out").unwrap()
            };
            let mut first_client = connect();
            let mut second_client = connect();
            first_client.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
            second_client.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
            for (index, (client, wire)) in [
                (&mut first_client, attach("first")),
                (&mut second_client, second),
            ]
            .into_iter()
            .enumerate()
            {
                let req = ControlRequest::try_from(wire).unwrap();
                let mut data = serde_json::to_vec(&req).unwrap();
                if index == 0 {
                    data.resize(size - 1, b' ');
                }
                data.push(b'\n');
                client.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                let mut remaining = data.as_slice();
                while !remaining.is_empty() {
                    assert!(std::time::Instant::now() < deadline, "write timed out");
                    match client.write(remaining) {
                        Ok(0) => panic!("socket closed during write"),
                        Ok(n) => remaining = &remaining[n..],
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => std::thread::yield_now(),
                        Err(e) => panic!("write failed: {e}"),
                    }
                }
                client.set_nonblocking(false).unwrap();
            }
            let mut apply = |daemon: &mut vold::daemon::DesktopDaemon<_, _, _>,
                             change: (String, String, Option<String>)| {
                applied.push(change.0.clone());
                daemon.session =
                    vold::session::SessionCache::from_snapshot(vold::session::SessionSnapshot {
                        focused_window: Some(vold::session::WindowInfo {
                            id: 1,
                            app_id: Some("test.app".into()),
                            title: None,
                            output: Some(change.0.clone()),
                            pid: None,
                            is_xwayland: false,
                        }),
                        focused_output: change.0,
                        mapped_layers: Vec::new(),
                        focused_layer: None,
                        popup_focus_identifiable: false,
                    });
            };
            dispatch_control_once(&server, &mut daemon, &mut apply);
            assert_eq!(daemon.session.snapshot().focused_output, "first");
            let mut response = Vec::new();
            first_client.read_to_end(&mut response).unwrap();
            let parsed: vold_contract::ControlResponse = serde_json::from_slice(&response).unwrap();
            assert!(matches!(
                parsed.as_wire(),
                vold_contract::ControlResponseWire::Success { ok: true, .. }
            ));
            dispatch_control_once(&server, &mut daemon, &mut apply);
            assert_eq!(daemon.session.snapshot().focused_output, if is_toggle { "first" } else { "second" });
            response.clear();
            second_client.read_to_end(&mut response).unwrap();
            let parsed: vold_contract::ControlResponse = serde_json::from_slice(&response).unwrap();
            assert!(matches!(
                parsed.as_wire(),
                vold_contract::ControlResponseWire::Success { ok: true, .. }
            ));
        }
        assert_eq!(applied, if is_toggle { vec!["first"] } else { vec!["first", "second"] });
        if is_toggle { assert_eq!(outputs.borrow().first().map(String::as_str), Some("first")); }
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
        }
        }
    }
}
