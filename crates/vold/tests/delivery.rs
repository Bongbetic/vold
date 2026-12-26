use std::time::{Duration, Instant};
use vold::delivery::{
    chunk_text, classify_offer, execute_pre_paste_action, execute_pre_paste_action_for_target,
    has_text_mime, is_secret_offer, select_data_control_protocol, ClipboardAdapter, ClipboardClass,
    ClipboardOffer, ClipboardPayload, ClipboardSnapshot, DeliveryError, DirectTypeBackend,
    DirectTypeController, DirectTyper, MockClipboardAdapter, PasteShortcut, PasteTarget,
    PendingRestoreManager, SourceOwnership, SystemDirectTyper, DEFAULT_RESTORE_DELAY,
    DEFAULT_TYPE_CHUNK_DELAY, MAX_DIRECT_TYPE_CHUNK_CHARS, SECRET_CLIPBOARD_MIME,
    SECRET_CLIPBOARD_VALUE,
};
use vold::policy::{ChunkGateDecision, PolicyConfig};
use vold_contract::{
    resolve_pre_paste_gate, ClipboardAction, DataControlProtocol, Outcome, PrePasteDecision,
    PrePasteInput,
};

#[derive(Default)]
struct RecordingTyper {
    chunks: Vec<String>,
}

impl DirectTyper for RecordingTyper {
    fn backend(&self) -> Option<DirectTypeBackend> {
        Some(DirectTypeBackend::Wtype)
    }

    fn type_chunk(&mut self, chunk: &str) -> Result<(), DeliveryError> {
        self.chunks.push(chunk.to_string());
        Ok(())
    }
}

#[test]
fn protocol_selection_prefers_ext_over_wlr_and_fails_closed() {
    assert_eq!(
        select_data_control_protocol(&[
            "zwlr_data_control_manager_v1",
            "ext_data_control_manager_v1"
        ]),
        Ok(DataControlProtocol::ExtDataControlV1)
    );
    assert_eq!(
        select_data_control_protocol(&["zwlr_data_control_manager_v1"]),
        Ok(DataControlProtocol::ZwlrDataControlV1)
    );
    assert_eq!(
        select_data_control_protocol(&["wl_data_device_manager"]),
        Err(DeliveryError::ProtocolUnavailable)
    );
}

#[test]
fn mime_classification_secret_detection_and_snapshot_limit() {
    let cfg = PolicyConfig::reference_default();

    let browser_offer = ClipboardOffer {
        mimes: vec![
            "text/plain;charset=utf-8".into(),
            "text/html".into(),
            "chromium/x-web-custom-data".into(),
            "text/_moz_htmlinfo".into(),
        ],
    };
    assert_eq!(
        classify_offer(&browser_offer, &cfg.restorable_mimes, &cfg.ignorable_mimes),
        ClipboardClass::Restorable
    );
    assert!(has_text_mime(&browser_offer));
    assert!(!is_secret_offer(
        &browser_offer,
        &cfg.secret_clipboard_mimes
    ));

    let image_offer = ClipboardOffer {
        mimes: vec!["image/png".into(), "text/plain".into()],
    };
    assert_eq!(
        classify_offer(&image_offer, &cfg.restorable_mimes, &cfg.ignorable_mimes),
        ClipboardClass::Protected
    );

    let secret_offer = ClipboardOffer {
        mimes: vec!["text/plain".into(), SECRET_CLIPBOARD_MIME.into()],
    };
    assert!(is_secret_offer(&secret_offer, &cfg.secret_clipboard_mimes));

    let mut mock = MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1);
    mock.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: vec![b'a'; cfg.max_clipboard_snapshot_bytes + 1],
    }]);
    assert_eq!(
        mock.snapshot_restorable(&cfg.restorable_mimes, cfg.max_clipboard_snapshot_bytes),
        Err(DeliveryError::OfferTooLarge)
    );
}

#[test]
fn stage_secret_and_recovery_mime_hygiene_and_identical_recopy_race() {
    let mut mock = MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1);
    let sid = mock.stage_secret("hello").unwrap();
    assert!(mock
        .last_staged_mimes
        .contains(&SECRET_CLIPBOARD_MIME.to_string()));
    assert_eq!(
        mock.current_payload(SECRET_CLIPBOARD_MIME),
        Some(SECRET_CLIPBOARD_VALUE)
    );
    assert_eq!(mock.ownership(sid), SourceOwnership::Owned);

    // AT-26a/b: external client copies IDENTICAL bytes ("hello") -> source MUST be Cancelled!
    mock.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"hello".to_vec(),
    }]);
    assert_eq!(mock.ownership(sid), SourceOwnership::Cancelled);
    let empty = ClipboardSnapshot::default();
    assert_eq!(mock.restore(sid, &empty), Err(DeliveryError::OwnershipLost));
    assert_eq!(mock.clear_if_owned(sid), Err(DeliveryError::OwnershipLost));
    assert_eq!(
        mock.current_payload("text/plain;charset=utf-8"),
        Some(&b"hello"[..])
    );

    // Recovery copy does NOT advertise x-kde-passwordManagerHint.
    mock.publish_recovery("recovered text").unwrap();
    let recovery_mimes = mock.recovery_published.last().unwrap();
    assert!(!recovery_mimes.contains(&SECRET_CLIPBOARD_MIME.to_string()));
}

#[test]
fn pre_paste_actions_and_pending_restore_lifecycle() {
    let mut mock = MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1);
    let orig = ClipboardSnapshot {
        payloads: vec![ClipboardPayload {
            mime: "text/plain;charset=utf-8".into(),
            bytes: b"original".to_vec(),
        }],
        total_bytes: 8,
    };
    let mut pending = PendingRestoreManager::new();
    let t0 = Instant::now();

    // Row 5: emit paste and schedule 300ms async restore.
    let sid = mock.stage_secret("dictated").unwrap();
    let d = resolve_pre_paste_gate(PrePasteInput {
        ownership_lost: false,
        cancel_requested: false,
        target_lost: false,
        sensitive: false,
        focus_invalidated: false,
    });
    execute_pre_paste_action(
        &mut mock,
        d,
        sid,
        &orig,
        "dictated",
        PasteShortcut::CtrlV,
        &mut pending,
        t0,
        DEFAULT_RESTORE_DELAY,
    )
    .unwrap();
    assert_eq!(mock.pasted, vec![PasteShortcut::CtrlV]);
    assert!(pending.is_pending());
    assert!(!pending
        .poll_due(t0 + Duration::from_millis(100), &mut mock)
        .unwrap());
    assert!(pending
        .poll_due(t0 + Duration::from_millis(300), &mut mock)
        .unwrap());
    assert_eq!(
        mock.current_payload("text/plain;charset=utf-8"),
        Some(&b"original"[..])
    );

    // Non-blocking cancel inside restore window.
    let sid2 = mock.stage_secret("second").unwrap();
    pending.schedule(sid2, orig.clone(), t0, DEFAULT_RESTORE_DELAY);
    assert!(pending.cancel_nonblocking());
    assert!(!pending.is_pending());

    // Flush for command --from-clipboard preserves newer external copy on ownership loss.
    let sid3 = mock.stage_secret("third").unwrap();
    pending.schedule(sid3, orig.clone(), t0, DEFAULT_RESTORE_DELAY);
    mock.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"user copy".to_vec(),
    }]);
    assert!(!pending.flush_now(&mut mock).unwrap());
    assert_eq!(
        mock.current_payload("text/plain;charset=utf-8"),
        Some(&b"user copy"[..])
    );

    // Post-stage privacy abort restores previous when owned, clears when empty.
    let sid4 = mock.stage_secret("secret-dictation").unwrap();
    let d_priv = PrePasteDecision {
        action: ClipboardAction::ClearOrRestorePrevious,
        outcome: Outcome::PrivacyAbortedPostStage,
        emit_paste_keystroke: false,
    };
    execute_pre_paste_action(
        &mut mock,
        d_priv,
        sid4,
        &ClipboardSnapshot::default(),
        "secret-dictation",
        PasteShortcut::CtrlV,
        &mut pending,
        t0,
        DEFAULT_RESTORE_DELAY,
    )
    .unwrap();
    assert!(mock.current_mimes().is_empty());
    assert_eq!(mock.clear_count, 1);

    // Row 4 recovery skipped if ownership lost.
    let sid5 = mock.stage_secret("race").unwrap();
    mock.simulate_external_copy(vec![ClipboardPayload {
        mime: "text/plain;charset=utf-8".into(),
        bytes: b"external".to_vec(),
    }]);
    let d_rec = PrePasteDecision {
        action: ClipboardAction::RepublishRecovery,
        outcome: Outcome::FocusChangedCopied,
        emit_paste_keystroke: false,
    };
    execute_pre_paste_action(
        &mut mock,
        d_rec,
        sid5,
        &orig,
        "race",
        PasteShortcut::CtrlV,
        &mut pending,
        t0,
        DEFAULT_RESTORE_DELAY,
    )
    .unwrap();
    assert_eq!(
        mock.current_payload("text/plain;charset=utf-8"),
        Some(&b"external"[..])
    );
}

#[test]
fn direct_typing_priority_chunking_flattening_and_abort() {
    assert_eq!(
        SystemDirectTyper::from_available(true, true).backend(),
        Some(DirectTypeBackend::Wtype)
    );
    assert_eq!(
        SystemDirectTyper::from_available(false, true).backend(),
        Some(DirectTypeBackend::Ydotool)
    );
    assert_eq!(
        SystemDirectTyper::from_available(false, false).backend(),
        None
    );

    // Multibyte UTF-8 + terminal newline flattening.
    let chunks = chunk_text("café\r\nline2\nline3", MAX_DIRECT_TYPE_CHUNK_CHARS, true);
    assert!(chunks.iter().all(|c| c.chars().count() <= 4));
    assert!(chunks
        .iter()
        .all(|c| !c.contains('\n') && !c.contains('\r')));

    // Throughput check: 40 chars in 10 chunks with 9 * 10ms delays = 90ms (~444 chars/s >= 200).
    let mut typer = RecordingTyper::default();
    let mut delays = Vec::new();
    let report = DirectTypeController::type_text(
        &mut typer,
        &"a".repeat(40),
        false,
        DEFAULT_TYPE_CHUNK_DELAY,
        |_| ChunkGateDecision::Continue,
        |d| delays.push(d),
    )
    .unwrap();
    assert_eq!(report.chunks_typed, 10);
    assert_eq!(report.chars_typed, 40);
    assert!(report.aborted.is_none());
    let total_delay: Duration = delays.iter().sum();
    let chars_per_sec = report.chars_typed as f64 / total_delay.as_secs_f64();
    assert!(chars_per_sec >= 200.0);

    // Abort mid-stream before chunk 3.
    let mut typer2 = RecordingTyper::default();
    let abort_report = DirectTypeController::type_text(
        &mut typer2,
        "abcdefghijkl",
        false,
        DEFAULT_TYPE_CHUNK_DELAY,
        |typed| {
            if typed >= 2 {
                ChunkGateDecision::Abort {
                    outcome: Outcome::PartialTypingCancelled,
                    exit_code: 6,
                }
            } else {
                ChunkGateDecision::Continue
            }
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(abort_report.chunks_typed, 2);
    assert_eq!(typer2.chunks, vec!["abcd", "efgh"]);
    assert_eq!(abort_report.aborted.unwrap().exit_code, 6);
}

struct FailingPasteAdapter {
    inner: MockClipboardAdapter,
    fail_err: DeliveryError,
}

impl ClipboardAdapter for FailingPasteAdapter {
    fn protocol(&self) -> DataControlProtocol {
        self.inner.protocol()
    }
    fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError> {
        self.inner.inspect_offer()
    }
    fn snapshot_restorable(
        &mut self,
        restorable_mimes: &[String],
        max_bytes: usize,
    ) -> Result<ClipboardSnapshot, DeliveryError> {
        self.inner.snapshot_restorable(restorable_mimes, max_bytes)
    }
    fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError> {
        self.inner.stage_secret(text)
    }
    fn publish_recovery(&mut self, text: &str) -> Result<(), DeliveryError> {
        self.inner.publish_recovery(text)
    }
    fn ownership(&self, source_id: u64) -> SourceOwnership {
        self.inner.ownership(source_id)
    }
    fn restore(
        &mut self,
        source_id: u64,
        snapshot: &ClipboardSnapshot,
    ) -> Result<(), DeliveryError> {
        self.inner.restore(source_id, snapshot)
    }
    fn clear_if_owned(&mut self, source_id: u64) -> Result<(), DeliveryError> {
        self.inner.clear_if_owned(source_id)
    }
    fn emit_paste(&mut self, _shortcut: PasteShortcut) -> Result<(), DeliveryError> {
        Err(self.fail_err.clone())
    }
}

struct FailAfterNTargetTyper {
    fail_after: usize,
    chunks: Vec<String>,
}

impl DirectTyper for FailAfterNTargetTyper {
    fn backend(&self) -> Option<DirectTypeBackend> {
        Some(DirectTypeBackend::Xdotool)
    }
    fn type_chunk(&mut self, chunk: &str) -> Result<(), DeliveryError> {
        if self.chunks.len() >= self.fail_after {
            return Err(DeliveryError::TargetMismatch);
        }
        self.chunks.push(chunk.to_string());
        Ok(())
    }
}

#[test]
fn xwayland_routing_keeps_wayland_backend_pure_and_restores_on_paste_error() {
    // SystemDirectTyper::backend() remains Wayland-only even when xdotool is available.
    let xdotool_only = SystemDirectTyper::from_available_with_xdotool(false, false, true);
    assert_eq!(xdotool_only.backend(), None);
    assert!(xdotool_only.has_xdotool());

    // Xdotool args prevent leading-hyphen flag parsing and enforce clearmodifiers/delay.
    assert_eq!(
        vold::delivery::typing::xdotool_paste_args(PasteShortcut::CtrlV),
        &["key", "--clearmodifiers", "--delay", "35", "ctrl+v"]
    );
    assert_eq!(
        vold::delivery::typing::xdotool_paste_args(PasteShortcut::CtrlShiftV),
        &["key", "--clearmodifiers", "--delay", "35", "ctrl+shift+v"]
    );
    assert_eq!(
        vold::delivery::typing::xdotool_type_args("-n"),
        ["type", "--delay", "0", "--", "-n"]
    );

    // Paste error immediately restores previous clipboard instead of scheduling pending restore.
    let orig = ClipboardSnapshot {
        payloads: vec![ClipboardPayload {
            mime: "text/plain;charset=utf-8".into(),
            bytes: b"ORIGINAL".to_vec(),
        }],
        total_bytes: 8,
    };
    let mut adapter = FailingPasteAdapter {
        inner: MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
        fail_err: DeliveryError::TargetMismatch,
    };
    let sid = adapter.stage_secret("dictated").unwrap();
    let mut pending = PendingRestoreManager::new();
    let decision = resolve_pre_paste_gate(PrePasteInput {
        ownership_lost: false,
        cancel_requested: false,
        target_lost: false,
        sensitive: false,
        focus_invalidated: false,
    });
    let target = PasteTarget {
        app_id: Some("Wine".into()),
        is_xwayland: true,
    };
    let err = execute_pre_paste_action_for_target(
        &mut adapter,
        decision,
        sid,
        &orig,
        "dictated",
        PasteShortcut::CtrlV,
        &target,
        &mut pending,
        Instant::now(),
        DEFAULT_RESTORE_DELAY,
    )
    .unwrap_err();
    assert_eq!(err, DeliveryError::TargetMismatch);
    assert!(!pending.is_pending());
    assert_eq!(
        adapter.inner.current_payload("text/plain;charset=utf-8"),
        Some(&b"ORIGINAL"[..])
    );

    // When original clipboard was empty, paste error clears owned source.
    let sid2 = adapter.stage_secret("secret").unwrap();
    let err2 = execute_pre_paste_action_for_target(
        &mut adapter,
        decision,
        sid2,
        &ClipboardSnapshot::default(),
        "secret",
        PasteShortcut::CtrlV,
        &target,
        &mut pending,
        Instant::now(),
        DEFAULT_RESTORE_DELAY,
    )
    .unwrap_err();
    assert_eq!(err2, DeliveryError::TargetMismatch);
    assert!(adapter.inner.current_mimes().is_empty());

    // type_text_for_target preserves chunks_typed on mid-stream error.
    let mut typer = FailAfterNTargetTyper {
        fail_after: 2,
        chunks: Vec::new(),
    };
    let fail = DirectTypeController::type_text_for_target(
        &mut typer,
        "abcdefghijkl",
        &target,
        false,
        Duration::ZERO,
        |_| ChunkGateDecision::Continue,
        |_| {},
    )
    .unwrap_err();
    assert_eq!(fail.error, DeliveryError::TargetMismatch);
    assert_eq!(fail.chunks_typed, 2);
    assert_eq!(fail.chars_typed, 8);
}

#[test]
fn system_direct_typer_routes_xwayland_and_verifies_window_class_with_timeout() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    struct EnvGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
    struct DirGuard(std::path::PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_stub(dir: &Path, name: &str, body: &str) {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
        let mut perms = fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
    }

    let dir = std::env::temp_dir().join(format!("vold-deliv-stubs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create stub dir");
    let _dir_guard = DirGuard(dir.clone());
    let log_file = dir.join("calls.log");

    let _path_guard = EnvGuard {
        key: "PATH",
        prev: std::env::var_os("PATH"),
    };
    let _display_guard = EnvGuard {
        key: "DISPLAY",
        prev: std::env::var_os("DISPLAY"),
    };

    let new_path = match std::env::var_os("PATH") {
        Some(orig) => format!("{}:{}", dir.display(), orig.to_string_lossy()),
        None => dir.display().to_string(),
    };
    std::env::set_var("PATH", &new_path);

    let xw_target = PasteTarget {
        app_id: Some("wine".into()),
        is_xwayland: true,
    };
    let native_target = PasteTarget {
        app_id: Some("foot".into()),
        is_xwayland: false,
    };
    let xdotool_only = SystemDirectTyper::from_available_with_xdotool(false, false, true);

    // supports_target requires non-empty DISPLAY for xdotool-only routing.
    std::env::remove_var("DISPLAY");
    assert!(!xdotool_only.supports_target(&xw_target));
    // A Wayland helper may exit 0 without inserting anything into an X client.
    let mut both_missing_display = SystemDirectTyper::from_available_with_xdotool(true, true, true);
    assert!(!both_missing_display.supports_target(&xw_target));
    assert!(both_missing_display.supports_target(&native_target));
    assert!(!xdotool_only.supports_target(&native_target));

    std::env::set_var("DISPLAY", "");
    assert!(!xdotool_only.supports_target(&xw_target));
    assert!(!xdotool_only.supports_target(&native_target));

    std::env::set_var("DISPLAY", ":0");
    assert!(xdotool_only.supports_target(&xw_target));
    assert!(!xdotool_only.supports_target(&native_target));

    // Stub wtype, ydotool, xdotool to log invocations.
    write_stub(
        &dir,
        "wtype",
        &format!("printf 'wtype:%s\\n' \"$*\" >> '{}'", log_file.display()),
    );
    write_stub(
        &dir,
        "ydotool",
        &format!("printf 'ydotool:%s\\n' \"$*\" >> '{}'", log_file.display()),
    );
    write_stub(
        &dir,
        "xdotool",
        &format!(
            "printf 'xdotool:%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"getwindowfocus\" ]; then printf 'Wine\\n'; fi",
            log_file.display()
        ),
    );

    let mut no_xdotool = SystemDirectTyper::from_available_with_xdotool(true, true, false);
    assert!(!no_xdotool.supports_target(&xw_target));
    assert_eq!(
        no_xdotool.type_chunk_for_target("ignored", &xw_target),
        Err(DeliveryError::BackendUnavailable)
    );
    std::env::remove_var("DISPLAY");
    assert_eq!(
        both_missing_display.type_chunk_for_target("ignored", &xw_target),
        Err(DeliveryError::BackendUnavailable)
    );
    assert!(!log_file.exists());
    std::env::set_var("DISPLAY", ":77");

    // Native Wayland keeps wtype > ydotool priority even with xdotool installed and DISPLAY set.
    let mut both = SystemDirectTyper::from_available_with_xdotool(true, true, true);
    both.type_chunk_for_target("hi", &native_target).unwrap();
    let log = fs::read_to_string(&log_file).unwrap();
    assert_eq!(log.lines().collect::<Vec<_>>(), vec!["wtype:-- hi"]);

    fs::write(&log_file, "").unwrap();
    let mut ydo = SystemDirectTyper::from_available_with_xdotool(false, true, true);
    ydo.type_chunk_for_target("hi", &native_target).unwrap();
    let log = fs::read_to_string(&log_file).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec!["ydotool:type --key-delay 0 -- hi"]
    );

    // XWayland routes to xdotool, verifies class case-insensitively, and passes -- before -rf.
    fs::write(&log_file, "").unwrap();
    let mut xdo = SystemDirectTyper::from_available_with_xdotool(true, true, true);
    xdo.type_chunk_for_target("-rf", &xw_target).unwrap();
    let log = fs::read_to_string(&log_file).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec![
            "xdotool:getwindowfocus getwindowclassname",
            "xdotool:type --delay 0 -- -rf"
        ]
    );

    // Mismatch fails closed without invoking xdotool type.
    fs::write(&log_file, "").unwrap();
    let wrong_target = PasteTarget {
        app_id: Some("steam".into()),
        is_xwayland: true,
    };
    assert_eq!(
        xdo.type_chunk_for_target("abc", &wrong_target),
        Err(DeliveryError::TargetMismatch)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec!["xdotool:getwindowfocus getwindowclassname"]
    );

    // Empty / whitespace / None app_id fails closed without spawning xdotool.
    for bad_app_id in [None, Some(String::new()), Some("   ".into())] {
        fs::write(&log_file, "").unwrap();
        let bad_target = PasteTarget {
            app_id: bad_app_id,
            is_xwayland: true,
        };
        assert_eq!(
            xdo.type_chunk_for_target("abc", &bad_target),
            Err(DeliveryError::TargetMismatch)
        );
        assert_eq!(fs::read_to_string(&log_file).unwrap(), "");
    }

    // Empty class output fails closed without typing.
    write_stub(
        &dir,
        "xdotool",
        &format!(
            "printf 'xdotool:%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"getwindowfocus\" ]; then printf '   \\n'; fi",
            log_file.display()
        ),
    );
    fs::write(&log_file, "").unwrap();
    assert_eq!(
        xdo.type_chunk_for_target("abc", &xw_target),
        Err(DeliveryError::TargetMismatch)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec!["xdotool:getwindowfocus getwindowclassname"]
    );

    // Non-zero exit fails closed without typing.
    write_stub(
        &dir,
        "xdotool",
        &format!(
            "printf 'xdotool:%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"getwindowfocus\" ]; then exit 1; fi",
            log_file.display()
        ),
    );
    fs::write(&log_file, "").unwrap();
    assert_eq!(
        xdo.type_chunk_for_target("abc", &xw_target),
        Err(DeliveryError::TargetMismatch)
    );
    let log = fs::read_to_string(&log_file).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec!["xdotool:getwindowfocus getwindowclassname"]
    );

    // Hung xdotool times out and fails closed with TargetMismatch in bounded time.
    write_stub(&dir, "xdotool", "exec sleep 5");
    let start = Instant::now();
    assert_eq!(
        xdo.type_chunk_for_target("abc", &xw_target),
        Err(DeliveryError::TargetMismatch)
    );
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "verify_x11_window_class took too long: {:?}",
        start.elapsed()
    );
}
