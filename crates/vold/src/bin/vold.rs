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
        StartOutcome::AsrCrashed => Outcome::AsrCrash,
        StartOutcome::AsrFailed | StartOutcome::Busy => Outcome::TranscriptionFailed,
        StartOutcome::Recording => Outcome::NoSpeech,
    }
}

#[cfg(feature = "native-capture")]
fn map_stage_outcome(outcome: &vold::pipeline::StageOutcome) -> vold_contract::Outcome {
    use vold::cleanup::CommandFailure;
    use vold::pipeline::StageOutcome;
    use vold_contract::Outcome;
    match outcome {
        StageOutcome::NoSpeech | StageOutcome::EmptyTranscript => Outcome::NoSpeech,
        StageOutcome::DeviceDisconnected => Outcome::DeviceDisconnected,
        StageOutcome::AsrTimeout => Outcome::AsrTimeout,
        StageOutcome::CudaUnavailable => Outcome::CudaUnavailable,
        StageOutcome::AsrCrashed => Outcome::AsrCrash,
        StageOutcome::AsrFailed(_) => Outcome::TranscriptionFailed,
        StageOutcome::CaptureFailed(_) => Outcome::CaptureFailed,
        StageOutcome::CleanupFailed => Outcome::CleanupFailed,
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
struct Opening<T> {
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<std::io::Result<T>>,
    authority: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[cfg(feature = "native-capture")]
impl<T> Opening<T> {
    fn try_recv(&self) -> Result<std::io::Result<T>, std::sync::mpsc::TryRecvError> {
        self.rx.try_recv()
    }
    #[cfg(test)]
    fn recv(self) -> Result<std::io::Result<T>, std::sync::mpsc::RecvError> {
        self.rx.recv()
    }
    fn shutdown(&self, deadline: std::time::Instant) -> std::io::Result<T> {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        if !self
            .authority
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "opening launch authority revoked",
            ));
        }
        self.rx
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .map_err(|e| match e {
                std::sync::mpsc::RecvTimeoutError::Timeout => std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "opening cancellation was not acknowledged",
                ),
                std::sync::mpsc::RecvTimeoutError::Disconnected => {
                    std::io::Error::other("opening worker disconnected")
                }
            })?
    }
}
#[cfg(feature = "native-capture")]
fn start_open<T: Send + 'static>(
    factory: impl FnOnce(
            std::sync::Arc<std::sync::atomic::AtomicBool>,
            std::sync::Arc<std::sync::atomic::AtomicBool>,
        ) -> std::io::Result<T>
        + Send
        + 'static,
) -> Opening<T> {
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let authority = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_authority = authority.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(factory(worker_cancel, worker_authority));
    });
    Opening {
        cancel,
        rx,
        authority,
    }
}

#[cfg(feature = "native-capture")]
fn lost_worker_utterance(worker: Option<u64>, active: Option<u64>) -> Option<u64> {
    worker.filter(|id| Some(*id) == active)
}

#[cfg(feature = "native-capture")]
fn settle_lost_worker<C, T, E>(
    daemon: &mut vold::daemon::DesktopDaemon<C, T, E>,
    worker: Option<u64>,
) where
    C: vold::delivery::ClipboardAdapter,
    T: vold::delivery::DirectTyper,
    E: vold::ipc::EventSink,
{
    if let Some(uid) = lost_worker_utterance(worker, daemon.policy.active_utterance_id()) {
        daemon.last_failure = Some("pipeline_lost");
        daemon.abort_from_pipeline(uid, vold_contract::Outcome::TranscriptionFailed);
    }
}

#[cfg(feature = "native-capture")]
fn restore_open_recovery<T>(
    snapshot: &mut Option<T>,
    opening: &vold::supervision::WorkerRecovery,
) -> Result<T, vold::supervision::WorkerRecovery> {
    snapshot.take().ok_or_else(|| opening.clone())
}

#[cfg(feature = "native-capture")]
fn handle_unavailable_capture<C, T, E>(
    daemon: &mut vold::daemon::DesktopDaemon<C, T, E>,
    uid: u64,
    worker_pending: bool,
) where
    C: vold::delivery::ClipboardAdapter,
    T: vold::delivery::DirectTyper,
    E: vold::ipc::EventSink,
{
    daemon.last_failure = Some(if worker_pending {
        "asr_busy"
    } else {
        "pipeline_unavailable"
    });
    daemon.abort_from_pipeline(uid, vold_contract::Outcome::TranscriptionFailed);
}

#[cfg(feature = "native-capture")]
fn pipeline_checks<T>(
    pipeline: &mut T,
    poll: impl FnOnce(&mut T) -> std::io::Result<()>,
    tick: impl FnOnce(&mut T) -> std::io::Result<()>,
) -> std::io::Result<()> {
    poll(pipeline)?;
    tick(pipeline)
}

#[cfg(feature = "native-capture")]
fn poll_retirement(
    retiring: &mut Option<std::sync::mpsc::Receiver<std::io::Result<()>>>,
    failed: &mut bool,
) {
    if let Some(rx) = retiring.as_ref() {
        match rx.try_recv() {
            Ok(Ok(())) => {
                *failed = false;
                *retiring = None;
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                *failed = true;
                *retiring = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
}

#[cfg(feature = "native-capture")]
fn start_retirement(
    owner: std::sync::Arc<std::sync::Mutex<NativePipeline>>,
) -> std::sync::mpsc::Receiver<std::io::Result<()>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result = owner
            .lock()
            .map_err(|_| std::io::Error::other("retirement owner poisoned"))
            .and_then(|mut pipeline| pipeline.shutdown());
        let _ = tx.send(result);
    });
    rx
}

#[cfg(feature = "native-capture")]
type ShutdownRegistry = std::sync::Arc<
    std::sync::Mutex<(
        bool,
        Vec<std::sync::Arc<std::sync::Mutex<std::process::Child>>>,
        Vec<(u64, std::fs::File, Option<std::fs::File>)>,
    )>,
>;

#[cfg(feature = "native-capture")]
fn wait_for_cleanup_then_reap(
    pipeline_shutdown: &mut Option<std::sync::mpsc::Receiver<std::io::Result<()>>>,
    registry: &ShutdownRegistry,
    soft_deadline: std::time::Instant,
    shutdown_deadline: std::time::Instant,
    first_error: &mut Option<String>,
) {
    if let Some(rx) = pipeline_shutdown.as_ref() {
        match rx.recv_timeout(soft_deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(result) => {
                if let Err(e) = result {
                    first_error.get_or_insert(format!("pipeline shutdown failed: {e}"));
                }
                *pipeline_shutdown = None;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(e) => {
                first_error.get_or_insert(format!("pipeline shutdown failed: {e}"));
                *pipeline_shutdown = None;
            }
        }
    }
    if let Err(e) = vold::supervision::ManagedAsr::force_reap(registry, shutdown_deadline) {
        first_error.get_or_insert(format!("child cleanup failed: {e}"));
    }
}

#[cfg(feature = "native-capture")]
fn shutdown_pipeline_async(
    mut pipeline: NativePipeline,
) -> std::sync::mpsc::Receiver<std::io::Result<()>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(pipeline.shutdown());
    });
    rx
}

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

fn dispatch_ptt<C, T, E, S>(
    source: &mut S,
    daemon: &mut vold::daemon::DesktopDaemon<C, T, E>,
    ptt_missing_warned: &mut bool,
) where
    C: vold::delivery::ClipboardAdapter,
    T: vold::delivery::DirectTyper,
    E: vold::ipc::EventSink,
    S: vold::session::PttInputSource,
{
    use vold::session::PttEvent;
    // Give the capture owner a turn between a queued press and release.
    if let Ok(Some(ev)) = source.next_event() {
        match ev {
            PttEvent::Pressed => {
                let _ = daemon.trigger_ptt_press();
            }
            PttEvent::Released => {
                let _ = daemon.trigger_ptt_release();
            }
            PttEvent::DeviceMissing => {
                if !*ptt_missing_warned {
                    eprintln!("WARN: PTT_DEVICE_NOT_FOUND");
                    *ptt_missing_warned = true;
                }
            }
            PttEvent::DeviceDisconnected | PttEvent::WakeFromSuspend => {
                daemon.clear_learning();
                if daemon.state() == vold_contract::State::ListeningPtt {
                    if let Some(uid) = daemon.policy.active_utterance_id() {
                        daemon.abort_from_pipeline(uid, vold_contract::Outcome::DeviceDisconnected);
                    }
                }
            }
            PttEvent::DeviceRecovered => {
                *ptt_missing_warned = false;
            }
        }
    }
}

type LiveDesktop = vold::daemon::DesktopDaemon<
    vold::delivery::WaylandClipboardAdapter,
    vold::delivery::SystemDirectTyper,
    vold::ipc::EventBroadcaster,
>;

fn disconnect(daemon: &mut LiveDesktop) {
    // Drop stale window identity as well as the connection bit. A later
    // rehydration must never authorize an earlier paste or correction.
    daemon.session = vold::session::SessionCache::new(false);
    daemon.on_session_update(vold::session::SessionUpdate::SessionDisconnected);
    if let Some(uid) = daemon.policy.active_utterance_id() {
        if !matches!(
            daemon.state(),
            vold_contract::State::TypingInProgress | vold_contract::State::CommandCopied
        ) {
            daemon.abort_from_pipeline(uid, vold_contract::Outcome::TargetLostDiscarded);
        }
    }
    daemon.last_failure = Some("session");
}

fn drain_session(daemon: &mut LiveDesktop, niri: &mut Option<vold::session::NiriSessionClient>) {
    use vold::session::SessionSource;
    let Some(client) = niri.as_mut() else {
        return;
    };
    for _ in 0..256 {
        match client.next_update() {
            Ok(Some(vold::session::SessionUpdate::SessionDisconnected)) | Err(_) => break,
            Ok(Some(update)) => daemon.on_session_update(update),
            Ok(None) => match client.poll_layers_if_due(std::time::Instant::now()) {
                Ok(Some(update)) => {
                    daemon.on_session_update(update);
                    return;
                }
                Ok(None) => return,
                Err(_) => break,
            },
        }
    }
    *niri = None;
    disconnect(daemon);
}

fn desktop_turn(
    daemon: &mut LiveDesktop,
    server: &vold::ipc::ControlServer,
    niri: &mut Option<vold::session::NiriSessionClient>,
) {
    if daemon.clipboard_ready && daemon.clipboard.pump_nonblocking().is_err() {
        daemon.clipboard_ready = false;
        daemon.pending_restore = vold::delivery::PendingRestoreManager::new();
        daemon.policy.set_pending_restore(false);
        *niri = None;
        disconnect(daemon);
    }
    // Teach and dispatch must see queued focus loss before the next control request.
    drain_session(daemon, niri);
    let _ = daemon.events.accept_subscribers();
    dispatch_control_once(
        server,
        daemon,
        niri,
        daemon.clipboard_ready,
        |daemon, niri, (display, socket, x11)| {
            if let Some(disp) = x11.filter(|d| !d.is_empty()) {
                std::env::set_var("DISPLAY", disp);
            }
            if !display.is_empty() {
                std::env::set_var("WAYLAND_DISPLAY", display);
            }
            if !socket.is_empty() {
                std::env::set_var("NIRI_SOCKET", socket);
            }
            *niri = None;
            daemon.clipboard_ready = false;
            daemon.pending_restore = vold::delivery::PendingRestoreManager::new();
            daemon.policy.set_pending_restore(false);
            disconnect(daemon);
        },
    );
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
    use vold::session::{EvdevPttSource, NiriClientConfig, NiriSessionClient, SessionCache};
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

    let mut config = VoldConfig::load_or_default(&config_path)?;
    let legacy_limit = config.apply_legacy_limit();
    if legacy_limit.is_some() {
        eprintln!(
            "Recording limit reduced to 120 seconds for this session. Update Settings to save it."
        );
    }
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
    daemon.legacy_limit = legacy_limit;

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
    let mut pipeline_slot: Option<NativePipeline> = None;
    #[cfg(feature = "native-capture")]
    let mut opening: Option<Opening<NativePipeline>> = None;
    #[cfg(feature = "native-capture")]
    let child_registry = vold::supervision::ManagedAsr::new_child_registry();
    #[cfg(feature = "native-capture")]
    let mut retiring: Option<std::sync::mpsc::Receiver<std::io::Result<()>>> = None;
    #[cfg(feature = "native-capture")]
    let mut retirement_failed = false;
    #[cfg(feature = "native-capture")]
    let mut retirement_owner: Option<std::sync::Arc<std::sync::Mutex<NativePipeline>>> = None;
    #[cfg(feature = "native-capture")]
    let mut opening_recovery = vold::supervision::WorkerRecovery::default();
    #[cfg(feature = "native-capture")]
    let mut recovery_snapshot = pipeline_slot.as_ref().map(|p| p.recovery_snapshot());
    #[cfg(feature = "native-capture")]
    let mut reset_pending = false;
    #[cfg(not(feature = "native-capture"))]
    let _ = no_pipeline;

    #[cfg(feature = "native-capture")]
    let mut active_capture_uid: Option<u64> = None;
    #[cfg(feature = "native-capture")]
    let mut cancel_token: Option<std::sync::Arc<vold::pipeline::StageCancellation>> = None;
    #[cfg(feature = "native-capture")]
    let mut worker_rx: Option<std::sync::mpsc::Receiver<WorkerResult>> = None;
    #[cfg(feature = "native-capture")]
    let mut worker_uid: Option<u64> = None;
    #[cfg(feature = "native-capture")]
    let mut worker_started: Option<Instant> = None;
    #[cfg(feature = "native-capture")]
    let mut last_tick = Instant::now();
    #[cfg(feature = "native-capture")]
    let mut last_level_emit: Option<Instant> = None;
    let mut paste_deadline: Option<Instant> = None;
    let mut last_loop = Instant::now();
    let mut last_boot = boot_time();
    let mut desktop_retry = Instant::now();
    let mut retry_delay = Duration::from_millis(100);
    let mut device_scan = Instant::now() + Duration::from_secs(2);
    let mut reconnecting = None::<(
        PathBuf,
        std::sync::mpsc::Receiver<Option<NiriSessionClient>>,
    )>;
    #[cfg(feature = "native-capture")]
    let mut opening_since = None::<Instant>;
    #[cfg(feature = "native-capture")]
    let mut retiring_since = None::<Instant>;
    #[cfg(feature = "native-capture")]
    let mut watchdog = None::<Instant>;
    #[cfg(feature = "native-capture")]
    let mut expired_at = None::<Instant>;
    #[cfg(feature = "native-capture")]
    let mut progress = None::<std::sync::mpsc::Receiver<(usize, usize)>>;

    while !SHUTDOWN_REQUESTED.load(std::sync::atomic::Ordering::Acquire) {
        let now = Instant::now();
        let boot = boot_time();
        let elapsed = now.saturating_duration_since(last_loop);
        if elapsed > Duration::from_secs(2)
            || match (last_boot, boot) {
                (Some(a), Some(b)) => {
                    b.saturating_sub(a).saturating_sub(elapsed) > Duration::from_secs(1)
                }
                _ => true,
            }
        {
            daemon.clear_learning();
        }
        last_loop = now;
        let previous_boot = last_boot;
        last_boot = boot;
        daemon.expire_learning(now);
        let woke = elapsed > Duration::from_secs(5)
            || matches!((previous_boot,boot),(Some(a),Some(b)) if b.saturating_sub(a).saturating_sub(elapsed)>Duration::from_secs(5));
        if now >= device_scan || woke {
            if let Some(source) = ptt.as_mut() {
                if woke {
                    source.inject_wake_from_suspend();
                }
                if source.rescan().is_err() {
                    daemon.clear_learning();
                }
            } else {
                ptt = EvdevPttSource::new(daemon.config.to_ptt_config()).ok();
            }
            device_scan = now + Duration::from_secs(2);
        }
        if let Some((path, rx)) = &reconnecting {
            match rx.try_recv() {
                Ok(Some(client))
                    if std::env::var_os("NIRI_SOCKET").as_deref() == Some(path.as_os_str())
                        && daemon.clipboard_ready =>
                {
                    daemon.session = client.cache().clone();
                    daemon.clear_learning();
                    niri_client = Some(client);
                    retry_delay = Duration::from_millis(100);
                    reconnecting = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                _ => {
                    reconnecting = None;
                }
            }
        }
        if now >= desktop_retry
            && (!daemon.clipboard_ready || niri_client.is_none())
            && reconnecting.is_none()
        {
            if !daemon.clipboard_ready {
                if let Ok(clip) = WaylandClipboardAdapter::connect() {
                    daemon.clipboard = clip;
                    daemon.clipboard_ready = true;
                }
            }
            if daemon.clipboard_ready {
                if let Some(path) = std::env::var_os("NIRI_SOCKET").map(PathBuf::from) {
                    let mut cfg = NiriClientConfig::new(path.clone());
                    let ms = daemon.config.privacy.layer_poll_interval_ms;
                    cfg.layer_poll_interval = (ms > 0).then(|| Duration::from_millis(ms));
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    std::thread::spawn(move || {
                        let _ = tx.send(NiriSessionClient::connect(cfg).ok());
                    });
                    reconnecting = Some((path, rx));
                }
            }
            desktop_retry = now + retry_delay;
            retry_delay = (retry_delay * 2).min(Duration::from_secs(3));
        }
        desktop_turn(&mut daemon, &ctl_server, &mut niri_client);
        daemon.tick_capture_limit(now);
        if let Some(source) = ptt.as_mut() {
            dispatch_ptt(source, &mut daemon, &mut ptt_missing_warned);
        }

        #[cfg(feature = "native-capture")]
        {
            use vold::pipeline::{PipelineNotice, StageOutcome, StartOutcome};
            use vold::supervision::Deadline;
            use vold_contract::{Mode, State};

            if opening.is_none() {
                opening_since = None;
            }
            if retiring.is_none() {
                retiring_since = None;
            }
            let open_budget = Duration::from_millis(daemon.config.asr.warmup_timeout_ms)
                .saturating_add(Duration::from_secs(5));
            if (opening.is_some()
                && now.saturating_duration_since(*opening_since.get_or_insert(now)) > open_budget)
                || (retiring.is_some()
                    && now.saturating_duration_since(*retiring_since.get_or_insert(now))
                        > open_budget)
            {
                // Shutdown below revokes child registration and reaps the tree before runit can replace us.
                eprintln!("stage=supervision exit=owner_timeout");
                break;
            }
            if daemon.take_breaker_reset() {
                if retirement_failed && retiring.is_none() {
                    if let Some(owner) = retirement_owner.as_ref() {
                        retiring = Some(start_retirement(owner.clone()));
                    }
                }
                opening_recovery.reset();
                if let Some(snapshot) = recovery_snapshot.as_mut() {
                    snapshot.reset();
                }
                reset_pending = true;
                if let Some(p) = pipeline_slot.as_mut() {
                    p.reset_asr_breaker();
                    p.reset_llama_breaker();
                    reset_pending = false;
                }
            }
            if let Some(rx) = opening.as_ref() {
                match rx.try_recv() {
                    Ok(Ok(mut p)) => {
                        match restore_open_recovery(&mut recovery_snapshot, &opening_recovery) {
                            Ok(snapshot) => p.restore_recovery(snapshot),
                            Err(opening) => p.restore_opening_recovery(opening),
                        }
                        if reset_pending {
                            p.reset_asr_breaker();
                            p.reset_llama_breaker();
                            reset_pending = false;
                        }
                        let warmup = Duration::from_millis(daemon.config.asr.warmup_timeout_ms);
                        let idle = (daemon.config.general.idle_unload_sec > 0)
                            .then(|| Duration::from_secs(daemon.config.general.idle_unload_sec));
                        let cfg = &daemon.config.asr;
                        p = p
                            .with_idle_unload(idle)
                            .with_skip_stage2_max_tokens(
                                daemon.config.cleanup_llm.skip_stage2_max_tokens,
                            )
                            .with_asr_timeouts(
                                warmup,
                                Duration::from_millis(cfg.transcribe_timeout_base_ms),
                                Duration::from_millis(cfg.transcribe_timeout_per_audio_sec_ms),
                            )
                            .with_live_transcript(
                                &daemon.config.live_transcript,
                                daemon.config.asr.vad_threshold,
                                daemon.config.general.max_utterance_sec,
                            );
                        daemon.model_profile = std::env::var_os("HOME")
                            .and_then(|home| {
                                vold::models::Manifest::load_production(
                                    &PathBuf::from(home).join(".config/vold/models.toml"),
                                )
                                .ok()
                            })
                            .map(|pins| {
                                if pins
                                    .artifacts()
                                    .iter()
                                    .any(|a| a.name == "libggml-cuda.so.0")
                                {
                                    "Parakeet TDT 0.6B + Qwen2.5 1.5B CUDA"
                                } else {
                                    "Parakeet TDT 0.6B + Qwen2.5 0.5B CPU"
                                }
                            });
                        if let Err(err) = p.prewarm(
                            Deadline(Instant::now() + warmup),
                            daemon.config.cleanup_llm.enabled,
                        ) {
                            eprintln!("WARN: PREWARM_FAILED ({})", err.kind());
                        }
                        pipeline_slot = Some(p);
                        opening = None;
                    }
                    Ok(Err(err)) => {
                        eprintln!("WARN: PIPELINE_UNAVAILABLE ({})", err.kind());
                        if err.kind() == std::io::ErrorKind::ConnectionAborted {
                            opening_recovery.record_crash(Instant::now());
                            if let Some(snapshot) = recovery_snapshot.as_mut() {
                                snapshot.record_lost_worker(Instant::now());
                            }
                        } else {
                            opening_recovery.defer(Instant::now());
                        }
                        opening = None;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        opening_recovery.record_crash(Instant::now());
                        opening = None;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }
            poll_retirement(&mut retiring, &mut retirement_failed);
            if retiring.is_none() && !retirement_failed {
                retirement_owner = None;
            }
            if !no_pipeline
                && !retirement_failed
                && pipeline_slot.is_none()
                && worker_rx.is_none()
                && opening.is_none()
                && retiring.is_none()
                && opening_recovery.may_start(Instant::now())
                && recovery_snapshot
                    .as_ref()
                    .is_none_or(|snapshot| snapshot.may_reconstruct(Instant::now()))
            {
                let runtime = runtime_dir.parent().map(PathBuf::from);
                let timeout = Duration::from_millis(daemon.config.asr.warmup_timeout_ms);
                let registry = child_registry.clone();
                opening = Some(start_open(move |cancel, authority| {
                    let started = Instant::now();
                    let result = (|| {
                        let home =
                            std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
                                std::io::Error::new(
                                    std::io::ErrorKind::NotFound,
                                    "home unavailable",
                                )
                            })?;
                        let runtime = runtime.ok_or_else(|| {
                            std::io::Error::new(std::io::ErrorKind::NotFound, "runtime unavailable")
                        })?;
                        let asr = resolve_helper_binary("vold-asr").ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::NotFound,
                                "ASR helper unavailable",
                            )
                        })?;
                        let helper =
                            resolve_helper_binary("vold-capture-helper").ok_or_else(|| {
                                std::io::Error::new(
                                    std::io::ErrorKind::NotFound,
                                    "capture helper unavailable",
                                )
                            })?;
                        NativePipeline::open_native_guarded(
                            &home,
                            &runtime,
                            &asr,
                            &helper,
                            vold::cleanup::Profile::Default,
                            Vec::new(),
                            Deadline(Instant::now() + timeout),
                            &cancel,
                            &authority,
                            &registry,
                        )
                    })();
                    let category = match &result {
                        Ok(_) => "ready",
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => "crash",
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => "timeout",
                        Err(_) => "unavailable",
                    };
                    eprintln!(
                        "stage=pipeline_open exit={category} elapsed_ms={}",
                        started.elapsed().as_millis()
                    );
                    result
                }));
            }

            daemon.reset_pending = reset_pending;
            if let Some(p) = &pipeline_slot {
                daemon.worker_state = p.worker_health(now);
            } else if worker_rx.is_none() {
                let (status, ms) = if retirement_failed || opening_recovery.is_open() {
                    ("paused", 0)
                } else if opening.is_some() {
                    ("warming", 0)
                } else if let Some(snapshot) = &recovery_snapshot {
                    snapshot.recovery_health(now)
                } else if !opening_recovery.may_start(now) {
                    (
                        "retrying",
                        opening_recovery
                            .clone()
                            .into_parts()
                            .2
                            .map_or(0, |t| t.saturating_duration_since(now).as_millis() as u64),
                    )
                } else {
                    ("unavailable", 0)
                };
                daemon.worker_state = (status, "unknown", ms);
            }
            daemon.update_worker_notice();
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
                    // Reclaim any cancelled segment stage promptly; its
                    // result is stale for a non-active utterance.
                    let _ = p.poll_live_partial();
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
                            p.source_mut().set_limit(daemon.recording_limit());
                            let _ = p.warm_on_press(
                                dl,
                                daemon.config.cleanup_llm.enabled,
                                daemon.config.asr.warm_on_press,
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
                                    daemon.last_failure = Some(match other {
                                        StartOutcome::MicUnavailable => "capture",
                                        StartOutcome::CudaUnavailable => "cuda",
                                        StartOutcome::AsrTimeout => "asr_timeout",
                                        StartOutcome::Busy => "asr_busy",
                                        StartOutcome::AsrFailed => "warmup",
                                        _ => "asr_crash",
                                    });
                                    daemon.abort_from_pipeline(uid, map_start_outcome(other));
                                }
                                Err(_) => {
                                    daemon.last_failure = Some("capture");
                                    daemon.abort_from_pipeline(
                                        uid,
                                        vold_contract::Outcome::MicUnavailable,
                                    );
                                }
                            }
                        } else {
                            handle_unavailable_capture(&mut daemon, uid, worker_rx.is_some());
                        }
                    }
                }
            }

            // T4/T5/T6 live transcript: drain closed tap segments into
            // the display-only ASR queue and publish finished partials.
            // Flag-off: tap is never polled and no partials exist.
            if is_listening && daemon.config.live_transcript.enabled {
                if let (Some(uid), Some(p)) = (active_capture_uid, pipeline_slot.as_mut()) {
                    for (segment, mut samples) in p.poll_closed_live_segments() {
                        let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                        samples.fill(0);
                        p.submit_live_segment_pcm(uid, segment.id, pcm);
                    }
                    daemon.sync_partial_counters(
                        p.live_partial_dropped(),
                        p.live_partial_skipped_cold(),
                    );
                    if let Some((puid, segment_id, text)) = p.poll_live_partial() {
                        daemon.submit_partial_text(puid, segment_id, &text, false);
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
                if let Some(uid) =
                    cur_uid.filter(|_| active_capture_uid != cur_uid && worker_uid != cur_uid)
                {
                    daemon.last_failure = Some("capture");
                    daemon.abort_from_pipeline(uid, vold_contract::Outcome::CaptureFailed);
                }
                if let (Some(uid), Some(token)) = (active_capture_uid, cancel_token.clone()) {
                    if cur_uid == Some(uid) {
                        daemon.emit_audio_level(uid, 0.0);
                        last_level_emit = None;
                        if let Some(mut p) = pipeline_slot.take() {
                            recovery_snapshot = Some(p.recovery_snapshot());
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
                            worker_uid = Some(uid);
                            let cfg = &daemon.config.asr;
                            let seconds = daemon
                                .capture_elapsed(Instant::now())
                                .as_secs()
                                .saturating_add(1);
                            let limit = cfg
                                .warmup_timeout_ms
                                .saturating_add(cfg.transcribe_timeout_base_ms)
                                .saturating_add(
                                    seconds.saturating_mul(cfg.transcribe_timeout_per_audio_sec_ms),
                                )
                                .saturating_add(12000);
                            daemon.mark_capture_end(Instant::now());
                            worker_started = Some(Instant::now());
                            watchdog = Instant::now().checked_add(Duration::from_millis(limit));
                            expired_at = None;
                            let (chunk_tx, chunk_rx) = std::sync::mpsc::channel();
                            progress = Some(chunk_rx);
                            p.set_progress_handler(move |k, n| {
                                let _ = chunk_tx.send((k, n));
                            });
                            active_capture_uid = None;
                            std::thread::spawn(move || {
                                let started = Instant::now();
                                p.set_context(profile, entries);
                                let outcome = match mode {
                                    Mode::CommandClip => {
                                        p.finish_command(uid, cmd_source.as_deref(), &token)
                                    }
                                    Mode::CommandDraft => p.finish_command(uid, None, &token),
                                    Mode::Ptt | Mode::Toggle => p.finish_dictation(uid, &token),
                                }
                                .unwrap_or(StageOutcome::AsrFailed("pipeline_io"));
                                let category = match &outcome {
                                    StageOutcome::AsrCrashed => "crash",
                                    StageOutcome::AsrTimeout => "timeout",
                                    StageOutcome::Delivered { .. } => "complete",
                                    _ => "other",
                                };
                                eprintln!(
                                    "stage=inference exit={category} elapsed_ms={}",
                                    started.elapsed().as_millis()
                                );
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

            if let (Some(rx), Some(uid)) = (&progress, worker_uid) {
                for (current, total) in rx.try_iter() {
                    if expired_at.is_none() {
                        daemon.report_chunk(uid, current as u32, total as u32);
                        watchdog = Some(Instant::now() + Duration::from_secs(12));
                    }
                }
            }
            if worker_rx.is_some() && watchdog.is_some_and(|t| Instant::now() >= t) {
                if let Some(t) = expired_at {
                    if t.elapsed() >= Duration::from_millis(500) {
                        eprintln!("stage=inference exit=unresponsive_owner");
                        break;
                    }
                } else {
                    expired_at = Some(Instant::now());
                    if let Some(token) = &cancel_token {
                        let _ = token.cancel();
                    }
                    if let Some(uid) = worker_uid {
                        daemon.last_failure = Some("inference_timeout");
                        daemon.abort_from_pipeline(uid, vold_contract::Outcome::AsrTimeout);
                    }
                }
            }
            // Reap completed inference worker result.
            if let Some(rx) = worker_rx.as_ref() {
                match rx.try_recv() {
                    Ok(mut res) => {
                        worker_rx = None;
                        worker_uid = None;
                        worker_started = None;
                        for notice in res.pipeline.take_notices() {
                            if let PipelineNotice::Cleared(nid) = notice {
                                daemon.clear_cold_warmup(nid);
                            }
                        }
                        let is_current = daemon.policy.active_utterance_id()
                            == Some(res.utterance_id)
                            && matches!(daemon.state(), State::Transcribing | State::Formatting);
                        if reset_pending {
                            res.pipeline.reset_asr_breaker();
                            res.pipeline.reset_llama_breaker();
                            reset_pending = false;
                        }
                        recovery_snapshot = Some(res.pipeline.recovery_snapshot());
                        if is_current {
                            if let Some(t) = res.pipeline.stage_timing() {
                                daemon.record_stage_timing(t);
                            }
                        }
                        pipeline_slot = Some(res.pipeline);
                        cancel_token = None;
                        if is_current {
                            match res.outcome {
                                StageOutcome::Delivered {
                                    fallback_reason, ..
                                } => {
                                    daemon.clear_cold_warmup(res.utterance_id);
                                    let Some(final_text) = res.final_text else {
                                        daemon.last_failure = Some("empty_transcript");
                                        daemon.abort_from_pipeline(
                                            res.utterance_id,
                                            vold_contract::Outcome::NoSpeech,
                                        );
                                        continue;
                                    };
                                    let raw_asr = res.raw_asr.unwrap_or_else(|| final_text.clone());
                                    let processed = vold::daemon::ProcessedUtterance {
                                        raw_asr,
                                        final_text,
                                        fallback_used: fallback_reason.is_some(),
                                        fallback_reason,
                                        fallback_chunks: res.fallback_chunks,
                                        total_chunks: res.total_chunks,
                                    };
                                    if daemon.stage_or_deliver_with_pump(processed, |d| {
                                        desktop_turn(d, &ctl_server, &mut niri_client)
                                    }) {
                                        paste_deadline = Some(
                                            Instant::now()
                                                + Duration::from_millis(
                                                    daemon.config.injection.paste_settle_ms,
                                                ),
                                        );
                                    }
                                }
                                other => {
                                    daemon.last_failure = match &other {
                                        StageOutcome::Cancelled => daemon.last_failure,
                                        StageOutcome::NoSpeech => Some("no_speech"),
                                        StageOutcome::EmptyTranscript => Some("empty_transcript"),
                                        StageOutcome::DeviceDisconnected => Some("capture"),
                                        StageOutcome::AsrTimeout => Some("asr_timeout"),
                                        StageOutcome::CudaUnavailable => Some("cuda"),
                                        StageOutcome::AsrCrashed => Some("asr_crash"),
                                        StageOutcome::CleanupFailed => Some("cleanup"),
                                        StageOutcome::CommandFailed(_) => Some("command"),
                                        StageOutcome::AsrFailed(reason)
                                        | StageOutcome::CaptureFailed(reason) => Some(*reason),
                                        _ => Some("transcription"),
                                    };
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
                        if let Some(started) = worker_started.take() {
                            eprintln!(
                                "stage=inference exit=disconnected elapsed_ms={}",
                                started.elapsed().as_millis()
                            );
                        }
                        if let Some(snapshot) = recovery_snapshot.as_mut() {
                            snapshot.record_lost_worker(Instant::now());
                        }
                        settle_lost_worker(&mut daemon, worker_uid.take());
                    }
                }
            }

            // Poll/tick pipeline when owned on main thread.
            let mut pipeline_fault = false;
            if let Some(p) = pipeline_slot.as_mut() {
                let now = Instant::now();
                let due = now.saturating_duration_since(last_tick) >= Duration::from_secs(1);
                if due {
                    last_tick = now;
                }
                let warmup_timeout = Duration::from_millis(daemon.config.asr.warmup_timeout_ms);
                if pipeline_checks(
                    p,
                    |p| p.poll(),
                    |p| {
                        if due {
                            p.tick(now, Deadline(now + warmup_timeout))
                        } else {
                            Ok(())
                        }
                    },
                )
                .is_err()
                {
                    pipeline_fault = true;
                }
                for notice in p.take_notices() {
                    match notice {
                        PipelineNotice::ColdWarmup(nid) => daemon.notify_cold_warmup(nid),
                        PipelineNotice::Cleared(nid) => daemon.clear_cold_warmup(nid),
                    }
                }
                if let Some((uid, term)) = p.take_terminal() {
                    active_capture_uid = None;
                    cancel_token = None;
                    daemon.last_failure = Some(match &term {
                        StageOutcome::CudaUnavailable => "cuda",
                        StageOutcome::AsrTimeout => "asr_timeout",
                        StageOutcome::DeviceDisconnected => "capture",
                        StageOutcome::AsrFailed(reason) | StageOutcome::CaptureFailed(reason) => {
                            reason
                        }
                        _ => "asr_crash",
                    });
                    daemon.abort_from_pipeline(uid, map_stage_outcome(&term));
                }
            }
            if pipeline_fault {
                if let Some(p) = pipeline_slot.take() {
                    let mut snapshot = p.recovery_snapshot();
                    snapshot.record_lost_worker(Instant::now());
                    recovery_snapshot = Some(snapshot);
                    let owner = std::sync::Arc::new(std::sync::Mutex::new(p));
                    retiring = Some(start_retirement(owner.clone()));
                    retirement_owner = Some(owner);
                }
                active_capture_uid = None;
                cancel_token = None;
                if let Some(uid) = daemon.policy.active_utterance_id() {
                    daemon.last_failure = Some("pipeline_io");
                    daemon.abort_from_pipeline(uid, vold_contract::Outcome::TranscriptionFailed);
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
        let mut pipeline_shutdown = pipeline_slot.take().map(shutdown_pipeline_async);
        if let Some(owner) = retirement_owner.take() {
            std::thread::spawn(move || drop(owner));
        }
        let mut first_error: Option<String> = None;
        let budget = Duration::from_millis(daemon.config.asr.warmup_timeout_ms);
        let shutdown_deadline = Instant::now() + budget;
        let soft_deadline = Instant::now()
            + budget
                .saturating_sub(Duration::from_millis(50))
                .min(Duration::from_secs(2));
        if let Some(opening) = opening.as_ref() {
            opening
                .cancel
                .store(true, std::sync::atomic::Ordering::Release);
        }
        if let Err(e) = vold::supervision::ManagedAsr::close_registration(&child_registry) {
            first_error.get_or_insert(format!("closing child registration failed: {e}"));
        }
        let mut opening_pending = opening.take();
        if let Some(opening) = opening_pending.as_ref() {
            match opening.shutdown(soft_deadline) {
                Ok(p) => {
                    pipeline_shutdown = Some(shutdown_pipeline_async(p));
                    opening_pending = None;
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                    opening_pending = None;
                }
                Err(e) => {
                    first_error.get_or_insert(format!("opening shutdown failed: {e}"));
                    opening_pending = None;
                }
            }
        }
        if let Some(rx) = retiring.as_ref() {
            match rx.recv_timeout(soft_deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(())) => {
                    retiring = None;
                }
                Ok(Err(e)) => {
                    first_error.get_or_insert(format!("retirement shutdown failed: {e}"));
                    retiring = None;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => {
                    first_error.get_or_insert(format!("retirement shutdown failed: {e}"));
                    retiring = None;
                }
            }
        }
        if let Some(rx) = worker_rx.as_ref() {
            match rx.recv_timeout(soft_deadline.saturating_duration_since(Instant::now())) {
                Ok(res) => {
                    pipeline_shutdown = Some(shutdown_pipeline_async(res.pipeline));
                    worker_rx = None;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => {
                    first_error.get_or_insert(format!("inference shutdown failed: {e}"));
                    worker_rx = None;
                }
            }
        }
        wait_for_cleanup_then_reap(
            &mut pipeline_shutdown,
            &child_registry,
            soft_deadline,
            shutdown_deadline,
            &mut first_error,
        );
        if let Some(opening) = opening_pending {
            match opening.shutdown(shutdown_deadline) {
                Ok(p) => pipeline_shutdown = Some(shutdown_pipeline_async(p)),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    first_error.get_or_insert(format!("opening shutdown failed: {e}"));
                }
            }
        }
        if let Some(rx) = retiring.take() {
            match rx.recv_timeout(shutdown_deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    first_error.get_or_insert(format!("retirement shutdown failed: {e}"));
                }
                Err(e) => {
                    first_error.get_or_insert(format!("retirement shutdown failed: {e}"));
                }
            }
        }
        if let Some(rx) = worker_rx.take() {
            match rx.recv_timeout(shutdown_deadline.saturating_duration_since(Instant::now())) {
                Ok(res) => pipeline_shutdown = Some(shutdown_pipeline_async(res.pipeline)),
                Err(e) => {
                    first_error.get_or_insert(format!("inference shutdown failed: {e}"));
                }
            }
        }
        if let Some(rx) = pipeline_shutdown {
            match rx.recv_timeout(shutdown_deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    first_error.get_or_insert(format!("pipeline shutdown failed: {e}"));
                }
                Err(e) => {
                    first_error.get_or_insert(format!("pipeline shutdown failed: {e}"));
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
    }
    Ok(())
}

fn boot_time() -> Option<std::time::Duration> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // CLOCK_BOOTTIME includes suspend, unlike Rust's monotonic Instant on Linux.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) } != 0
        || time.tv_sec < 0
        || time.tv_nsec < 0
    {
        return None;
    }
    Some(std::time::Duration::new(
        time.tv_sec as u64,
        time.tv_nsec as u32,
    ))
}

struct LearningControl<'a, C, T, E, F> {
    daemon: &'a mut vold::daemon::DesktopDaemon<C, T, E>,
    verify: F,
}

impl<C, T, E, F> vold::ipc::ControlHandler for LearningControl<'_, C, T, E, F>
where
    C: vold::delivery::ClipboardAdapter,
    T: vold::delivery::DirectTyper,
    E: vold::ipc::EventSink,
    F: FnMut(&vold::session::WindowInfo, std::time::Instant) -> bool,
{
    fn handle_request(
        &mut self,
        request: vold_contract::ControlRequest,
    ) -> vold_contract::ControlResponse {
        if matches!(
            request.as_wire(),
            vold_contract::ControlRequestWire::Learn {}
        ) {
            self.daemon.learn_with_focus(&mut self.verify)
        } else {
            vold::ipc::ControlHandler::handle_request(self.daemon, request)
        }
    }
}

fn dispatch_control_once<C, T, E>(
    server: &vold::ipc::ControlServer,
    daemon: &mut vold::daemon::DesktopDaemon<C, T, E>,
    niri_client: &mut Option<vold::session::NiriSessionClient>,
    clipboard_ready: bool,
    apply: impl FnOnce(
        &mut vold::daemon::DesktopDaemon<C, T, E>,
        &mut Option<vold::session::NiriSessionClient>,
        (String, String, Option<String>),
    ),
) where
    C: vold::delivery::ClipboardAdapter,
    T: vold::delivery::DirectTyper,
    E: vold::ipc::EventSink,
{
    let verify = |window: &vold::session::WindowInfo, deadline| {
        clipboard_ready
            && niri_client
                .as_ref()
                .is_some_and(|client| client.learning_focus_current(window, deadline))
    };
    let _ = server.poll_once(&mut LearningControl { daemon, verify });
    if let Some(change) = daemon.take_pending_attach() {
        apply(daemon, niri_client, change);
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
    use std::time::{Duration, Instant};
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

    #[cfg(feature = "native-capture")]
    #[test]
    fn long_dictation_recoverable_failure() {
        use vold::pipeline::{StageOutcome, StartOutcome};
        use vold_contract::Outcome;
        for outcome in [
            map_start_outcome(StartOutcome::Busy),
            map_stage_outcome(&StageOutcome::AsrFailed("transcription")),
            map_stage_outcome(&StageOutcome::CleanupFailed),
        ] {
            assert_ne!(outcome, Outcome::AsrCrash);
        }
        assert_eq!(
            map_stage_outcome(&StageOutcome::AsrCrashed),
            Outcome::AsrCrash
        );
    }
    #[cfg(feature = "native-capture")]
    #[test]
    fn disconnected_inference_settles_only_its_matching_active_utterance() {
        assert_eq!(lost_worker_utterance(Some(4), Some(4)), Some(4));
        assert_eq!(lost_worker_utterance(Some(4), Some(5)), None);
        assert_eq!(lost_worker_utterance(Some(4), None), None);
        assert_eq!(lost_worker_utterance(None, Some(4)), None);
    }

    #[test]
    fn queued_press_and_release_leave_one_turn_for_capture() {
        use vold::session::{PttEvent, ReplayPttSource};
        let config = vold::config::VoldConfig::from_toml_str(include_str!(
            "../../../../config/reference.toml"
        ))
        .unwrap();
        let session = vold::session::SessionCache::from_snapshot(vold::session::SessionSnapshot {
            focused_window: Some(vold::session::WindowInfo {
                id: 1,
                app_id: Some("test.app".into()),
                title: None,
                output: Some("test".into()),
                pid: None,
                is_xwayland: false,
            }),
            focused_output: "test".into(),
            mapped_layers: Vec::new(),
            focused_layer: None,
            popup_focus_identifiable: false,
        });
        let outputs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut daemon = vold::daemon::DesktopDaemon::new(
            config,
            session,
            MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            Typer,
            Events(outputs),
            vold::store::SqliteStore::open_in_memory().unwrap(),
        )
        .unwrap();
        let mut events = ReplayPttSource::with_events([PttEvent::Pressed, PttEvent::Released]);
        dispatch_ptt(&mut events, &mut daemon, &mut false);
        assert_eq!(daemon.state(), vold_contract::State::ListeningPtt);
        let uid = daemon.policy.active_utterance_id().unwrap();
        dispatch_ptt(&mut events, &mut daemon, &mut false);
        assert_eq!(daemon.state(), vold_contract::State::Transcribing);
        assert_eq!(daemon.policy.active_utterance_id(), Some(uid));
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn disconnected_inference_settles_daemon_once() {
        let config = vold::config::VoldConfig::from_toml_str(include_str!(
            "../../../../config/reference.toml"
        ))
        .unwrap();
        let session = vold::session::SessionCache::from_snapshot(vold::session::SessionSnapshot {
            focused_window: Some(vold::session::WindowInfo {
                id: 1,
                app_id: Some("test.app".into()),
                title: None,
                output: Some("test".into()),
                pid: None,
                is_xwayland: false,
            }),
            focused_output: "test".into(),
            mapped_layers: Vec::new(),
            focused_layer: None,
            popup_focus_identifiable: false,
        });
        let outputs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut daemon = vold::daemon::DesktopDaemon::new(
            config,
            session,
            MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            Typer,
            Events(outputs),
            vold::store::SqliteStore::open_in_memory().unwrap(),
        )
        .unwrap();
        daemon.trigger_ptt_press();
        let uid = daemon
            .policy
            .active_utterance_id()
            .expect("active utterance");
        settle_lost_worker(&mut daemon, Some(uid + 1));
        assert_eq!(daemon.policy.active_utterance_id(), Some(uid));
        settle_lost_worker(&mut daemon, Some(uid));
        assert_eq!(daemon.state(), vold_contract::State::Idle);
        settle_lost_worker(&mut daemon, Some(uid));
        assert_eq!(daemon.state(), vold_contract::State::Idle);
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn shutdown_gives_cooperative_cleanup_grace_before_force_reap() {
        let registry = vold::supervision::ManagedAsr::new_child_registry();
        let child = vold::supervision::ManagedAsr::spawn_registered(
            &registry,
            std::process::Command::new("sleep").arg("10"),
        )
        .unwrap();
        let pid = child.lock().unwrap().id() as libc::pid_t;
        vold::supervision::ManagedAsr::close_registration(&registry).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut child = child.lock().unwrap();
            child.kill().unwrap();
            child.wait().unwrap();
            tx.send(Ok(())).unwrap();
        });
        let mut pending = Some(rx);
        let mut error = None;
        wait_for_cleanup_then_reap(
            &mut pending,
            &registry,
            Instant::now() + Duration::from_secs(1),
            Instant::now() + Duration::from_secs(2),
            &mut error,
        );
        worker.join().unwrap();
        assert!(pending.is_none());
        assert!(error.is_none());
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn shutdown_forces_reap_when_cleanup_misses_grace() {
        let registry = vold::supervision::ManagedAsr::new_child_registry();
        let child = vold::supervision::ManagedAsr::spawn_registered(
            &registry,
            std::process::Command::new("sleep").arg("10"),
        )
        .unwrap();
        let pid = child.lock().unwrap().id() as libc::pid_t;
        vold::supervision::ManagedAsr::close_registration(&registry).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut pending = Some(rx);
        let mut error = None;
        let before = Instant::now();
        wait_for_cleanup_then_reap(
            &mut pending,
            &registry,
            before + Duration::from_millis(30),
            before + Duration::from_secs(1),
            &mut error,
        );
        let absent = unsafe { libc::kill(pid, 0) } == -1;
        drop(tx);
        assert!(pending.is_some());
        assert!(error.is_none());
        assert!(absent);
        assert!(before.elapsed() >= Duration::from_millis(30));
        assert!(before.elapsed() < Duration::from_secs(1));
    }

    /// T3.5: a worker that ignores SIGTERM is still force-reaped.
    /// `trap "" TERM; exec sleep` keeps the SIG_IGN disposition across
    /// exec, so only the SIGKILL reap path can remove it.
    #[cfg(feature = "native-capture")]
    #[test]
    fn registry_force_reaps_sigterm_ignoring_child() {
        let registry = vold::supervision::ManagedAsr::new_child_registry();
        let child = vold::supervision::ManagedAsr::spawn_registered(
            &registry,
            std::process::Command::new("sh").args(["-c", "trap \"\" TERM; exec sleep 10"]),
        )
        .unwrap();
        let pid = child.lock().unwrap().id() as libc::pid_t;
        // Prove the child really ignores SIGTERM before reaping.
        unsafe {
            assert_eq!(libc::kill(pid, libc::SIGTERM), 0);
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "child survived SIGTERM");
        vold::supervision::ManagedAsr::close_and_reap(
            &registry,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "SIGTERM-ignoring child must be force-reaped"
        );
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn registry_reaps_child_even_when_opener_is_stalled() {
        let registry = vold::supervision::ManagedAsr::new_child_registry();
        let worker_registry = registry.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let child = vold::supervision::ManagedAsr::spawn_registered(
                &worker_registry,
                std::process::Command::new("sleep").arg("10"),
            )
            .unwrap();
            ready_tx
                .send(child.lock().unwrap().id() as libc::pid_t)
                .unwrap();
            release_rx.recv().unwrap();
        });
        let pid = ready_rx.recv().unwrap();
        vold::supervision::ManagedAsr::close_and_reap(
            &registry,
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        let absent = unsafe { libc::kill(pid, 0) } == -1;
        let rejects_new = vold::supervision::ManagedAsr::spawn_registered(
            &registry,
            std::process::Command::new("sleep").arg("10"),
        )
        .is_err();
        if !absent {
            let state = registry.lock().unwrap();
            let mut child = state.1[0].lock().unwrap();
            let _ = child.kill();
            let _ = child.wait();
        }
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert!(
            absent,
            "registered child must be reaped before stalled opener returns"
        );
        assert!(rejects_new, "closed registry must reject spawning");
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn opening_shutdown_revokes_unclaimed_spawn_authority() {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let opening = start_open(move |_, authority| -> std::io::Result<()> {
            ready_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            let claimed = vold::supervision::ManagedAsr::claim_launch_authority(&authority);
            result_tx.send(claimed).unwrap();
            if claimed {
                let mut child = std::process::Command::new("sleep")
                    .arg("10")
                    .spawn()
                    .unwrap();
                child.kill().unwrap();
                child.wait().unwrap();
            }
            Ok(())
        });
        ready_rx.recv().unwrap();
        assert_eq!(
            opening
                .shutdown(Instant::now() + Duration::from_millis(180))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::Interrupted
        );
        release_tx.send(()).unwrap();
        assert!(
            !result_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            "late spawn must be denied"
        );
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn shutdown_wait_for_stalled_open_is_bounded_and_reaps_late_child() {
        let (ready, ready_rx) = std::sync::mpsc::channel();
        let rx = start_open(move |worker_cancel, authority| {
            assert!(vold::supervision::ManagedAsr::claim_launch_authority(
                &authority
            ));
            let mut child = std::process::Command::new("sleep")
                .arg("10")
                .spawn()
                .unwrap();
            ready.send(child.id() as libc::pid_t).unwrap();
            let fallback = Instant::now() + Duration::from_millis(350);
            while !worker_cancel.load(std::sync::atomic::Ordering::Acquire)
                && Instant::now() < fallback
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            child.kill().unwrap();
            child.wait().unwrap();
            Ok(())
        });
        let pid = ready_rx.recv().unwrap();
        let started = Instant::now();
        rx.shutdown(Instant::now() + Duration::from_millis(180))
            .unwrap();
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "child must be reaped before acknowledgement"
        );
        assert!(
            started.elapsed() < Duration::from_millis(180),
            "shutdown did not signal cancellation"
        );
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn startup_and_inference_crashes_share_one_breaker_window() {
        let start = Instant::now();
        let mut opening = vold::supervision::WorkerRecovery::default();
        for seconds in [0, 1, 3, 7] {
            opening.record_crash(start + Duration::from_secs(seconds));
        }
        let mut recovery_snapshot: Option<vold::supervision::CrashWindow> = None;
        let mut pipeline = match restore_open_recovery(&mut recovery_snapshot, &opening) {
            Ok(snapshot) => snapshot,
            Err(recovery) => recovery.into_parts().0,
        };
        pipeline.record_exit(start + Duration::from_secs(15));
        assert!(
            pipeline.is_open(),
            "four startup crashes and one inference crash must open one breaker"
        );
        assert!(opening.may_start(start + Duration::from_secs(31)));
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn quick_second_press_during_old_inference_has_one_terminal_outcome() {
        struct Completions(std::rc::Rc<std::cell::RefCell<Vec<u64>>>);
        impl EventSink for Completions {
            fn publish(&mut self, event: &Event) -> Result<(), IpcError> {
                if let vold_contract::EventWire::UtteranceCompleted {
                    utterance_id: Some(id),
                    ..
                } = event.as_wire()
                {
                    self.0.borrow_mut().push(*id);
                }
                Ok(())
            }
        }
        let config = vold::config::VoldConfig::from_toml_str(include_str!(
            "../../../../config/reference.toml"
        ))
        .unwrap();
        let session = vold::session::SessionCache::from_snapshot(vold::session::SessionSnapshot {
            focused_window: Some(vold::session::WindowInfo {
                id: 1,
                app_id: Some("test.app".into()),
                title: None,
                output: Some("test".into()),
                pid: None,
                is_xwayland: false,
            }),
            focused_output: "test".into(),
            mapped_layers: Vec::new(),
            focused_layer: None,
            popup_focus_identifiable: false,
        });
        let completions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut daemon = vold::daemon::DesktopDaemon::new(
            config,
            session,
            MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            Typer,
            Completions(completions.clone()),
            vold::store::SqliteStore::open_in_memory().unwrap(),
        )
        .unwrap();
        daemon.trigger_ptt_press();
        let old = daemon.policy.active_utterance_id().unwrap();
        daemon.trigger_ptt_release();
        daemon.abort_from_pipeline(old, vold_contract::Outcome::Cancelled);
        daemon.trigger_ptt_press();
        let next = daemon.policy.active_utterance_id().unwrap();
        handle_unavailable_capture(&mut daemon, next, true);
        daemon.trigger_ptt_release();
        settle_lost_worker(&mut daemon, Some(old));
        assert_eq!(daemon.state(), vold_contract::State::Idle);
        assert_eq!(
            completions
                .borrow()
                .iter()
                .filter(|id| **id == next)
                .count(),
            1
        );
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn tick_failure_propagates_for_pipeline_retirement() {
        let mut owner = ();
        let result = pipeline_checks(
            &mut owner,
            |_| Ok(()),
            |_| Err(std::io::Error::other("tick failed")),
        );
        assert!(result.is_err());
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn missing_helper_open_retries_off_loop_after_backoff() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let available = Arc::new(AtomicBool::new(false));
        let probe = available.clone();
        let first = start_open(move |_, _| -> std::io::Result<()> {
            if !probe.load(Ordering::Acquire) {
                return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "helper"));
            }
            Ok(())
        });
        assert_eq!(
            first.recv().unwrap().unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        let now = std::time::Instant::now();
        let mut recovery = vold::supervision::WorkerRecovery::default();
        recovery.defer(now);
        assert!(!recovery.may_start(now));
        available.store(true, Ordering::Release);
        assert!(recovery.may_start(now + std::time::Duration::from_secs(1)));
        let (release, gate) = std::sync::mpsc::channel();
        let retry = start_open(move |_, _| -> std::io::Result<()> {
            gate.recv().unwrap();
            assert!(available.load(Ordering::Acquire));
            Ok(())
        });
        assert!(matches!(
            retry.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        release.send(()).unwrap();
        assert!(retry.recv().unwrap().is_ok());
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn pending_retirement_prevents_replacement_and_late_success_releases_it() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut retiring = Some(rx);
        let mut failed = false;
        poll_retirement(&mut retiring, &mut failed);
        assert!(retiring.is_some());
        assert!(!failed);
        tx.send(Ok(())).unwrap();
        poll_retirement(&mut retiring, &mut failed);
        assert!(retiring.is_none());
        assert!(!failed);
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn successful_retirement_after_failure_allows_replacement() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.send(Err(std::io::Error::other("temporary retirement failure")))
            .unwrap();
        let mut retiring = Some(rx);
        let mut failed = false;
        poll_retirement(&mut retiring, &mut failed);
        assert!(failed);
        let (retry_tx, retry_rx) = std::sync::mpsc::sync_channel(1);
        retry_tx.send(Ok(())).unwrap();
        retiring = Some(retry_rx);
        poll_retirement(&mut retiring, &mut failed);
        assert!(retiring.is_none());
        assert!(!failed, "verified cleanup must unblock replacement");
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn failed_or_disconnected_retirement_blocks_replacement() {
        for disconnected in [false, true] {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            if disconnected {
                drop(tx);
            } else {
                tx.send(Err(std::io::Error::other("failure"))).unwrap();
            }
            let mut retiring = Some(rx);
            let mut failed = false;
            poll_retirement(&mut retiring, &mut failed);
            assert!(retiring.is_none());
            assert!(failed);
        }
    }

    #[test]
    fn queued_attachment_changes_are_applied_before_the_next_dispatch() {
        for size in [4095, 4096, 4097, 65536] {
            for is_toggle in [true, false] {
                let dir = std::env::temp_dir().join(format!(
                    "vold-binary-dispatch-{}-{size}-{is_toggle}",
                    std::process::id()
                ));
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
                    let second = if is_toggle {
                        ControlRequestWire::Toggle {}
                    } else {
                        attach("second")
                    };
                    let connect = || {
                        let path = path.clone();
                        let (tx, rx) = std::sync::mpsc::sync_channel(1);
                        std::thread::spawn(move || {
                            let _ = tx.send(UnixStream::connect(path));
                        });
                        rx.recv_timeout(std::time::Duration::from_secs(1))
                            .expect("connect timed out")
                            .unwrap()
                    };
                    let mut first_client = connect();
                    let mut second_client = connect();
                    first_client
                        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
                        .unwrap();
                    second_client
                        .set_read_timeout(Some(std::time::Duration::from_secs(1)))
                        .unwrap();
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
                        let deadline =
                            std::time::Instant::now() + std::time::Duration::from_secs(1);
                        let mut remaining = data.as_slice();
                        while !remaining.is_empty() {
                            assert!(std::time::Instant::now() < deadline, "write timed out");
                            match client.write(remaining) {
                                Ok(0) => panic!("socket closed during write"),
                                Ok(n) => remaining = &remaining[n..],
                                Err(e)
                                    if e.kind() == std::io::ErrorKind::WouldBlock
                                        || e.kind() == std::io::ErrorKind::Interrupted =>
                                {
                                    std::thread::yield_now()
                                }
                                Err(e) => panic!("write failed: {e}"),
                            }
                        }
                        client.set_nonblocking(false).unwrap();
                    }
                    let mut apply =
                        |daemon: &mut vold::daemon::DesktopDaemon<_, _, _>,
                         _client: &mut Option<vold::session::NiriSessionClient>,
                         change: (String, String, Option<String>)| {
                            applied.push(change.0.clone());
                            daemon.session = vold::session::SessionCache::from_snapshot(
                                vold::session::SessionSnapshot {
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
                                },
                            );
                        };
                    dispatch_control_once(&server, &mut daemon, &mut None, true, &mut apply);
                    assert_eq!(daemon.session.snapshot().focused_output, "first");
                    let mut response = Vec::new();
                    first_client.read_to_end(&mut response).unwrap();
                    let parsed: vold_contract::ControlResponse =
                        serde_json::from_slice(&response).unwrap();
                    assert!(matches!(
                        parsed.as_wire(),
                        vold_contract::ControlResponseWire::Success { ok: true, .. }
                    ));
                    dispatch_control_once(&server, &mut daemon, &mut None, true, &mut apply);
                    assert_eq!(
                        daemon.session.snapshot().focused_output,
                        if is_toggle { "first" } else { "second" }
                    );
                    response.clear();
                    second_client.read_to_end(&mut response).unwrap();
                    let parsed: vold_contract::ControlResponse =
                        serde_json::from_slice(&response).unwrap();
                    assert!(matches!(
                        parsed.as_wire(),
                        vold_contract::ControlResponseWire::Success { ok: true, .. }
                    ));
                }
                assert_eq!(
                    applied,
                    if is_toggle {
                        vec!["first"]
                    } else {
                        vec!["first", "second"]
                    }
                );
                if is_toggle {
                    assert_eq!(outputs.borrow().first().map(String::as_str), Some("first"));
                }
                drop(server);
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }
}
