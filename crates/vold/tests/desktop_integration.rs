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
    PasteShortcut, PasteTarget,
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
            pid: None,
            is_xwayland: false,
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
        pid: None,
        is_xwayland: false,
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
        pid: None,
        is_xwayland: false,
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

#[test]
fn at44_cancel_during_paste_settle_restores_or_preserves_without_paste() {
    let mut d = make_daemon(
        win_snap(1, "obsidian", "Notes", "eDP-1"),
        RecordingTyper::wtype(),
    );

    // Owned case: restores "ORIGINAL" with zero paste keystrokes and one CANCELLED.
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"ORIGINAL".to_vec(),
    }]);
    d.trigger_ptt_press();
    d.trigger_ptt_release();
    assert!(d.stage_or_deliver(sample_processed("staged secret")));
    assert_eq!(d.state(), State::StagingDispatch);
    let cancel_resp = d.handle_request(req(ControlRequestWire::Cancel {}));
    assert!(matches!(
        cancel_resp.as_wire(),
        ControlResponseWire::Success {
            state: State::Idle,
            ..
        }
    ));
    assert!(d.clipboard.pasted.is_empty());
    assert_eq!(last_outcome(&d.events), Some(Outcome::Cancelled));
    assert_eq!(
        d.clipboard.current_payload("text/plain;charset=utf-8"),
        Some(&b"ORIGINAL"[..])
    );
    let cancelled_count = d
        .events
        .events
        .iter()
        .filter(|e| {
            matches!(
                e.as_wire(),
                EventWire::UtteranceCompleted {
                    outcome: Outcome::Cancelled,
                    ..
                }
            )
        })
        .count();
    assert_eq!(cancelled_count, 1);

    // Ownership-lost case: preserves "NEWER" copied before cancel.
    d.trigger_ptt_press();
    d.trigger_ptt_release();
    assert!(d.stage_or_deliver(sample_processed("staged secret 2")));
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"NEWER".to_vec(),
    }]);
    let cancel_resp = d.handle_request(req(ControlRequestWire::Cancel {}));
    assert!(matches!(
        cancel_resp.as_wire(),
        ControlResponseWire::Success {
            state: State::Idle,
            ..
        }
    ));
    assert!(d.clipboard.pasted.is_empty());
    assert_eq!(
        d.clipboard.current_payload("text/plain;charset=utf-8"),
        Some(&b"NEWER"[..])
    );
}

#[test]
fn abort_from_pipeline_and_command_copied_autodismiss() {
    let mut d = make_daemon(
        win_snap(1, "obsidian", "Notes", "eDP-1"),
        RecordingTyper::wtype(),
    );
    d.trigger_ptt_press();
    let uid = d.policy.active_utterance_id().unwrap();
    d.notify_cold_warmup(uid);
    d.abort_from_pipeline(uid, Outcome::NoSpeech);
    assert_eq!(d.state(), State::Idle);
    assert_eq!(last_outcome(&d.events), Some(Outcome::NoSpeech));

    // AT-46 event ordering: transient_cleared precedes utterance_completed.
    let cleared_idx = d
        .events
        .events
        .iter()
        .position(|e| matches!(e.as_wire(), EventWire::TransientCleared { .. }))
        .unwrap();
    let completed_idx = d
        .events
        .events
        .iter()
        .position(|e| {
            matches!(
                e.as_wire(),
                EventWire::UtteranceCompleted {
                    outcome: Outcome::NoSpeech,
                    ..
                }
            )
        })
        .unwrap();
    assert!(cleared_idx < completed_idx);

    // CommandCopied auto-dismisses after 4,000 ms.
    d.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"source text".to_vec(),
    }]);
    d.handle_request(req(ControlRequestWire::Command {
        mode: CommandMode::FromClipboard,
    }));
    assert!(!d.stage_or_deliver(sample_processed("SOURCE TEXT")));
    assert_eq!(d.state(), State::CommandCopied);
    d.tick_pending_restore(Instant::now() + Duration::from_millis(4_100))
        .unwrap();
    assert_eq!(d.state(), State::Idle);
}

#[test]
fn m2_privacy_profiles_surface_ambiguity_and_command_clip_abort() {
    // AT-05a: KeePassXC focus switch discards with zero clipboard writes.
    let mut d = make_daemon(
        win_snap(10, "org.keepassxc.KeePassXC", "Vault", "eDP-1"),
        RecordingTyper::wtype(),
    );
    let writes_before = d.clipboard.write_count;
    d.trigger_ptt_press();
    d.on_session_update(SessionUpdate::WindowFocusChanged(None));
    assert!(!d.stage_or_deliver(sample_processed("secret")));
    assert_eq!(d.clipboard.write_count, writes_before);
    assert_eq!(
        last_outcome(&d.events),
        Some(Outcome::FocusChangedDiscarded)
    );

    // AT-38a: browser tab titled "vim tutorial" stays default profile.
    let mut browser = make_daemon(
        win_snap(2, "google-chrome", "vim tutorial - Google Chrome", "eDP-1"),
        RecordingTyper::wtype(),
    );
    browser.trigger_ptt_press();
    assert!(browser.events.events.iter().any(|e| matches!(
        e.as_wire(),
        EventWire::StateChanged { profile: Some(p), .. } if p == "default"
    )));

    // AT-45b + AT-52e: launcher opening mid-recording -> TARGET_LOST_DISCARDED.
    let mut l = make_daemon(
        win_snap(3, "obsidian", "Doc", "eDP-1"),
        RecordingTyper::wtype(),
    );
    l.trigger_ptt_press();
    l.on_session_update(SessionUpdate::LayersChanged(vec![LayerSurfaceInfo {
        namespace: "dms:spotlight".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    }]));
    assert!(!l.stage_or_deliver(sample_processed("dropped")));
    assert_eq!(last_outcome(&l.events), Some(Outcome::TargetLostDiscarded));

    // AT-52h: single OnDemand pop-up while underlying window focused blocks trigger.
    l.on_session_update(SessionUpdate::LayersChanged(vec![LayerSurfaceInfo {
        namespace: "unknown-popup".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::OnDemand,
    }]));
    let rej = l.trigger_ptt_press();
    assert!(matches!(
        rej.as_wire(),
        ControlResponseWire::Error { code, exit_code: 1, .. } if code == "NO_TARGET_WINDOW"
    ));

    // AT-52i: Exclusive layer opening after stage suppresses paste and restores original.
    l.on_session_update(SessionUpdate::LayersChanged(Vec::new()));
    l.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"SAFE".to_vec(),
    }]);
    l.trigger_ptt_press();
    assert!(l.stage_or_deliver(sample_processed("staged")));
    l.on_session_update(SessionUpdate::LayersChanged(vec![LayerSurfaceInfo {
        namespace: "polkit-agent".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    }]));
    assert_eq!(
        l.finish_pre_paste(Instant::now()),
        Some(Outcome::TargetLostAbortedPostStage)
    );
    assert!(l.clipboard.pasted.is_empty());
    assert_eq!(
        l.clipboard.current_payload("text/plain;charset=utf-8"),
        Some(&b"SAFE"[..])
    );

    // AT-26a/b: identical-content external recopy during pending_restore cancels restore.
    let mut c = make_daemon(
        win_snap(1, "obsidian", "Doc", "eDP-1"),
        RecordingTyper::wtype(),
    );
    c.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"ORIG".to_vec(),
    }]);
    c.trigger_ptt_press();
    assert!(c.stage_or_deliver(sample_processed("approved")));
    let t0 = Instant::now();
    assert_eq!(c.finish_pre_paste(t0), Some(Outcome::PasteDispatched));
    // External copy of exact same text ("approved") invalidates our source ID.
    c.clipboard.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"approved".to_vec(),
    }]);
    assert!(!c
        .tick_pending_restore(t0 + Duration::from_millis(350))
        .unwrap());
    assert_eq!(
        c.clipboard.current_payload("text/plain;charset=utf-8"),
        Some(&b"approved"[..])
    );

    // AT-55: layer_ignore_namespaces allows OnDemand bar without tripping gate.
    let mut cfg =
        VoldConfig::from_toml_str(include_str!("../../../config/reference.toml")).unwrap();
    cfg.privacy.layer_ignore_namespaces = vec!["dms:bar".into()];
    let mut ignored = DesktopDaemon::new(
        cfg,
        SessionCache::from_snapshot(win_snap(1, "obsidian", "Doc", "eDP-1")),
        MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        RecordingTyper::wtype(),
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    ignored.on_session_update(SessionUpdate::LayersChanged(vec![LayerSurfaceInfo {
        namespace: "dms:bar".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::OnDemand,
    }]));
    ignored.trigger_ptt_press();
    assert!(ignored.stage_or_deliver(sample_processed("allowed")));
    assert_eq!(
        ignored.finish_pre_paste(Instant::now()),
        Some(Outcome::PasteDispatched)
    );
}

#[test]
fn telemetry_reports_redacted_active_target() {
    use vold::ipc::ControlHandler;

    let mut d = make_daemon(
        win_snap(47, "antigravity-app", "SECRET_TITLE_DO_NOT_LEAK", "eDP-1"),
        RecordingTyper::wtype(),
    );
    let resp = d.handle_request(req(ControlRequestWire::Telemetry {}));
    let encoded = serde_json::to_string(&resp).unwrap();
    assert!(!encoded.contains("SECRET_TITLE_DO_NOT_LEAK"));
    match resp.as_wire() {
        ControlResponseWire::Success {
            data: Some(data), ..
        } => {
            let target = data.get("target").expect("target field present");
            assert_eq!(target["ready"], serde_json::json!(true));
            assert_eq!(target["kind"], serde_json::json!("window"));
            assert_eq!(target["app_id"], serde_json::json!("antigravity-app"));
            assert_eq!(target["paste_shortcut"], serde_json::json!("ctrl+v"));
            assert_eq!(target["is_terminal"], serde_json::json!(false));
        }
        _ => panic!("expected telemetry success with data"),
    }
}

struct FailingEmitClipboard {
    inner: MockClipboardAdapter,
    last_target: Option<PasteTarget>,
}

impl vold::delivery::ClipboardAdapter for FailingEmitClipboard {
    fn protocol(&self) -> DataControlProtocol {
        self.inner.protocol()
    }
    fn inspect_offer(&mut self) -> Result<vold::delivery::ClipboardOffer, DeliveryError> {
        self.inner.inspect_offer()
    }
    fn snapshot_restorable(
        &mut self,
        restorable_mimes: &[String],
        max_bytes: usize,
    ) -> Result<vold::delivery::ClipboardSnapshot, DeliveryError> {
        self.inner.snapshot_restorable(restorable_mimes, max_bytes)
    }
    fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError> {
        self.inner.stage_secret(text)
    }
    fn publish_recovery(&mut self, _text: &str) -> Result<(), DeliveryError> {
        Err(DeliveryError::ProtocolUnavailable)
    }
    fn ownership(&self, source_id: u64) -> vold::delivery::SourceOwnership {
        self.inner.ownership(source_id)
    }
    fn restore(
        &mut self,
        source_id: u64,
        snapshot: &vold::delivery::ClipboardSnapshot,
    ) -> Result<(), DeliveryError> {
        self.inner.restore(source_id, snapshot)
    }
    fn clear_if_owned(&mut self, source_id: u64) -> Result<(), DeliveryError> {
        self.inner.clear_if_owned(source_id)
    }
    fn emit_paste(&mut self, _shortcut: PasteShortcut) -> Result<(), DeliveryError> {
        Err(DeliveryError::TargetMismatch)
    }
    fn emit_paste_for_target(
        &mut self,
        _shortcut: PasteShortcut,
        target: &PasteTarget,
    ) -> Result<(), DeliveryError> {
        self.last_target = Some(target.clone());
        Err(DeliveryError::TargetMismatch)
    }
}

struct FailMidTypingTyper {
    fail_after: usize,
    fail_err: DeliveryError,
    chunks: Vec<String>,
    supports: bool,
    xdotool_only: bool,
    seen_targets: Vec<PasteTarget>,
    supported_targets: std::cell::RefCell<Vec<PasteTarget>>,
}

impl FailMidTypingTyper {
    fn new(fail_after: usize, fail_err: DeliveryError, supports: bool) -> Self {
        Self {
            fail_after,
            fail_err,
            chunks: Vec::new(),
            supports,
            xdotool_only: false,
            seen_targets: Vec::new(),
            supported_targets: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl DirectTyper for FailMidTypingTyper {
    fn backend(&self) -> Option<DirectTypeBackend> {
        if self.xdotool_only || !self.supports {
            None
        } else {
            Some(DirectTypeBackend::Wtype)
        }
    }
    fn supports_target(&self, target: &PasteTarget) -> bool {
        self.supported_targets.borrow_mut().push(target.clone());
        if self.xdotool_only {
            target.is_xwayland && self.supports
        } else {
            self.supports
        }
    }
    fn type_chunk(&mut self, chunk: &str) -> Result<(), DeliveryError> {
        if self.chunks.len() >= self.fail_after {
            return Err(self.fail_err.clone());
        }
        self.chunks.push(chunk.to_string());
        Ok(())
    }
    fn type_chunk_for_target(
        &mut self,
        chunk: &str,
        target: &PasteTarget,
    ) -> Result<(), DeliveryError> {
        self.seen_targets.push(target.clone());
        self.type_chunk(chunk)
    }
}

#[test]
fn xwayland_paste_failure_emits_target_lost_and_mid_typing_emits_partial_aborted() {
    let config = VoldConfig::from_toml_str(include_str!("../../../config/reference.toml")).unwrap();
    let xw_snap = SessionSnapshot {
        focused_window: Some(WindowInfo {
            id: 50,
            app_id: Some("Wine".into()),
            title: Some("WinApp".into()),
            output: Some("eDP-1".into()),
            pid: Some(999),
            is_xwayland: true,
        }),
        focused_output: "eDP-1".into(),
        mapped_layers: Vec::new(),
        focused_layer: None,
        popup_focus_identifiable: false,
    };
    let expected_target = PasteTarget {
        app_id: Some("Wine".into()),
        is_xwayland: true,
    };

    // Paste failure restores clipboard, forwards PasteTarget, and emits TargetLostDiscarded.
    let mut d = DesktopDaemon::new(
        config.clone(),
        SessionCache::from_snapshot(xw_snap.clone()),
        FailingEmitClipboard {
            inner: MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            last_target: None,
        },
        RecordingTyper::wtype(),
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    d.clipboard
        .inner
        .simulate_external_copy(vec![ClipboardPayload {
            mime: "text/plain;charset=utf-8".into(),
            bytes: b"KEEP_ORIG".to_vec(),
        }]);
    d.trigger_ptt_press();
    assert!(d.stage_or_deliver(sample_processed("staged")));
    let outcome = d.finish_pre_paste(Instant::now());
    assert_eq!(outcome, Some(Outcome::TargetLostDiscarded));
    assert_eq!(d.clipboard.last_target.as_ref(), Some(&expected_target));
    assert_eq!(last_outcome(&d.events), Some(Outcome::TargetLostDiscarded));
    assert_eq!(
        d.clipboard
            .inner
            .current_payload("text/plain;charset=utf-8"),
        Some(&b"KEEP_ORIG"[..])
    );

    // Mid-typing target mismatch after 1 chunk emits PartialTypingAborted and forwards target.
    let mut d_partial = DesktopDaemon::new(
        config.clone(),
        SessionCache::from_snapshot(xw_snap.clone()),
        MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        FailMidTypingTyper::new(1, DeliveryError::TargetMismatch, true),
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    d_partial
        .clipboard
        .simulate_external_copy(vec![ClipboardPayload {
            mime: "image/png".into(),
            bytes: vec![1, 2, 3],
        }]);
    d_partial.trigger_ptt_press();
    assert!(!d_partial.stage_or_deliver(sample_processed("abcdefghijkl")));
    assert_eq!(
        last_outcome(&d_partial.events),
        Some(Outcome::PartialTypingAborted)
    );
    assert!(d_partial
        .typer
        .supported_targets
        .borrow()
        .iter()
        .all(|t| t == &expected_target));
    assert!(!d_partial.typer.supported_targets.borrow().is_empty());
    assert_eq!(
        d_partial.typer.seen_targets,
        vec![expected_target.clone(), expected_target.clone()]
    );

    // Target mismatch before first chunk (0 chunks typed) emits TargetLostDiscarded.
    let mut d_zero = DesktopDaemon::new(
        config.clone(),
        SessionCache::from_snapshot(xw_snap.clone()),
        MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        FailMidTypingTyper::new(0, DeliveryError::TargetMismatch, true),
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    d_zero
        .clipboard
        .simulate_external_copy(vec![ClipboardPayload {
            mime: "image/png".into(),
            bytes: vec![1, 2, 3],
        }]);
    d_zero.trigger_ptt_press();
    assert!(!d_zero.stage_or_deliver(sample_processed("abcdefghijkl")));
    assert_eq!(
        last_outcome(&d_zero.events),
        Some(Outcome::TargetLostDiscarded)
    );
    assert_eq!(d_zero.typer.seen_targets, vec![expected_target.clone()]);

    // Non-BackendUnavailable 0-chunk error (DeliveryError::Io) emits TargetLostDiscarded,
    // not PrivacyNoDirectBackend.
    let mut d_io = DesktopDaemon::new(
        config.clone(),
        SessionCache::from_snapshot(xw_snap.clone()),
        MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        FailMidTypingTyper::new(0, DeliveryError::Io("exit 1".into()), true),
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    d_io.clipboard
        .simulate_external_copy(vec![ClipboardPayload {
            mime: "image/png".into(),
            bytes: vec![1, 2, 3],
        }]);
    d_io.trigger_ptt_press();
    assert!(!d_io.stage_or_deliver(sample_processed("abcdefghijkl")));
    assert_eq!(
        last_outcome(&d_io.events),
        Some(Outcome::TargetLostDiscarded)
    );

    // BackendUnavailable at chunk 0 emits PrivacyNoDirectBackend.
    let mut d_unavail = DesktopDaemon::new(
        config.clone(),
        SessionCache::from_snapshot(xw_snap.clone()),
        MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        FailMidTypingTyper::new(0, DeliveryError::BackendUnavailable, true),
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    d_unavail
        .clipboard
        .simulate_external_copy(vec![ClipboardPayload {
            mime: "image/png".into(),
            bytes: vec![1, 2, 3],
        }]);
    d_unavail.trigger_ptt_press();
    assert!(!d_unavail.stage_or_deliver(sample_processed("abcdefghijkl")));
    assert_eq!(
        last_outcome(&d_unavail.events),
        Some(Outcome::PrivacyNoDirectBackend)
    );

    // Sensitive XWayland with xdotool-only typer (backend() == None) types directly with
    // zero clipboard writes and emits PartialTypingAborted on mid-typing focus loss.
    let mut xdo_typer = FailMidTypingTyper::new(1, DeliveryError::TargetMismatch, true);
    xdo_typer.xdotool_only = true;
    assert_eq!(xdo_typer.backend(), None);
    let mut d_xdo_sens = DesktopDaemon::new(
        config,
        SessionCache::from_snapshot(xw_snap),
        MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        xdo_typer,
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    d_xdo_sens
        .clipboard
        .simulate_external_copy(vec![ClipboardPayload {
            mime: "x-kde-passwordManagerHint".into(),
            bytes: b"secret".to_vec(),
        }]);
    let writes_before = d_xdo_sens.clipboard.write_count;
    d_xdo_sens.trigger_ptt_press();
    assert!(!d_xdo_sens.stage_or_deliver(sample_processed("abcdefghijkl")));
    assert_eq!(d_xdo_sens.clipboard.write_count, writes_before);
    assert_eq!(
        last_outcome(&d_xdo_sens.events),
        Some(Outcome::PartialTypingAborted)
    );
    assert_eq!(
        d_xdo_sens.typer.seen_targets,
        vec![expected_target.clone(), expected_target]
    );

    // AttachSession forwards optional DISPLAY.
    d_zero.handle_request(req(ControlRequestWire::AttachSession {
        wayland_display: "wayland-1".into(),
        niri_socket: "/tmp/niri.sock".into(),
        display: Some(":0".into()),
    }));
    assert_eq!(
        d_zero.take_pending_attach(),
        Some((
            "wayland-1".into(),
            "/tmp/niri.sock".into(),
            Some(":0".into())
        ))
    );
}

#[test]
fn test_ac3_hung_gpu_probe_keeps_status_and_cancel_responsive() {
    if std::env::var_os("VOLD_TEST_HUNG_GPU_CHILD").is_none() {
        let dir = temp_dir("hung-gpu");
        fs::create_dir_all(&dir).unwrap();
        let probe = dir.join("nvidia-smi");
        fs::write(
            &probe,
            "#!/bin/sh\nprintf started > \"$VOLD_TEST_GPU_MARKER\"\nexec /bin/sleep 1\n",
        )
        .unwrap();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o700)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "test_ac3_hung_gpu_probe_keeps_status_and_cancel_responsive",
                "--nocapture",
            ])
            .env("VOLD_TEST_HUNG_GPU_CHILD", "1")
            .env("VOLD_TEST_GPU_MARKER", dir.join("started"))
            .env("PATH", &dir)
            .output()
            .unwrap();
        let _ = fs::remove_dir_all(dir);
        assert!(
            status.status.success(),
            "assertion failed: GPU child: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        return;
    }
    let mut daemon = make_daemon(
        win_snap(1, "obsidian", "Notes", "eDP-1"),
        RecordingTyper::wtype(),
    );
    daemon.handle_request(req(ControlRequestWire::Toggle {}));
    let start = Instant::now();
    daemon.handle_request(req(ControlRequestWire::Telemetry {}));
    assert!(start.elapsed() < Duration::from_millis(250));
    let marker = PathBuf::from(std::env::var_os("VOLD_TEST_GPU_MARKER").unwrap());
    let deadline = Instant::now() + Duration::from_millis(800);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(marker.exists());
    let start = Instant::now();
    let status = daemon.handle_request(req(ControlRequestWire::Status {}));
    let cancel = daemon.handle_request(req(ControlRequestWire::Cancel {}));
    assert!(start.elapsed() < Duration::from_millis(250));
    assert!(matches!(
        status.as_wire(),
        ControlResponseWire::Success { .. }
    ));
    assert!(matches!(
        cancel.as_wire(),
        ControlResponseWire::Success { .. }
    ));
    std::thread::sleep(Duration::from_millis(1100));
}

#[test]
fn test_ac3_gpu_probe_single_flight_and_reaping() {
    if std::env::var_os("VOLD_TEST_GPU_SINGLE_CHILD").is_none() {
        let dir = temp_dir("gpu-single-flight");
        fs::create_dir_all(&dir).unwrap();
        let probe = dir.join("nvidia-smi");
        fs::write(
            &probe,
            "#!/bin/sh\nprintf '%s\\n' \"$$\" >> \"$VOLD_TEST_GPU_PIDS\"\nexec /bin/sleep 4\n",
        )
        .unwrap();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o700)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "test_ac3_gpu_probe_single_flight_and_reaping",
                "--nocapture",
            ])
            .env("VOLD_TEST_GPU_SINGLE_CHILD", "1")
            .env("VOLD_TEST_GPU_PIDS", dir.join("pids"))
            .env("PATH", &dir)
            .output()
            .unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert!(
            status.status.success(),
            "assertion failed: GPU child: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        return;
    }
    let marker = PathBuf::from(std::env::var_os("VOLD_TEST_GPU_PIDS").unwrap());
    let mut daemon = make_daemon(
        win_snap(1, "obsidian", "Notes", "eDP-1"),
        RecordingTyper::wtype(),
    );
    let start = Instant::now();
    daemon.handle_request(req(ControlRequestWire::Telemetry {}));
    let responsive = start.elapsed() < Duration::from_millis(250);
    if !responsive {
        assert!(responsive, "telemetry blocked on GPU probe");
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(marker.exists(), "GPU probe did not start");
    for _ in 0..10 {
        daemon.handle_request(req(ControlRequestWire::Telemetry {}));
    }
    let pids = fs::read_to_string(&marker).unwrap();
    let first: i32 = pids.lines().next().unwrap().parse().unwrap();
    assert_eq!(pids.lines().count(), 1, "overlapping GPU probes started");
    let first_reap_deadline = Instant::now() + Duration::from_secs(3);
    let deadline = Instant::now() + Duration::from_secs(7);
    let mut peak = 0;
    let mut reaped_first = false;
    let mut starts = 1;
    while Instant::now() < deadline {
        daemon.handle_request(req(ControlRequestWire::Telemetry {}));
        let contents = fs::read_to_string(&marker).unwrap();
        let pids: Vec<i32> = contents.lines().filter_map(|s| s.parse().ok()).collect();
        starts = pids.len();
        let live = pids
            .iter()
            .filter(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists())
            .count();
        peak = peak.max(live);
        reaped_first |= Instant::now() < first_reap_deadline
            && !std::path::Path::new(&format!("/proc/{first}")).exists();
        if reaped_first && starts >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(peak <= 1, "GPU probes overlapped: peak {peak}");
    assert!(reaped_first, "timed-out GPU probe was not reaped");
    assert!(starts >= 2, "later GPU probe did not start");
    let contents = fs::read_to_string(&marker).unwrap();
    let second: i32 = contents.lines().nth(1).unwrap().parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while std::path::Path::new(&format!("/proc/{second}")).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !std::path::Path::new(&format!("/proc/{second}")).exists(),
        "second GPU probe was not reaped"
    );
}

#[test]
fn test_ac10_disabled_learning_is_text_free_and_has_no_side_effects() {
    let mut daemon = make_daemon(
        win_snap(1, "notes", "Notes", "eDP-1"),
        RecordingTyper::wtype(),
    );
    let request = serde_json::from_str::<ControlRequest>(r#"{"cmd":"learn"}"#);
    assert!(request.is_ok());
    let before = daemon.events.events.len();
    let response = daemon.handle_request(request.unwrap());
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        serde_json::json!({
            "ok": false, "code": "LEARN_DISABLED", "exit_code": 1, "message": "Learning is disabled"
        })
    );
    assert_eq!(daemon.events.events.len(), before);
    assert!(daemon.store.history_list(50).unwrap().is_empty());
    assert!(daemon.store.dict_list().unwrap().is_empty());
}

fn learned_rule_output(label: &str, enabled: bool, input: &str) -> String {
    use vold::cleanup::{Cleanup, Profile, RuleCleaner};
    use vold::supervision::Deadline;
    let dir = temp_dir(label);
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("vold.db");
    let mut store = SqliteStore::open(&path).unwrap();
    store.learn_phrase("blue berry", "BlueBerry").unwrap();
    drop(store);
    let store = SqliteStore::open(&path).unwrap();
    let mut config =
        VoldConfig::from_toml_str(include_str!("../../../config/reference.toml")).unwrap();
    config.learning.enabled = enabled;
    let mut daemon = DesktopDaemon::new(
        config,
        SessionCache::from_snapshot(win_snap(1, "obsidian", "Notes", "eDP-1")),
        MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        RecordingTyper::wtype(),
        MemoryEvents::default(),
        store,
    )
    .unwrap();
    daemon.handle_request(req(ControlRequestWire::Toggle {}));
    let mut cleaner = RuleCleaner::new(Profile::Prompt, daemon.load_rule_entries());
    let result = cleaner
        .clean_dictation(1, input, Deadline(Instant::now() + Duration::from_secs(1)))
        .unwrap()
        .text()
        .to_owned();
    drop(daemon);
    fs::remove_dir_all(dir).unwrap();
    result
}

#[test]
fn test_ac11_learned_phrase_survives_restart_and_disabled_leaves_text_alone() {
    assert_eq!(
        learned_rule_output("ac11-unrelated", true, "green apple"),
        "green apple"
    );
    assert_eq!(
        learned_rule_output("ac11-disabled", false, "blue berry"),
        "blue berry"
    );
    assert_eq!(
        learned_rule_output("ac11-enabled", true, "blue berry"),
        "BlueBerry"
    );
}

#[test]
fn test_ac12_learned_phrase_preserves_casing_and_punctuation() {
    assert_eq!(
        learned_rule_output("ac12-punctuation", true, "(blue berry)!"),
        "(BlueBerry)!"
    );
}

mod learning_recovery_red {
    use super::*;
    use vold::delivery::{
        ClipboardAdapter, ClipboardOffer, ClipboardSnapshot, PrimaryOffer, SourceOwnership,
    };
    struct Clip {
        inner: MockClipboardAdapter,
        offer: PrimaryOffer,
        selection: Vec<u8>,
        read_failure: bool,
        ignore_max: bool,
        delay_read: bool,
        change_during_read: bool,
        regular_reads: usize,
        pastes: usize,
        offers: usize,
        primary_reads: usize,
    }
    impl ClipboardAdapter for Clip {
        fn primary_offer(&mut self) -> Result<PrimaryOffer, DeliveryError> {
            self.offers += 1;
            Ok(self.offer.clone())
        }
        fn read_primary(
            &mut self,
            id: u64,
            generation: u64,
            max: usize,
            _: Duration,
        ) -> Result<Vec<u8>, DeliveryError> {
            self.primary_reads += 1;
            if self.delay_read {
                std::thread::sleep(Duration::from_millis(160));
            }
            if self.change_during_read {
                self.offer.generation += 1;
            }
            if self.read_failure
                || id != self.offer.connection_id
                || generation != self.offer.generation
                || (!self.ignore_max && self.selection.len() > max)
            {
                return Err(DeliveryError::OwnershipLost);
            }
            Ok(self.selection.clone())
        }
        fn protocol(&self) -> DataControlProtocol {
            self.inner.protocol()
        }
        fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError> {
            self.regular_reads += 1;
            self.inner.inspect_offer()
        }
        fn snapshot_restorable(
            &mut self,
            m: &[String],
            n: usize,
        ) -> Result<ClipboardSnapshot, DeliveryError> {
            self.regular_reads += 1;
            self.inner.snapshot_restorable(m, n)
        }
        fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError> {
            self.inner.stage_secret(text)
        }
        fn publish_recovery(&mut self, text: &str) -> Result<(), DeliveryError> {
            self.inner.publish_recovery(text)
        }
        fn ownership(&self, id: u64) -> SourceOwnership {
            self.inner.ownership(id)
        }
        fn restore(&mut self, id: u64, snapshot: &ClipboardSnapshot) -> Result<(), DeliveryError> {
            self.inner.restore(id, snapshot)
        }
        fn clear_if_owned(&mut self, id: u64) -> Result<(), DeliveryError> {
            self.inner.clear_if_owned(id)
        }
        fn emit_paste(&mut self, shortcut: PasteShortcut) -> Result<(), DeliveryError> {
            self.pastes += 1;
            self.inner.emit_paste(shortcut)
        }
    }
    struct Typer;
    impl DirectTyper for Typer {
        fn backend(&self) -> Option<DirectTypeBackend> {
            None
        }
        fn type_chunk(&mut self, _: &str) -> Result<(), DeliveryError> {
            Err(DeliveryError::BackendUnavailable)
        }
    }
    #[derive(Default)]
    struct Events(Vec<Event>);
    impl EventSink for Events {
        fn publish(&mut self, e: &Event) -> Result<(), IpcError> {
            self.0.push(e.clone());
            Ok(())
        }
    }
    type Daemon = DesktopDaemon<Clip, Typer, Events>;
    fn make(store: SqliteStore) -> Daemon {
        let mut config = VoldConfig::default();
        config.learning.enabled = true;
        let window = WindowInfo {
            id: 1,
            app_id: Some("obsidian".into()),
            title: Some("Notes".into()),
            output: Some("test".into()),
            pid: Some(42),
            is_xwayland: false,
        };
        let session = SessionCache::from_snapshot(SessionSnapshot {
            focused_window: Some(window),
            focused_output: "test".into(),
            mapped_layers: vec![],
            focused_layer: None,
            popup_focus_identifiable: false,
        });
        let clipboard = Clip {
            inner: MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            offer: PrimaryOffer {
                connection_id: 1,
                generation: 1,
                mimes: vec!["text/plain".into()],
            },
            selection: b"a blueberry pie".to_vec(),
            read_failure: false,
            ignore_max: false,
            delay_read: false,
            change_during_read: false,
            regular_reads: 0,
            pastes: 0,
            offers: 0,
            primary_reads: 0,
        };
        DesktopDaemon::new(config, session, clipboard, Typer, Events::default(), store).unwrap()
    }
    fn request(wire: ControlRequestWire) -> ControlRequest {
        ControlRequest::try_from(wire).unwrap()
    }
    fn dispatched(d: &mut Daemon) {
        dispatched_text(d, "a blue berry pie");
    }
    fn dispatched_text(d: &mut Daemon, text: &str) {
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        assert!(d.stage_or_deliver(ProcessedUtterance {
            raw_asr: text.into(),
            final_text: text.into(),
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1
        }));
        assert_eq!(
            d.finish_pre_paste(Instant::now()),
            Some(Outcome::PasteDispatched)
        );

        d.clipboard.offer.generation += 1;
    }

    fn ac4_peer_case(title: &str, background: bool) {
        use serde_json::{json, Value};
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        use std::sync::{mpsc, Arc, Mutex};
        use vold::session::{NiriClientConfig, NiriSessionClient, SessionSource};

        let dir = temp_dir("ac4-peer");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("niri.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let current = Arc::new(Mutex::new(String::from("Notes")));
        let current_peer = Arc::clone(&current);
        let (events_tx, events_rx) = mpsc::channel::<Option<Value>>();
        let (sent_tx, sent_rx) = mpsc::channel();
        let peer = std::thread::spawn(move || {
            let mut event_stream = None;
            let mut replies = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(Instant::now() < deadline, "peer timed out");
                match events_rx.try_recv() {
                    Ok(Some(event)) => {
                        let stream: &mut std::os::unix::net::UnixStream =
                            event_stream.as_mut().expect("event stream");
                        writeln!(stream, "{event}").unwrap();
                        stream.flush().unwrap();
                        sent_tx.send(()).unwrap();
                    }
                    Ok(None) | Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_millis(500)))
                            .unwrap();
                        let mut line = String::new();
                        BufReader::new(stream.try_clone().unwrap())
                            .read_line(&mut line)
                            .unwrap();
                        let window = json!({"id":1,"app_id":"obsidian","title":*current_peer.lock().unwrap(),"workspace_id":1,"pid":42,"is_focused":true,"is_xwayland":false});
                        let reply = match line.trim() {
                            "\"Workspaces\"" => {
                                json!({"Ok":{"Workspaces":[{"id":1,"output":"test","is_focused":true}]}})
                            }
                            "\"Windows\"" => json!({"Ok":{"Windows":[window]}}),
                            "\"FocusedWindow\"" => json!({"Ok":{"FocusedWindow":window}}),
                            "\"FocusedOutput\"" => json!({"Ok":{"FocusedOutput":{"name":"test"}}}),
                            "\"Layers\"" => json!({"Ok":{"Layers":[]}}),
                            "\"EventStream\"" => {
                                writeln!(stream, "{}", json!({"Ok":"Handled"})).unwrap();
                                event_stream = Some(stream);
                                continue;
                            }
                            other => panic!("unexpected request {other}"),
                        };
                        writeln!(stream, "{reply}").unwrap();
                        stream.flush().unwrap();
                        replies.push(stream);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1))
                    }
                    Err(e) => panic!("accept: {e}"),
                }
            }
        });
        let mut client = NiriSessionClient::connect(NiriClientConfig::new(path)).unwrap();
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.on_session_update(SessionUpdate::Snapshot(client.snapshot().unwrap()));
        dispatched(&mut d);
        let target_id = if background { 2 } else { 1 };
        let event = json!({"WindowOpenedOrChanged":{"window":{"id":target_id,"app_id":"obsidian","title":title,"workspace_id":1,"pid":42,"is_focused":false,"is_xwayland":false}}});
        events_tx.send(Some(event)).unwrap();
        sent_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let drain = |client: &mut NiriSessionClient, d: &mut Daemon| {
            let end = Instant::now() + Duration::from_millis(50);
            let mut seen = 0;
            while Instant::now() < end {
                if let Some(update) = client.next_update().unwrap() {
                    if matches!(&update, SessionUpdate::WindowOpenedOrChanged(w) if w.id == target_id)
                    {
                        seen += 1;
                    }
                    d.on_session_update(update);
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            seen
        };
        assert_eq!(drain(&mut client, &mut d), 1);
        if !background {
            *current.lock().unwrap() = title.into();
            events_tx.send(Some(json!({"WindowOpenedOrChanged":{"window":{"id":1,"app_id":"obsidian","title":title,"workspace_id":1,"pid":42,"is_focused":true,"is_xwayland":false}}}))).unwrap();
            sent_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(drain(&mut client, &mut d), 1);
            assert_eq!(
                client
                    .snapshot()
                    .unwrap()
                    .focused_window
                    .unwrap()
                    .title
                    .as_deref(),
                Some(title)
            );
        }
        let mut checks = 0;
        let result = d.learn_with_focus(|window, deadline| {
            checks += 1;
            client.learning_focus_current(window, deadline)
        });
        let reads = d.clipboard.primary_reads;
        let stores = d.store.learned_phrases().unwrap().len();
        let repeated =
            d.learn_with_focus(|window, deadline| client.learning_focus_current(window, deadline));
        let repeated_counts = (
            d.clipboard.primary_reads,
            d.store.learned_phrases().unwrap().len(),
        );
        events_tx.send(None).unwrap();
        peer.join().unwrap();
        assert_eq!(repeated_counts, (reads, stores));
        if background {
            assert!(matches!(
                result.as_wire(),
                ControlResponseWire::Success { .. }
            ));
            assert_eq!((checks, reads, stores), (2, 1, 1));
        } else {
            assert_eq!((checks, reads, stores), (0, 0, 0), "focus loss: {title}");
            assert!(matches!(
                result.as_wire(),
                ControlResponseWire::Error { .. }
            ));
        }
        assert!(matches!(
            repeated.as_wire(),
            ControlResponseWire::Error { .. }
        ));
    }

    #[test]
    fn test_ac4_unchanged_focus_loss_cannot_be_reversed() {
        ac4_peer_case("Notes", false);
    }

    #[test]
    fn test_ac4_suffix_focus_loss_cannot_be_reversed() {
        ac4_peer_case("Notes *", false);
    }

    #[test]
    fn test_ac4_prefix_focus_loss_cannot_be_reversed() {
        ac4_peer_case("*Notes", false);
    }

    #[test]
    fn test_ac4_unrelated_unfocused_window_control() {
        ac4_peer_case("Other", true);
    }

    #[test]
    fn test_ac1_overlay_removal_retains_learning() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        let overlay = LayerSurfaceInfo {
            namespace: "vold-overlay".into(),
            output: "test".into(),
            interactivity: LayerInteractivity::None,
        };
        d.on_session_update(SessionUpdate::LayersChanged(vec![overlay]));
        dispatched(&mut d);
        d.on_session_update(SessionUpdate::LayersChanged(vec![]));
        assert!(matches!(
            d.learn_with_focus(|_, _| true).as_wire(),
            ControlResponseWire::Success { .. }
        ));
    }
    #[test]
    fn test_ac2_dirty_title_retains_learning() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        dispatched(&mut d);
        let mut window = d.session.snapshot().focused_window.unwrap();
        window.title = Some("Notes *".into());
        d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window));
        assert!(matches!(
            d.learn_with_focus(|_, _| true).as_wire(),
            ControlResponseWire::Success { .. }
        ));
    }
    #[test]
    fn test_ac3_offline_learn_reports_fixed_failure() {
        let dir = temp_dir("ac3-notify");
        fs::create_dir_all(&dir).unwrap();
        let notifier = dir.join("notify-send");
        fs::write(
            &notifier,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$NOTIFY_CAPTURE\"\n",
        )
        .unwrap();
        fs::set_permissions(&notifier, fs::Permissions::from_mode(0o700)).unwrap();
        let capture = dir.join("capture");
        let out = Command::new(env!("CARGO_BIN_EXE_voldctl"))
            .args(["--runtime-dir"])
            .arg(&dir)
            .arg("learn")
            .env("HOME", &dir)
            .env("PATH", &dir)
            .env("NOTIFY_CAPTURE", &capture)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("NIRI_SOCKET")
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("DAEMON_OFFLINE"));
        let args = fs::read_to_string(&capture).unwrap_or_default();
        assert!(args
            .lines()
            .any(|line| line == "Teach couldn’t reach V.O.L.D."));
    }

    #[test]
    fn control_unchanged_candidate_stores_once_and_undoes() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        dispatched(&mut d);
        let before = d.clipboard.regular_reads;
        let mut checks = 0;
        assert!(matches!(
            d.learn_with_focus(|_, _| {
                checks += 1;
                true
            })
            .as_wire(),
            ControlResponseWire::Success { .. }
        ));
        assert_eq!(checks, 2);
        assert_eq!(d.clipboard.offers, 2);
        assert_eq!(d.clipboard.primary_reads, 1);
        assert_eq!(d.clipboard.regular_reads, before);
        assert_eq!(
            d.store.learned_phrases().unwrap(),
            vec![("blue berry".into(), "blueberry".into())]
        );
        assert!(matches!(
            d.learn_with_focus(|_, _| true).as_wire(),
            ControlResponseWire::Error { .. }
        ));
        assert!(d.store.undo_learned_phrase().unwrap());
        assert!(d.store.learned_phrases().unwrap().is_empty());
    }

    #[test]
    fn full_passage_selection_teaches_effective_pair_once() {
        use vold::cleanup::{Cleanup, Profile, RuleCleaner};
        use vold::supervision::Deadline;

        let mut d = make(SqliteStore::open_in_memory().unwrap());
        dispatched_text(&mut d, "Fresh blue berry pie tastes good in the morning.");
        d.clipboard.selection = b"Fresh blueberry pie tastes good in the morning.".to_vec();

        let response = d.learn_with_focus(|_, _| true);
        assert!(matches!(
            response.as_wire(),
            ControlResponseWire::Success { .. }
        ));
        assert_eq!(d.last_teach(), Some("saved"));
        assert!(d.can_undo());
        assert_eq!(
            d.store.learned_phrases().unwrap(),
            vec![("blue berry".into(), "blueberry".into())]
        );

        d.handle_request(request(ControlRequestWire::Toggle {}));
        let mut cleaner = RuleCleaner::new(Profile::Default, d.load_rule_entries());
        let cleaned = cleaner
            .clean_dictation(
                99,
                "I packed blue berry pie.",
                Deadline(Instant::now() + Duration::from_secs(1)),
            )
            .unwrap()
            .text()
            .to_owned();
        assert_eq!(cleaned.trim_end(), "I packed blueberry pie.");

        let undone = d.handle_request(request(ControlRequestWire::LearnUndo {}));
        assert!(matches!(
            undone.as_wire(),
            ControlResponseWire::Success { .. }
        ));
        assert_eq!(d.last_teach(), Some("undone"));
        assert!(!d.can_undo());
    }

    #[test]
    fn teach_reasons_are_fixed_and_sqlite_contention_is_bounded() {
        let dir = temp_dir("teach-busy");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("vold.db");
        let mut d = make(SqliteStore::open(&path).unwrap());
        assert!(!d.can_undo());
        assert_eq!(d.last_teach(), None);
        dispatched(&mut d);

        let locker = rusqlite::Connection::open(&path).unwrap();
        locker.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let started = Instant::now();
        let response = d.learn_with_focus(|_, _| true);
        let elapsed = started.elapsed();
        locker.execute_batch("ROLLBACK;").unwrap();

        assert!(matches!(
            response.as_wire(),
            ControlResponseWire::Error { ref code, .. } if code == "LEARN_STORAGE"
        ));
        assert_eq!(d.last_teach(), Some("storage"));
        assert!(!d.can_undo());
        assert!(elapsed < Duration::from_millis(150), "elapsed {elapsed:?}");

        d.tick_pending_restore(Instant::now() + Duration::from_secs(1))
            .unwrap();
        dispatched(&mut d);
        d.clipboard.read_failure = true;
        let response = d.learn_with_focus(|_, _| true);
        assert!(matches!(
            response.as_wire(),
            ControlResponseWire::Error { ref code, .. } if code == "LEARN_SELECTION"
        ));
        assert_eq!(d.last_teach(), Some("selection"));
        drop(d);
        fs::remove_dir_all(dir).unwrap();
    }

    fn private_peer_notification(success: bool) {
        use std::io::{BufRead, BufReader, Write};
        let dir = temp_dir(if success {
            "ac3-success"
        } else {
            "ac3-failure"
        });
        fs::create_dir_all(&dir).unwrap();
        let listener = vold::ipc::bind_private_socket(&dir.join("ctl.sock")).unwrap();
        let response = if success {
            ControlResponseWire::Success {
                ok: true,
                state: State::Idle,
                utterance_id: None,
                data: None,
            }
        } else {
            ControlResponseWire::Error {
                ok: false,
                code: "LEARN_DISABLED".into(),
                exit_code: 1,
                message: "Learning is disabled".into(),
            }
        };
        let response =
            serde_json::to_string(&vold_contract::ControlResponse::try_from(response).unwrap())
                .unwrap();
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line).unwrap()["cmd"],
                "learn"
            );
            writeln!(stream, "{response}").unwrap();
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_err());
        });
        let notifier = dir.join("notify-send");
        fs::write(
            &notifier,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$NOTIFY_CAPTURE\"\n",
        )
        .unwrap();
        fs::set_permissions(&notifier, fs::Permissions::from_mode(0o700)).unwrap();
        let capture = dir.join("capture");
        let out = Command::new(env!("CARGO_BIN_EXE_voldctl"))
            .arg("--runtime-dir")
            .arg(&dir)
            .arg("learn")
            .env("HOME", &dir)
            .env("XDG_RUNTIME_DIR", &dir)
            .env("PATH", &dir)
            .env("NOTIFY_CAPTURE", &capture)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("NIRI_SOCKET")
            .output()
            .unwrap();
        peer.join().unwrap();
        assert_eq!(out.status.code(), Some(if success { 0 } else { 1 }));
        let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(parsed["ok"], success);
        if !success {
            assert!(String::from_utf8_lossy(&out.stderr).contains("LEARN_DISABLED"));
        }
        let args = fs::read_to_string(&capture).unwrap_or_default();
        let expected = if success {
            "Correction saved"
        } else {
            "Learning is disabled"
        };
        assert!(args.lines().any(|line| line == expected));
    }
    #[test]
    fn test_ac3_success_notification_from_private_peer() {
        private_peer_notification(true);
    }
    #[test]
    fn test_ac3_failure_notification_from_private_peer() {
        private_peer_notification(false);
    }
}

#[test]
fn passive_health_identifies_instance_and_does_not_reset_or_expose_context() {
    let mut d = make_daemon(
        win_snap(1, "app-private", "hidden title", "eDP-1"),
        RecordingTyper::wtype(),
    );
    let mut instance = String::new();
    for _ in 0..3 {
        let r = d.handle_request(req(ControlRequestWire::Status {}));
        let ControlResponseWire::Success {
            data: Some(data), ..
        } = r.as_wire()
        else {
            panic!("passive health missing")
        };
        let h = &data["health"];
        assert_eq!(h["session"], true);
        assert_eq!(h["reset_count"], 0);
        let id = h["instance_id"].as_str().unwrap();
        assert!(!id.is_empty());
        if instance.is_empty() {
            instance = id.to_owned();
        }
        assert_eq!(id, instance);
        assert!(!data.to_string().contains("app-private"));
        assert!(!data.to_string().contains("hidden title"));
    }
    assert_eq!(d.breaker_resets(), 0);
}

#[test]
fn repeat_command_stops_once_and_empty_completion_does_not_paste() {
    let mut d = make_daemon(
        win_snap(1, "editor", "Fixture", "eDP-1"),
        RecordingTyper::wtype(),
    );
    for _ in 0..2 {
        d.handle_request(req(ControlRequestWire::Command {
            mode: CommandMode::Draft,
        }));
    }
    assert_eq!(d.state(), State::Transcribing);
    assert!(!d.stage_or_deliver(sample_processed("   ")));
    assert_eq!(d.state(), State::Idle);
    assert!(d.clipboard.pasted.is_empty());
    assert!(d.clipboard.recovery_published.is_empty());
}

#[test]
fn blank_dictation_is_never_delivered() {
    let mut d = make_daemon(
        win_snap(1, "editor", "Fixture", "eDP-1"),
        RecordingTyper::wtype(),
    );
    d.trigger_ptt_press();
    d.trigger_ptt_release();
    assert!(!d.stage_or_deliver(sample_processed("  ")));
    assert_eq!(d.state(), State::Idle);
    assert!(d.clipboard.active_source_id().is_none());
    assert_eq!(last_outcome(&d.events), Some(Outcome::NoSpeech));
}

#[test]
fn failed_typing_closes_owner_and_next_trigger_works() {
    struct Failing(usize);
    impl DirectTyper for Failing {
        fn backend(&self) -> Option<DirectTypeBackend> {
            Some(DirectTypeBackend::Wtype)
        }
        fn type_chunk(&mut self, _: &str) -> Result<(), DeliveryError> {
            if self.0 == 0 {
                return Err(DeliveryError::TargetMismatch);
            }
            self.0 -= 1;
            Ok(())
        }
    }
    for n in [0, 1] {
        let mut cfg =
            VoldConfig::from_toml_str(include_str!("../../../config/reference.toml")).unwrap();
        cfg.injection.strategy = "direct_type".into();
        let mut d = DesktopDaemon::new(
            cfg,
            SessionCache::from_snapshot(win_snap(1, "editor", "Fixture", "eDP-1")),
            MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            Failing(n),
            MemoryEvents::default(),
            SqliteStore::open_in_memory().unwrap(),
        )
        .unwrap();
        d.trigger_ptt_press();
        d.trigger_ptt_release();
        assert!(!d.stage_or_deliver(sample_processed("synthetic input")));
        assert_eq!(d.state(), State::Idle);
        assert_eq!(
            last_outcome(&d.events),
            Some(if n == 0 {
                Outcome::TargetLostDiscarded
            } else {
                Outcome::PartialTypingAborted
            })
        );
        d.trigger_ptt_press();
        assert_eq!(d.state(), State::ListeningPtt);
    }
}

#[test]
fn failed_clipboard_publication_never_claims_success() {
    let mut d = DesktopDaemon::new(
        VoldConfig::from_toml_str(include_str!("../../../config/reference.toml")).unwrap(),
        SessionCache::from_snapshot(win_snap(1, "editor", "Fixture", "eDP-1")),
        FailingEmitClipboard {
            inner: MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            last_target: None,
        },
        RecordingTyper::wtype(),
        MemoryEvents::default(),
        SqliteStore::open_in_memory().unwrap(),
    )
    .unwrap();
    d.trigger_ptt_press();
    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(
        win_snap(2, "other", "Other", "eDP-1")
            .focused_window
            .unwrap(),
    ));
    d.on_session_update(SessionUpdate::WindowFocusChanged(Some(2)));
    d.trigger_ptt_release();
    assert!(!d.stage_or_deliver(sample_processed("synthetic")));
    assert_eq!(last_outcome(&d.events), Some(Outcome::TargetLostDiscarded));
    assert_eq!(d.state(), State::Idle);
}

#[test]
fn bounded_stalled_keyboard_backend() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    use vold::delivery::{DirectTyper, SystemDirectTyper};
    if std::env::var_os("VOLD_STALLED_FIXTURE").is_some() {
        let mut typer = SystemDirectTyper::from_available(true, false);
        let started = Instant::now();
        assert!(typer.type_chunk("test").is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
        return;
    }
    let dir = temp_dir("keyboard");
    std::fs::create_dir_all(&dir).unwrap();
    let helper = dir.join("wtype");
    std::fs::write(&helper, "#!/bin/sh\nexec /bin/sleep 4\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "bounded_stalled_keyboard_backend"])
        .env("PATH", &dir)
        .env("VOLD_STALLED_FIXTURE", "1")
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(result.success());
}
