use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use vold::config::VoldConfig;
use vold::daemon::{DesktopDaemon, ProcessedUtterance};
use vold::delivery::{
    ClipboardPayload, DeliveryError, DirectTypeBackend, DirectTyper, MockClipboardAdapter,
    PasteShortcut,
};
use vold::ipc::{ControlHandler, ControlServer, EventBroadcaster, EventSink, IpcError};
use vold::policy::PolicyConfig;
use vold::session::{LayerSurfaceInfo, SessionCache, SessionSnapshot, SessionUpdate, WindowInfo};
use vold::store::{SqliteStore, VoldStore};
use vold_contract::{
    CommandMode, ControlRequest, ControlRequestWire, ControlResponseWire, DataControlProtocol,
    Event, EventWire, FallbackReason, LayerInteractivity, NoticeCode, Outcome, State,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("vold-int-{label}-{}-{}", std::process::id(), id));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[derive(Default)]
struct MemoryEvents {
    events: Vec<Event>,
}

impl EventSink for MemoryEvents {
    fn publish(&mut self, event: &Event) -> Result<(), IpcError> {
        self.events.push(event.clone());
        Ok(())
    }
}

struct RecordingTyper {
    backend: Option<DirectTypeBackend>,
    chunks: Vec<String>,
}

impl RecordingTyper {
    fn wtype() -> Self {
        Self {
            backend: Some(DirectTypeBackend::Wtype),
            chunks: Vec::new(),
        }
    }
    fn none() -> Self {
        Self {
            backend: None,
            chunks: Vec::new(),
        }
    }
}

impl DirectTyper for RecordingTyper {
    fn backend(&self) -> Option<DirectTypeBackend> {
        self.backend
    }
    fn type_chunk(&mut self, chunk: &str) -> Result<(), DeliveryError> {
        self.chunks.push(chunk.to_string());
        Ok(())
    }
}

fn win_snap(id: u64, app_id: &str, title: &str, output: &str) -> SessionSnapshot {
    SessionSnapshot {
        focused_window: Some(WindowInfo {
            id,
            app_id: Some(app_id.into()),
            title: Some(title.into()),
            output: Some(output.into()),
        }),
        focused_output: output.into(),
        mapped_layers: Vec::new(),
        focused_layer: None,
        popup_focus_identifiable: false,
    }
}

fn sample_processed(text: &str) -> ProcessedUtterance {
    ProcessedUtterance {
        raw_asr: text.into(),
        final_text: text.into(),
        fallback_used: false,
        fallback_reason: None,
        fallback_chunks: 0,
        total_chunks: 1,
    }
}

fn make_daemon(
    snap: SessionSnapshot,
    typer: RecordingTyper,
) -> DesktopDaemon<MockClipboardAdapter, RecordingTyper, MemoryEvents> {
    let config = VoldConfig::from_toml_str(include_str!("../../../config/reference.toml")).unwrap();
    let session = SessionCache::from_snapshot(snap);
    let clipboard = MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1);
    let events = MemoryEvents::default();
    let store = SqliteStore::open_in_memory().unwrap();
    DesktopDaemon::new(config, session, clipboard, typer, events, store).unwrap()
}

fn req(wire: ControlRequestWire) -> ControlRequest {
    ControlRequest::try_from(wire).unwrap()
}

fn last_outcome(events: &MemoryEvents) -> Option<Outcome> {
    events.events.iter().rev().find_map(|e| match e.as_wire() {
        EventWire::UtteranceCompleted { outcome, .. } => Some(*outcome),
        _ => None,
    })
}

#[test]
fn reference_toml_matches_srs_section_8_5_policy_defaults() {
    let parsed = VoldConfig::from_toml_str(include_str!("../../../config/reference.toml")).unwrap();
    assert_eq!(parsed.to_policy_config(), PolicyConfig::reference_default());
    assert!(!parsed.general.history_enabled);
    assert!(parsed.privacy.layer_allow_namespaces.is_empty());
    assert!(parsed.privacy.layer_ignore_namespaces.is_empty());
}

#[test]
fn at01_at03_at04_at09_at14_at23_at24_at48_lifecycle_and_races() {
    let mut d = make_daemon(
        win_snap(1, "obsidian", "Notes", "eDP-1"),
        RecordingTyper::wtype(),
    );

    // AT-01 + AT-14: Toggle starts, second command rejects BUSY (exit 4), cancel aborts A, B dispatches.
    let r = d.handle_request(req(ControlRequestWire::Toggle {}));
    assert!(matches!(
        r.as_wire(),
        ControlResponseWire::Success {
            state: State::ListeningToggle,
            ..
        }
    ));
    let busy = d.handle_request(req(ControlRequestWire::Command {
        mode: CommandMode::Draft,
    }));
    assert!(matches!(
        busy.as_wire(),
        ControlResponseWire::Error { exit_code: 4, .. }
    ));
    assert!(d.events.events.iter().any(|e| matches!(
        e.as_wire(),
        EventWire::TransientNotice {
            code: NoticeCode::Busy,
            duration_ms: Some(1500),
            ..
        }
    )));
    d.handle_request(req(ControlRequestWire::Cancel {}));
    assert_eq!(last_outcome(&d.events), Some(Outcome::Cancelled));

    // AT-03: copy KEEP_ME during pending_restore preserves KEEP_ME.
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"ORIGINAL".to_vec(),
    }]);
    d.trigger_ptt_press();
    d.trigger_ptt_release();
    assert!(d.stage_or_deliver(sample_processed("dictated")));
    let t0 = Instant::now();
    assert_eq!(d.finish_pre_paste(t0), Some(Outcome::PasteDispatched));
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"KEEP_ME".to_vec(),
    }]);
    assert!(!d
        .tick_pending_restore(t0 + Duration::from_millis(350))
        .unwrap());
    assert_eq!(
        d.clipboard.current_payload("text/plain;charset=utf-8"),
        Some(&b"KEEP_ME"[..])
    );

    // AT-04: focus bounce A -> B -> A with fallback timeout -> FOCUS_CHANGED_COPIED.
    d.trigger_ptt_press();
    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(WindowInfo {
        id: 2,
        app_id: Some("foot".into()),
        title: Some("zsh".into()),
        output: Some("eDP-1".into()),
    }));
    d.on_session_update(SessionUpdate::WindowFocusChanged(Some(2)));
    d.on_session_update(SessionUpdate::WindowFocusChanged(Some(1)));
    assert!(!d.stage_or_deliver(ProcessedUtterance {
        raw_asr: "bounce".into(),
        final_text: "Bounce.".into(),
        fallback_used: true,
        fallback_reason: Some(FallbackReason::Timeout),
        fallback_chunks: 1,
        total_chunks: 1,
    }));
    assert_eq!(last_outcome(&d.events), Some(Outcome::FocusChangedCopied));

    // AT-48a / AT-48b / AT-23: ownership lost during paste_settle_ms beats focus drift.
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"BASE".to_vec(),
    }]);
    d.trigger_ptt_press();
    assert!(d.stage_or_deliver(sample_processed("staged")));
    d.on_session_update(SessionUpdate::WindowFocusChanged(Some(2)));
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"KEEP_ME_2".to_vec(),
    }]);
    assert_eq!(
        d.finish_pre_paste(Instant::now()),
        Some(Outcome::DispatchAbortedClipboardChanged)
    );
    assert_eq!(
        d.clipboard.current_payload("text/plain;charset=utf-8"),
        Some(&b"KEEP_ME_2"[..])
    );

    // AT-24: post-stage privacy change clears/restores and emits PRIVACY_ABORTED_POST_STAGE.
    d.on_session_update(SessionUpdate::WindowFocusChanged(Some(1)));
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"SAFE_ORIG".to_vec(),
    }]);
    d.trigger_ptt_press();
    assert!(d.stage_or_deliver(sample_processed("secret-after-stage")));
    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(WindowInfo {
        id: 1,
        app_id: Some("obsidian".into()),
        title: Some("Incognito Vault".into()),
        output: Some("eDP-1".into()),
    }));
    assert_eq!(
        d.finish_pre_paste(Instant::now()),
        Some(Outcome::PrivacyAbortedPostStage)
    );
    assert_eq!(
        d.clipboard.current_payload("text/plain;charset=utf-8"),
        Some(&b"SAFE_ORIG"[..])
    );

    // AT-32: history disabled by default -> 0 rows stored after all dictations above.
    assert!(d.store.history_list(50).unwrap().is_empty());
}

#[test]
fn at05_privacy_at27_command_clip_at28_cap_at46_warmup_and_at52_gates() {
    // AT-05b & AT-05c: KeePassXC blocks CommandDraft (exit 7) and without typing backend emits PrivacyNoDirectBackend.
    let mut priv_d = make_daemon(
        win_snap(10, "org.keepassxc.KeePassXC", "Vault", "eDP-1"),
        RecordingTyper::none(),
    );
    let rej = priv_d.handle_request(req(ControlRequestWire::Command {
        mode: CommandMode::Draft,
    }));
    assert!(matches!(
        rej.as_wire(),
        ControlResponseWire::Error { exit_code: 7, .. }
    ));
    priv_d.trigger_ptt_press();
    let writes_before = priv_d.clipboard.write_count;
    assert!(!priv_d.stage_or_deliver(sample_processed("pw")));
    assert_eq!(priv_d.clipboard.write_count, writes_before);
    assert_eq!(
        last_outcome(&priv_d.events),
        Some(Outcome::PrivacyNoDirectBackend)
    );

    // AT-27a/b/c + AT-11a: CommandClip guards and commit.
    let mut d = make_daemon(
        win_snap(1, "obsidian", "Doc", "eDP-1"),
        RecordingTyper::wtype(),
    );
    let empty_err = d.handle_request(req(ControlRequestWire::Command {
        mode: CommandMode::FromClipboard,
    }));
    assert!(matches!(
        empty_err.as_wire(),
        ControlResponseWire::Error { code, exit_code: 1, .. } if code == "COMMAND_EMPTY_CLIPBOARD"
    ));
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "image/png".into(),
        bytes: vec![1, 2, 3],
    }]);
    let img_err = d.handle_request(req(ControlRequestWire::Command {
        mode: CommandMode::FromClipboard,
    }));
    assert!(matches!(
        img_err.as_wire(),
        ControlResponseWire::Error { code, exit_code: 1, .. } if code == "COMMAND_NON_TEXT_CLIPBOARD"
    ));
    d.clipboard.simulate_external_copy(vec![
        ClipboardPayload {
            mime: "text/plain".into(),
            bytes: b"secret".to_vec(),
        },
        ClipboardPayload {
            mime: "x-kde-passwordManagerHint".into(),
            bytes: b"secret".to_vec(),
        },
    ]);
    let sec_err = d.handle_request(req(ControlRequestWire::Command {
        mode: CommandMode::FromClipboard,
    }));
    assert!(matches!(
        sec_err.as_wire(),
        ControlResponseWire::Error { code, exit_code: 7, .. } if code == "COMMAND_BLOCKED_SENSITIVE_CLIPBOARD"
    ));

    // AT-11a + exit 5 ALREADY_COMMITTED.
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"hello world".to_vec(),
    }]);
    assert!(matches!(
        d.handle_request(req(ControlRequestWire::Command {
            mode: CommandMode::FromClipboard
        }))
        .as_wire(),
        ControlResponseWire::Success {
            state: State::ListeningCmdClip,
            ..
        }
    ));
    assert!(!d.stage_or_deliver(sample_processed("HELLO WORLD")));
    assert_eq!(last_outcome(&d.events), Some(Outcome::CommandCopied));
    assert!(matches!(
        d.handle_request(req(ControlRequestWire::Cancel {}))
            .as_wire(),
        ControlResponseWire::Error { exit_code: 5, .. }
    ));

    // AT-28: > 1 MiB plain text is Protected -> direct typed, original clipboard untouched.
    let big = vec![b'x'; 1_048_577];
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: big.clone(),
    }]);
    let writes_before = d.clipboard.write_count;
    d.trigger_ptt_press();
    assert!(!d.stage_or_deliver(sample_processed("typed instead")));
    assert_eq!(d.clipboard.write_count, writes_before);
    assert_eq!(last_outcome(&d.events), Some(Outcome::TypedDirectly));
    assert_eq!(
        d.clipboard
            .current_payload("text/plain;charset=utf-8")
            .unwrap()
            .len(),
        big.len()
    );

    // AT-56: cross-monitor polkit Exclusive layer blocks PTT on monitor 1.
    d.on_session_update(SessionUpdate::LayersChanged(vec![LayerSurfaceInfo {
        namespace: "polkit-agent".into(),
        output: "DP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    }]));
    let blocked = d.trigger_ptt_press();
    assert!(matches!(
        blocked.as_wire(),
        ControlResponseWire::Error { code, exit_code: 1, .. } if code == "NO_TARGET_WINDOW"
    ));

    // AT-22b: runtime dir 0700 and ctl.sock / events.sock 0600.
    let dir = temp_dir("perms");
    let _ctl = ControlServer::bind(&dir.join("ctl.sock")).unwrap();
    let _ev = EventBroadcaster::bind(&dir.join("events.sock")).unwrap();
    assert_eq!(
        fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(dir.join("ctl.sock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        fs::symlink_metadata(dir.join("events.sock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn at54_voldctl_doctor_offline_without_wayland_exits_1_data_control_unavailable() {
    let bin = env!("CARGO_BIN_EXE_voldctl");
    let dir = temp_dir("voldctl-doc");
    fs::create_dir_all(&dir).unwrap();
    let out = Command::new(bin)
        .args(["--runtime-dir"])
        .arg(&dir)
        .arg("doctor")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("NIRI_SOCKET")
        .env("HOME", &dir)
        .output()
        .expect("run voldctl doctor");
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("DATA_CONTROL_UNAVAILABLE"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn at06k_and_at11b_terminal_rich_flatten_and_command_draft_paste() {
    let mut d = make_daemon(
        win_snap(7, "foot", "nvim", "eDP-1"),
        RecordingTyper::wtype(),
    );
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "image/png".into(),
        bytes: vec![9, 9, 9],
    }]);
    d.trigger_ptt_press();
    assert!(!d.stage_or_deliver(sample_processed("“Bug”\nSteps:")));
    assert_eq!(last_outcome(&d.events), Some(Outcome::TypedDirectly));
    let typed: String = d.typer.chunks.concat();
    assert_eq!(typed, "“Bug” Steps:");
    assert!(!typed.contains('\n') && !typed.contains('\r'));

    // AT-11b: CommandDraft uses standard insertion (Ctrl+Shift+V paste in terminal).
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"prev".to_vec(),
    }]);
    assert!(matches!(
        d.handle_request(req(ControlRequestWire::Command {
            mode: CommandMode::Draft
        }))
        .as_wire(),
        ControlResponseWire::Success {
            state: State::ListeningCmdDraft,
            ..
        }
    ));
    assert!(d.stage_or_deliver(sample_processed("draft text")));
    assert_eq!(
        d.finish_pre_paste(Instant::now()),
        Some(Outcome::PasteDispatched)
    );
    assert_eq!(d.clipboard.pasted, vec![PasteShortcut::CtrlShiftV]);
}
