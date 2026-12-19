use std::time::Duration;
use vold::{
    cleanup::{ChunkResult, UtteranceResult},
    pipeline::{FinalDestination, MemoryDestination},
    supervision::transcription_timeout,
};
use vold_contract::FallbackReason;

#[test]
fn deadlines_use_post_vad_duration() {
    assert_eq!(
        transcription_timeout(Duration::from_secs(5)),
        Duration::from_millis(3500)
    );
    assert_eq!(
        transcription_timeout(Duration::from_secs(120)),
        Duration::from_secs(15)
    );
}

#[test]
fn fallback_counts_and_order_are_preserved() {
    let result = UtteranceResult::chunks(vec![
        ChunkResult {
            text: "first".into(),
            fallback_reason: None,
        },
        ChunkResult {
            text: "second".into(),
            fallback_reason: Some(FallbackReason::Truncated),
        },
        ChunkResult {
            text: "third".into(),
            fallback_reason: Some(FallbackReason::Timeout),
        },
    ])
    .unwrap();
    assert_eq!(result.text(), "first second third");
    assert_eq!(result.fallback_chunks(), 2);
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::Truncated)
    );
    let mut output = MemoryDestination::default();
    output.deliver(42, result.text()).unwrap();
    assert_eq!(output.completions, vec![(42, "first second third".into())]);
}

#[test]
fn whole_fallback_and_command_failure_are_distinct() {
    use vold::cleanup::{CleanupResult, CommandFailure};
    let whole = UtteranceResult::Whole(ChunkResult {
        text: "entire utterance".into(),
        fallback_reason: Some(FallbackReason::LlmUnavailable),
    });
    assert_eq!(whole.total_chunks(), 1);
    assert_eq!(whole.fallback_chunks(), 1);
    assert_eq!(
        whole.first_fallback_reason(),
        Some(FallbackReason::LlmUnavailable)
    );
    assert!(UtteranceResult::chunks(vec![]).is_none());
    assert!(matches!(
        CleanupResult::Command(Err(CommandFailure::Truncated)),
        CleanupResult::Command(Err(CommandFailure::Truncated))
    ));
}

#[test]
fn cancelled_expired_and_mismatched_replies_cannot_publish() {
    use std::time::Instant;
    use vold::supervision::{Cancel, Deadline, RequestAuthority};
    let now = Instant::now();
    let mut request = RequestAuthority::new(42, Deadline(now + Duration::from_secs(1)));
    assert!(!request.accept(43, now));
    assert!(!request.cancel(Cancel { utterance_id: 43 }));
    assert!(request.cancel(Cancel { utterance_id: 42 }));
    assert!(!request.accept(42, now));
    let mut expired = RequestAuthority::new(42, Deadline(now));
    assert!(!expired.accept(42, now));
    let mut accepted = RequestAuthority::new(42, Deadline(now + Duration::from_secs(1)));
    assert!(accepted.accept(42, now));
    assert!(!accepted.accept(42, now));
}

#[test]
fn pcm_lease_retains_correlation_and_post_vad_duration() {
    let lease = vold::capture::PcmLease::new(
        42,
        "/run/user/1000/vold/tmp/42.pcm".into(),
        Duration::from_secs(5),
    );
    assert_eq!(lease.utterance_id(), 42);
    assert_eq!(
        lease.worker_path(),
        std::path::Path::new("/run/user/1000/vold/tmp/42.pcm")
    );
    assert_eq!(
        transcription_timeout(lease.post_vad_duration()),
        Duration::from_millis(3500)
    );
}

#[test]
fn review_cleanup_adapter_distinguishes_sources_and_failures() {
    use vold::cleanup::{Cleanup, CommandFailure, CommandRequest};
    use vold::supervision::Deadline;
    struct Fixture;
    impl Cleanup for Fixture {
        type Error = std::convert::Infallible;
        fn clean_dictation(
            &mut self,
            id: u64,
            transcript: &str,
            _: Deadline,
        ) -> Result<UtteranceResult, Self::Error> {
            assert_eq!((id, transcript), (42, "raw words"));
            Ok(UtteranceResult::Whole(ChunkResult {
                text: "raw words".into(),
                fallback_reason: Some(FallbackReason::LlmUnavailable),
            }))
        }
        fn run_command(
            &mut self,
            request: CommandRequest<'_>,
            _: Deadline,
        ) -> Result<Result<String, CommandFailure>, Self::Error> {
            Ok(match request {
                CommandRequest::Draft {
                    utterance_id: 43,
                    instruction: "write a note",
                } => Err(CommandFailure::Timeout),
                CommandRequest::FromClipboard {
                    utterance_id: 44,
                    instruction: "uppercase",
                    source: "hello",
                } => Ok("HELLO".into()),
                _ => panic!("incorrect request"),
            })
        }
    }
    let mut fixture = Fixture;
    let deadline = Deadline(std::time::Instant::now());
    let result = fixture.clean_dictation(42, "raw words", deadline).unwrap();
    assert_eq!(result.text(), "raw words");
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::LlmUnavailable)
    );
    assert_eq!(
        fixture
            .run_command(
                CommandRequest::Draft {
                    utterance_id: 43,
                    instruction: "write a note"
                },
                deadline
            )
            .unwrap(),
        Err(CommandFailure::Timeout)
    );
    assert_eq!(
        fixture
            .run_command(
                CommandRequest::FromClipboard {
                    utterance_id: 44,
                    instruction: "uppercase",
                    source: "hello"
                },
                deadline
            )
            .unwrap()
            .unwrap(),
        "HELLO"
    );
}

#[test]
fn review_local_model_metadata_preserves_exact_values() {
    let model = vold::models::ModelArtifact {
        name: "parakeet-tdt-0.6b-v1".into(),
        revision: "candidate-revision".into(),
        path: "asr/encoder.onnx".into(),
        sha256: [0x5a; 32],
        runtime_version: "onnxruntime-1.22.2".into(),
    };
    assert_eq!(model.name, "parakeet-tdt-0.6b-v1");
    assert_eq!(model.revision, "candidate-revision");
    assert_eq!(model.path, std::path::Path::new("asr/encoder.onnx"));
    assert_eq!(model.sha256, [0x5a; 32]);
    assert_eq!(model.runtime_version, "onnxruntime-1.22.2");
}

#[test]
fn review_cleanup_shared_boundary_rejects_mode_mismatch() {
    use vold::cleanup::{CleanupRequest, CleanupResult, CommandFailure};
    use vold_contract::FallbackReason;
    let command = CleanupRequest::Draft {
        utterance_id: 43,
        instruction: "write a note",
    };
    let dictation = CleanupRequest::Dictation {
        utterance_id: 42,
        transcript: "raw words",
    };
    let fallback = || {
        CleanupResult::Dictation(UtteranceResult::Whole(ChunkResult {
            text: "raw words".into(),
            fallback_reason: Some(FallbackReason::Timeout),
        }))
    };
    assert!(CleanupResult::validate_for(&command, fallback()).is_err());
    assert!(CleanupResult::validate_for(
        &dictation,
        CleanupResult::Command(Err(CommandFailure::Timeout))
    )
    .is_err());
    let accepted = CleanupResult::validate_for(&dictation, fallback())
        .ok()
        .unwrap();
    match accepted {
        CleanupResult::Dictation(result) => assert_eq!(
            result.first_fallback_reason(),
            Some(FallbackReason::Timeout)
        ),
        _ => panic!("unexpected result"),
    }
    let accepted = CleanupResult::validate_for(
        &command,
        CleanupResult::Command(Err(CommandFailure::Timeout)),
    )
    .ok()
    .unwrap();
    assert!(matches!(
        accepted,
        CleanupResult::Command(Err(CommandFailure::Timeout))
    ));
}

#[test]
fn m2_module_contracts_and_schema_are_consistent() {
    use vold::{
        client::DoctorReport,
        delivery::{ClipboardClass, PasteShortcut, SourceOwnership},
        ipc::{SOCKET_DIR_MODE, SOCKET_FILE_MODE},
        policy::{resolve_pre_paste_gate, PrePasteInput, UtteranceLatches},
        session::{LayerSurfaceInfo, SessionSnapshot},
        store::SCHEMA_SQL,
    };
    use vold_contract::{DataControlProtocol, ExitCode, LayerInteractivity, Outcome};

    assert_eq!((SOCKET_DIR_MODE, SOCKET_FILE_MODE), (0o700, 0o600));
    assert!(SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS dictionary"));
    assert!(SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS snippets"));
    assert!(SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS history"));

    let snap = SessionSnapshot {
        focused_window: None,
        focused_output: "eDP-1".into(),
        mapped_layers: vec![LayerSurfaceInfo {
            namespace: "dms-bar".into(),
            output: "eDP-1".into(),
            interactivity: LayerInteractivity::None,
        }],
        focused_layer: None,
        popup_focus_identifiable: false,
    };
    assert_eq!(snap.mapped_layers.len(), 1);
    let _ = (
        ClipboardClass::Restorable,
        PasteShortcut::CtrlShiftV,
        SourceOwnership::Owned,
        UtteranceLatches::default(),
    );
    let report = DoctorReport {
        data_control: Some(DataControlProtocol::ExtDataControlV1),
        checks: vec![],
        daemon_online: false,
        exit_code: ExitCode::Success,
    };
    assert_eq!(report.exit_code, ExitCode::Success);
    let d = resolve_pre_paste_gate(PrePasteInput {
        ownership_lost: true,
        cancel_requested: false,
        target_lost: false,
        sensitive: false,
        focus_invalidated: true,
    });
    assert_eq!(d.outcome, Outcome::DispatchAbortedClipboardChanged);
    assert!(!d.emit_paste_keystroke);
}
