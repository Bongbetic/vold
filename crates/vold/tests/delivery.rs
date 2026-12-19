use std::time::{Duration, Instant};
use vold::delivery::{
    chunk_text, classify_offer, execute_pre_paste_action, has_text_mime, is_secret_offer,
    select_data_control_protocol, ClipboardAdapter, ClipboardClass, ClipboardOffer,
    ClipboardPayload, ClipboardSnapshot, DeliveryError, DirectTypeBackend, DirectTypeController,
    DirectTyper, MockClipboardAdapter, PasteShortcut, PendingRestoreManager, SourceOwnership,
    SystemDirectTyper, DEFAULT_RESTORE_DELAY, DEFAULT_TYPE_CHUNK_DELAY,
    MAX_DIRECT_TYPE_CHUNK_CHARS, SECRET_CLIPBOARD_MIME, SECRET_CLIPBOARD_VALUE,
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
            "application/x-moz-custom-clipdata".into(),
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
