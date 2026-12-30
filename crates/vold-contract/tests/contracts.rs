use vold_contract::{AsrRequest, AsrResponse, ControlRequest, Event, ExitCode};

fn roundtrip<T: serde::de::DeserializeOwned + serde::Serialize>(input: &str) {
    let value: serde_json::Value = serde_json::from_str(input).unwrap();
    let decoded: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), value);
}

#[test]
fn canonical_control_and_worker_messages() {
    for input in [
        r#"{"cmd":"toggle"}"#,
        r#"{"cmd":"command","mode":"from_clipboard"}"#,
        r#"{"cmd":"attach-session","wayland_display":"wayland-1","niri_socket":"/run/user/1000/niri.sock"}"#,
    ] {
        roundtrip::<ControlRequest>(input);
    }
    for input in [
        r#"{"op":"transcribe","utterance_id":42,"pcm_path":"/tmp/audio"}"#,
        r#"{"op":"cancel","utterance_id":42}"#,
        r#"{"op":"warmup"}"#,
        r#"{"op":"unload"}"#,
    ] {
        roundtrip::<AsrRequest>(input);
    }
    for input in [
        r#"{"utterance_id":42,"status":"ok","text":"synthetic","latency_ms":210}"#,
        r#"{"utterance_id":42,"status":"cancelled"}"#,
        r#"{"utterance_id":42,"status":"error","code":"CUDA_OOM","message":"allocation failed"}"#,
    ] {
        roundtrip::<AsrResponse>(input);
    }
    assert_eq!(ExitCode::ModelVerifyFailed as i32, 8);
}

#[test]
fn public_events_roundtrip_and_reject_transcripts() {
    for input in [
        r#"{"event":"state_snapshot","state":"IDLE","mode":null,"utterance_id":null,"profile":null,"app_id":null,"sensitive":false,"output":"eDP-1"}"#,
        r#"{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":42,"duration_ms":null,"output":"eDP-1"}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":"timeout","fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#,
    ] {
        roundtrip::<Event>(input);
    }
    assert!(serde_json::from_str::<Event>(
        r#"{"event":"audio_level","utterance_id":42,"rms":0.42,"text":"secret"}"#
    )
    .is_err());
    assert!(serde_json::from_str::<Event>(r#"{"event":"unknown"}"#).is_err());
    assert!(serde_json::from_str::<AsrRequest>(r#"{"op":"cancel"}"#).is_err());
}

#[test]
fn rejects_inconsistent_wire_messages() {
    use vold_contract::ControlResponse;
    for input in [
        r#"{"cmd":"models","action":"install"}"#,
        r#"{"cmd":"dict","action":"add","spoken":"x"}"#,
        r#"{"cmd":"snippet","action":"add","trigger":"x"}"#,
    ] {
        assert!(
            serde_json::from_str::<ControlRequest>(input).is_err(),
            "{input}"
        );
    }
    assert!(serde_json::from_str::<ControlResponse>(
        r#"{"ok":false,"state":"IDLE","utterance_id":null}"#
    )
    .is_err());
    assert!(serde_json::from_str::<Event>(r#"{"event":"state_snapshot","state":"LISTENING_PTT","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":true,"output":"eDP-1"}"#).is_err());
    assert!(serde_json::from_str::<Event>(r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#).is_err());
}

#[test]
fn all_control_commands_and_responses_round_trip() {
    use vold_contract::ControlResponse;
    for input in [
        r#"{"cmd":"toggle"}"#,
        r#"{"cmd":"stop"}"#,
        r#"{"cmd":"cancel"}"#,
        r#"{"cmd":"command","mode":"draft"}"#,
        r#"{"cmd":"command","mode":"from_clipboard"}"#,
        r#"{"cmd":"status"}"#,
        r#"{"cmd":"doctor"}"#,
        r#"{"cmd":"attach-session","wayland_display":"wayland-1","niri_socket":"/run/user/1000/niri.sock"}"#,
        r#"{"cmd":"models","action":"verify"}"#,
        r#"{"cmd":"models","action":"list"}"#,
        r#"{"cmd":"models","action":"install","from_dir":"/models"}"#,
        r#"{"cmd":"dict","action":"add","spoken":"one","canonical":"ONE"}"#,
        r#"{"cmd":"dict","action":"remove","spoken":"one"}"#,
        r#"{"cmd":"dict","action":"list"}"#,
        r#"{"cmd":"snippet","action":"add","trigger":"test","body":"example"}"#,
        r#"{"cmd":"snippet","action":"remove","trigger":"test"}"#,
        r#"{"cmd":"snippet","action":"enable","trigger":"test"}"#,
        r#"{"cmd":"snippet","action":"disable","trigger":"test"}"#,
        r#"{"cmd":"snippet","action":"list"}"#,
        r#"{"cmd":"history","action":"list","limit":20}"#,
        r#"{"cmd":"history","action":"purge"}"#,
    ] {
        roundtrip::<ControlRequest>(input);
    }
    for input in [
        r#"{"ok":true,"state":"LISTENING_TOGGLE","utterance_id":42}"#,
        r#"{"ok":false,"code":"BUSY","exit_code":4,"message":"Utterance 42 active"}"#,
    ] {
        roundtrip::<ControlResponse>(input);
    }
    assert_eq!(
        [
            ExitCode::Success as i32,
            ExitCode::General as i32,
            ExitCode::InvalidArgs as i32,
            ExitCode::DaemonOffline as i32,
            ExitCode::Busy as i32,
            ExitCode::AlreadyCommitted as i32,
            ExitCode::PartialTypingCancelled as i32,
            ExitCode::PrivacyBlocked as i32,
            ExitCode::ModelVerifyFailed as i32
        ],
        [0, 1, 2, 3, 4, 5, 6, 7, 8]
    );
}

#[test]
fn all_event_shapes_round_trip() {
    for input in [
        r#"{"event":"state_snapshot","state":"LISTENING_PTT","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":false,"output":"eDP-1"}"#,
        r#"{"event":"state_changed","state":"FORMATTING","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":false,"output":"eDP-1"}"#,
        r#"{"event":"state_changed","state":"FORMATTING","mode":"ptt","utterance_id":42,"profile":"code","app_id":null,"sensitive":true,"output":"eDP-1"}"#,
        r#"{"event":"audio_level","utterance_id":42,"rms":0.42}"#,
        r#"{"event":"chunk_progress","utterance_id":42,"current_chunk":2,"total_chunks":3}"#,
        r#"{"event":"transient_notice","code":"BUSY","utterance_id":42,"duration_ms":1500,"output":"eDP-1"}"#,
        r#"{"event":"transient_cleared","code":"COLD_WARMUP","utterance_id":42}"#,
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"NO_TARGET_WINDOW","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"HDMI-A-1","duration_ms":3000}"#,
    ] {
        roundtrip::<Event>(input);
    }
    for (outcome, dest, duration) in [
        ("PASTE_DISPATCHED", "window_paste", 1200),
        ("TYPED_DIRECTLY", "window_keys", 1200),
        ("FOCUS_CHANGED_COPIED", "clipboard", 3500),
        ("NO_SPEECH", "none", 1500),
        ("CANCELLED", "discarded", 1500),
        ("PARTIAL_TYPING_CANCELLED", "partial_keys", 3500),
    ] {
        let input = format!(
            r#"{{"event":"utterance_completed","utterance_id":42,"outcome":"{outcome}","destination":"{dest}","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":{duration}}}"#
        );
        roundtrip::<Event>(&input);
    }
}

#[test]
fn malformed_and_unknown_messages_fail_closed() {
    for input in [
        "{",
        r#"{"cmd":"unknown"}"#,
        r#"{"cmd":"toggle","extra":1}"#,
        r#"{"cmd":"command","mode":"other"}"#,
        r#"{"cmd":"dict","action":"remove"}"#,
        r#"{"cmd":"snippet","action":"enable"}"#,
    ] {
        assert!(
            serde_json::from_str::<ControlRequest>(input).is_err(),
            "{input}"
        );
    }
    for input in [
        r#"{"event":"chunk_progress","utterance_id":42,"current_chunk":0,"total_chunks":1}"#,
        r#"{"event":"state_snapshot","state":"IDLE","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":false,"output":"eDP-1"}"#,
        r#"{"event":"audio_level","utterance_id":42,"rms":0.4,"text":"synthetic transcript"}"#,
        r#"{"event":"state_changed","state":"IDLE","mode":null,"utterance_id":null,"profile":null,"app_id":null,"sensitive":false}"#,
    ] {
        assert!(serde_json::from_str::<Event>(input).is_err(), "{input}");
    }
}

#[test]
fn sensitive_event_producer_redacts_before_encoding() {
    use vold_contract::{EventWire, Mode, State};
    let event = Event::redacted(EventWire::StateChanged {
        state: State::Formatting,
        mode: Some(Mode::Ptt),
        utterance_id: Some(42),
        profile: Some("code".into()),
        app_id: Some("sensitive-app".into()),
        sensitive: true,
        output: "eDP-1".into(),
    })
    .unwrap();
    let json = serde_json::to_value(event).unwrap();
    assert!(json["app_id"].is_null());
    assert_eq!(json["utterance_id"], 42);
    assert_eq!(json["output"], "eDP-1");
}

#[test]
fn review_nullable_notice_and_response_codes() {
    use vold_contract::ControlResponse;
    let missing =
        r#"{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":42,"output":"eDP-1"}"#;
    assert!(serde_json::from_str::<Event>(missing).is_err());
    roundtrip::<Event>(
        r#"{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":42,"duration_ms":null,"output":"eDP-1"}"#,
    );
    assert!(serde_json::from_str::<ControlResponse>(
        r#"{"ok":false,"code":"BUSY","exit_code":8,"message":"busy"}"#
    )
    .is_err());
    roundtrip::<ControlResponse>(r#"{"ok":false,"code":"BUSY","exit_code":4,"message":"busy"}"#);
}
#[test]
fn review_unknown_public_metadata_is_rejected() {
    for input in [
        r#"{"event":"state_snapshot","state":"private transcript","mode":null,"utterance_id":null,"profile":null,"app_id":null,"sensitive":false,"output":"eDP-1"}"#,
        r#"{"event":"transient_notice","code":"private transcript","utterance_id":42,"duration_ms":null,"output":"eDP-1"}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"private transcript","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":"private transcript","fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#,
    ] {
        assert!(serde_json::from_str::<Event>(input).is_err(), "{input}");
    }
}
#[test]
fn review_literal_negative_boundaries() {
    for input in [
        r#"{"cmd":"snippet","action":"remove"}"#,
        r#"{"cmd":"snippet","action":"disable"}"#,
    ] {
        assert!(serde_json::from_str::<ControlRequest>(input).is_err());
    }
    for input in [
        r#"{"event":"state_snapshot","state":"IDLE","mode":null,"utterance_id":null,"profile":null,"sensitive":false,"output":"eDP-1"}"#,
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"NO_TARGET_WINDOW","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":3000}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":0,"output":"eDP-1","duration_ms":3500}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":"timeout","fallback_chunks":2,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":null,"fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#,
        r#"{"event":"chunk_progress","utterance_id":42,"current_chunk":4,"total_chunks":3}"#,
    ] {
        assert!(serde_json::from_str::<Event>(input).is_err(), "{input}");
    }
}

#[test]
fn review_all_named_response_codes_match_exit_codes() {
    use vold_contract::ControlResponse;
    for (code, expected) in [
        ("BUSY", 4),
        ("ALREADY_COMMITTED", 5),
        ("PARTIAL_TYPING_CANCELLED", 6),
        ("PRIVACY_BLOCKED", 7),
        ("MODEL_VERIFY_FAILED", 8),
    ] {
        let correct = format!(
            r#"{{"ok":false,"code":"{code}","exit_code":{expected},"message":"synthetic"}}"#
        );
        roundtrip::<ControlResponse>(&correct);
        let incorrect =
            format!(r#"{{"ok":false,"code":"{code}","exit_code":1,"message":"synthetic"}}"#);
        assert!(serde_json::from_str::<ControlResponse>(&incorrect).is_err());
    }
}

#[test]
fn review_nullable_notice_duration_must_be_present() {
    let input =
        r#"{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":42,"output":"eDP-1"}"#;
    assert!(serde_json::from_str::<Event>(input).is_err());
    roundtrip::<Event>(
        r#"{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":42,"duration_ms":null,"output":"eDP-1"}"#,
    );
}

#[test]
fn review_response_codes_are_bidirectional_and_require_fields() {
    use vold_contract::ControlResponse;
    for input in [
        r#"{"ok":false,"code":"UNRELATED","exit_code":4,"message":"busy"}"#,
        r#"{"ok":false,"code":"COMMAND_BLOCKED_SENSITIVE_CLIPBOARD","exit_code":1,"message":"blocked"}"#,
        r#"{"ok":false,"code":"COMMAND_EMPTY_CLIPBOARD","exit_code":7,"message":"empty"}"#,
        r#"{"ok":false,"code":"COMMAND_NON_TEXT_CLIPBOARD","exit_code":7,"message":"nontext"}"#,
        r#"{"ok":false,"code":"SELECTION_TOO_LARGE","exit_code":7,"message":"large"}"#,
        r#"{"ok":false,"code":"DATA_CONTROL_UNAVAILABLE","exit_code":3,"message":"unavailable"}"#,
        r#"{"ok":true,"state":"IDLE"}"#,
        r#"{"ok":true,"state":"UNKNOWN","utterance_id":null}"#,
    ] {
        assert!(
            serde_json::from_str::<ControlResponse>(input).is_err(),
            "{input}"
        );
    }
    for input in [
        r#"{"ok":true,"state":"IDLE","utterance_id":null}"#,
        r#"{"ok":false,"code":"COMMAND_BLOCKED_SENSITIVE_CLIPBOARD","exit_code":7,"message":"blocked"}"#,
        r#"{"ok":false,"code":"COMMAND_EMPTY_CLIPBOARD","exit_code":1,"message":"empty"}"#,
        r#"{"ok":false,"code":"DATA_CONTROL_UNAVAILABLE","exit_code":1,"message":"unavailable"}"#,
    ] {
        roundtrip::<ControlResponse>(input);
    }
}
#[test]
fn review_outcome_routing_and_duration_are_srs_bound() {
    for input in [
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"NO_TARGET_WINDOW","destination":"window_paste","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":3000}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"PRIVACY_BLOCKED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"TARGET_LOST_DISCARDED","destination":"window_keys","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":4000}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"PASTE_DISPATCHED","destination":"window_paste","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"COMMAND_TIMEOUT","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":8000}"#,
    ] {
        assert!(serde_json::from_str::<Event>(input).is_err(), "{input}");
    }
    roundtrip::<Event>(
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"COMMAND_TIMEOUT","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":4500}"#,
    );
}

#[test]
fn review_display_mapping_and_reserved_exit_aliases() {
    use vold_contract::{ControlResponse, Destination, Outcome};
    assert_eq!(
        Outcome::PasteDispatched.presentation(),
        (Destination::WindowPaste, 1200)
    );
    assert_eq!(
        Outcome::NoTargetWindow.presentation(),
        (Destination::None, 3000)
    );
    assert_eq!(
        Outcome::CommandTimeout.presentation(),
        (Destination::None, 4500)
    );
    assert_eq!(
        Outcome::PrivacyBlocked.presentation(),
        (Destination::None, 3500)
    );
    assert_eq!(
        Outcome::TargetLostDiscarded.presentation(),
        (Destination::Discarded, 4000)
    );
    for (code, exit_code) in [
        ("COMMAND_NON_TEXT_CLIPBOARD", 1),
        ("SELECTION_TOO_LARGE", 1),
        ("COMMAND_BLOCKED_SENSITIVE_CLIPBOARD", 7),
    ] {
        roundtrip::<ControlResponse>(&format!(
            r#"{{"ok":false,"code":"{code}","exit_code":{exit_code},"message":"synthetic"}}"#
        ));
    }
}

#[test]
fn review_srs_section_five_outcome_rows() {
    for (outcome, destination, duration) in [
        ("PASTE_DISPATCHED", "window_paste", 1200),
        ("TYPED_DIRECTLY", "window_keys", 1200),
        ("COMMAND_COPIED", "clipboard", 2500),
        ("CANCELLED", "discarded", 1500),
        ("NO_SPEECH", "none", 1500),
        ("DISPATCH_ABORTED_CLIPBOARD_CHANGED", "discarded", 3500),
        ("COMMAND_ABORTED_CLIPBOARD_CHANGED", "discarded", 4000),
        ("COMMAND_EMPTY_CLIPBOARD", "none", 3000),
        ("COMMAND_NON_TEXT_CLIPBOARD", "none", 3000),
        ("COMMAND_BLOCKED_SENSITIVE_CLIPBOARD", "none", 3500),
        ("PRIVACY_ABORTED_POST_STAGE", "discarded", 4000),
        ("TARGET_LOST_DISCARDED", "discarded", 4000),
        ("TARGET_LOST_ABORTED_POST_STAGE", "discarded", 4000),
        ("FOCUS_CHANGED_COPIED", "clipboard", 3500),
        ("RECOVERY_BLOCKED_RICH_CLIPBOARD", "discarded", 4000),
        ("FOCUS_CHANGED_DISCARDED", "discarded", 4000),
        ("PARTIAL_TYPING_ABORTED", "partial_keys", 4500),
        ("PARTIAL_TYPING_CANCELLED", "partial_keys", 3500),
        ("COMMAND_TIMEOUT", "none", 4500),
        ("COMMAND_INVALID_OUTPUT", "none", 4500),
        ("SELECTION_TOO_LARGE", "none", 4000),
        ("PRIVACY_BLOCKED", "none", 3500),
        ("PRIVACY_NO_DIRECT_BACKEND", "discarded", 4000),
        ("MIC_UNAVAILABLE", "none", 3500),
        ("DEVICE_DISCONNECTED", "discarded", 3500),
        ("TRANSCRIPTION_FAILED", "discarded", 4000),
        ("CLEANUP_FAILED", "discarded", 4000),
        ("CAPTURE_FAILED", "discarded", 4000),
        ("ASR_CRASH", "discarded", 4000),
        ("ASR_TIMEOUT", "discarded", 4000),
        ("CUDA_UNAVAILABLE", "discarded", 4500),
        ("LLM_UNAVAILABLE", "none", 4500),
        ("NO_TARGET_WINDOW", "none", 3000),
    ] {
        let id = if outcome == "NO_TARGET_WINDOW" {
            "null"
        } else {
            "42"
        };
        let input = format!(
            r#"{{"event":"utterance_completed","utterance_id":{id},"outcome":"{outcome}","destination":"{destination}","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":{duration}}}"#
        );
        roundtrip::<Event>(&input);
    }
    let old = r#"{"event":"utterance_completed","utterance_id":42,"outcome":"PARTIAL_TYPING_CANCELLED","destination":"partial_keys","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":4500}"#;
    assert!(serde_json::from_str::<Event>(old).is_err());
}

#[test]
fn review_srs_section_five_notice_durations() {
    for (code, valid, invalid) in [
        ("BUSY", "1500", "null"),
        ("MAX_UTTERANCE_WARNING", "2000", "null"),
        ("COLD_WARMUP", "null", "1500"),
    ] {
        let make = |duration: &str| {
            format!(
                r#"{{"event":"transient_notice","code":"{code}","utterance_id":42,"duration_ms":{duration},"output":"eDP-1"}}"#
            )
        };
        roundtrip::<Event>(&make(valid));
        assert!(
            serde_json::from_str::<Event>(&make(invalid)).is_err(),
            "{code}"
        );
    }
}

#[test]
fn review_command_outcomes_never_report_fallback() {
    for (outcome, destination, duration) in [
        ("COMMAND_COPIED", "clipboard", 2500),
        ("COMMAND_ABORTED_CLIPBOARD_CHANGED", "discarded", 4000),
        ("COMMAND_EMPTY_CLIPBOARD", "none", 3000),
        ("COMMAND_NON_TEXT_CLIPBOARD", "none", 3000),
        ("COMMAND_BLOCKED_SENSITIVE_CLIPBOARD", "none", 3500),
        ("COMMAND_TIMEOUT", "none", 4500),
        ("COMMAND_INVALID_OUTPUT", "none", 4500),
        ("SELECTION_TOO_LARGE", "none", 4000),
        ("LLM_UNAVAILABLE", "none", 4500),
        ("PRIVACY_BLOCKED", "none", 3500),
    ] {
        let make = |used: bool, reason: &str, count: u8, total: u8| {
            format!(
                r#"{{"event":"utterance_completed","utterance_id":42,"outcome":"{outcome}","destination":"{destination}","fallback_used":{used},"fallback_reason":{reason},"fallback_chunks":{count},"total_chunks":{total},"output":"eDP-1","duration_ms":{duration}}}"#
            )
        };
        roundtrip::<Event>(&make(false, "null", 0, 1));
        assert!(
            serde_json::from_str::<Event>(&make(true, "\"timeout\"", 1, 1)).is_err(),
            "{outcome}"
        );
        assert!(
            serde_json::from_str::<Event>(&make(false, "null", 0, 2)).is_err(),
            "{outcome}"
        );
    }
}

#[test]
fn advisor_completion_accounting_regression() {
    let invalid = [
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"NO_TARGET_WINDOW","destination":"none","fallback_used":true,"fallback_reason":"timeout","fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":3000}"#,
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"NO_TARGET_WINDOW","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":2,"output":"eDP-1","duration_ms":3000}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"COMMAND_TIMEOUT","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":2,"output":"eDP-1","duration_ms":4500}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"COMMAND_COPIED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":2,"output":"eDP-1","duration_ms":2500}"#,
    ];
    let unexpectedly_accepted: Vec<_> = invalid
        .into_iter()
        .filter(|input| serde_json::from_str::<Event>(input).is_ok())
        .collect();
    assert!(
        unexpectedly_accepted.is_empty(),
        "unexpectedly accepted: {unexpectedly_accepted:?}"
    );
    roundtrip::<Event>(
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"PASTE_DISPATCHED","destination":"window_paste","fallback_used":true,"fallback_reason":"truncated","fallback_chunks":1,"total_chunks":3,"output":"eDP-1","duration_ms":1200}"#,
    );
    roundtrip::<Event>(
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"NO_TARGET_WINDOW","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":3000}"#,
    );
}

#[test]
fn advisor_producer_rejects_unchunked_outcome_with_multiple_chunks() {
    use vold_contract::{Destination, EventWire, Outcome};
    let raw = EventWire::UtteranceCompleted {
        utterance_id: Some(42),
        outcome: Outcome::CommandTimeout,
        destination: Destination::None,
        fallback_used: false,
        fallback_reason: None,
        fallback_chunks: 0,
        total_chunks: 2,
        output: "eDP-1".into(),
        duration_ms: 4500,
    };
    assert!(Event::try_from(raw).is_err());
}

#[test]
fn audio_level_rejects_nonfinite_and_roundtrips_finite_rms() {
    use vold_contract::EventWire;
    let accepted: Vec<&str> = [
        ("NaN", f64::NAN),
        ("positive infinity", f64::INFINITY),
        ("negative infinity", f64::NEG_INFINITY),
    ]
    .into_iter()
    .filter_map(|(name, rms)| {
        Event::try_from(EventWire::AudioLevel {
            utterance_id: 42,
            rms,
        })
        .is_ok()
        .then_some(name)
    })
    .collect();
    assert!(accepted.is_empty(), "accepted non-finite RMS: {accepted:?}");
    let event = Event::try_from(EventWire::AudioLevel {
        utterance_id: 42,
        rms: 0.42,
    })
    .ok()
    .unwrap();
    let encoded = serde_json::to_string(&event).unwrap();
    assert_eq!(
        encoded,
        r#"{"event":"audio_level","utterance_id":42,"rms":0.42}"#
    );
    let decoded: Event = serde_json::from_str(&encoded).unwrap();
    assert!(event == decoded);
}

#[test]
fn m2_pre_paste_gate_fixtures_match_req_inj_05_precedence() {
    use vold_contract::{
        fixtures, resolve_pre_paste_gate, ClipboardAction, DataControlProtocol, GatePhase,
        LayerInteractivity, Outcome, PrePasteInput,
    };
    for case in fixtures::pre_paste_precedence_cases() {
        assert_eq!(
            resolve_pre_paste_gate(case.input),
            case.expected,
            "{}",
            case.name
        );
    }
    // Exhaustive check: ownership loss always emits zero paste keystrokes and performs no clipboard action.
    for bits in 0..32u8 {
        let input = PrePasteInput {
            ownership_lost: bits & 1 != 0,
            cancel_requested: bits & 2 != 0,
            target_lost: bits & 4 != 0,
            sensitive: bits & 8 != 0,
            focus_invalidated: bits & 16 != 0,
        };
        let decision = resolve_pre_paste_gate(input);
        if input.ownership_lost {
            assert_eq!(decision.action, ClipboardAction::None);
            assert!(!decision.emit_paste_keystroke);
        }
        if decision.emit_paste_keystroke {
            assert_eq!(decision.outcome, Outcome::PasteDispatched);
            assert!(!input.ownership_lost);
            assert!(!input.cancel_requested);
            assert!(!input.sensitive);
            assert!(!input.focus_invalidated);
        }
    }
    roundtrip::<DataControlProtocol>("\"ext_data_control_v1\"");
    roundtrip::<DataControlProtocol>("\"zwlr_data_control_v1\"");
    roundtrip::<LayerInteractivity>("\"on_demand\"");
    roundtrip::<GatePhase>("\"pre_paste\"");
}

#[test]
fn m2_section8_replay_fixtures_roundtrip() {
    use vold_contract::{fixtures, ControlRequest, ControlResponse};
    for raw in fixtures::srs_section8_control_requests() {
        roundtrip::<ControlRequest>(raw);
    }
    for raw in fixtures::srs_section8_control_responses() {
        roundtrip::<ControlResponse>(raw);
    }
    for raw in fixtures::srs_section8_events() {
        roundtrip::<Event>(raw);
    }
}

#[test]
fn v11_control_requests_and_optional_response_data_roundtrip() {
    use vold_contract::{
        ControlRequest, ControlRequestWire, ControlResponse, ControlResponseWire, State,
    };

    // Existing Success response without `data` omits `data` on serialize.
    let plain = ControlResponse::try_from(ControlResponseWire::Success {
        ok: true,
        state: State::Idle,
        utterance_id: None,
        data: None,
    })
    .unwrap();
    let json = serde_json::to_string(&plain).unwrap();
    assert!(!json.contains("\"data\""), "unexpected data field: {json}");
    let back: ControlResponse = serde_json::from_str(&json).unwrap();
    assert!(back == plain);

    // Success response with `data` round-trips cleanly.
    let with_data = ControlResponse::try_from(ControlResponseWire::Success {
        ok: true,
        state: State::Idle,
        utterance_id: None,
        data: Some(serde_json::json!({ "entries": [1, 2] })),
    })
    .unwrap();
    let json_d = serde_json::to_string(&with_data).unwrap();
    assert!(serde_json::from_str::<ControlResponse>(&json_d).unwrap() == with_data);

    for raw in [
        r#"{"cmd":"config_get"}"#,
        r#"{"cmd":"config_set","config":{"general":{"ptt_key":"KEY_F13"}}}"#,
        r#"{"cmd":"outcomes_list","limit":10}"#,
        r#"{"cmd":"telemetry"}"#,
        r#"{"cmd":"dict","action":"add","spoken":"foo","canonical":"Foo","case_insensitive":false}"#,
    ] {
        roundtrip::<ControlRequest>(raw);
    }
    let _ = ControlRequestWire::ConfigGet {};
}

#[test]
fn attach_session_display_is_optional_and_backward_compatible() {
    use vold_contract::{ControlRequest, ControlRequestWire};

    let legacy = r#"{"cmd":"attach-session","wayland_display":"wayland-1","niri_socket":"/run/user/1000/niri.sock"}"#;
    let decoded: ControlRequest = serde_json::from_str(legacy).unwrap();
    match decoded.as_wire() {
        ControlRequestWire::AttachSession {
            wayland_display,
            niri_socket,
            display,
        } => {
            assert_eq!(wayland_display, "wayland-1");
            assert_eq!(niri_socket, "/run/user/1000/niri.sock");
            assert_eq!(*display, None);
        }
        _ => panic!("expected AttachSession"),
    }
    let reencoded = serde_json::to_string(&decoded).unwrap();
    assert!(
        !reencoded.contains("\"display\""),
        "None display should be omitted: {reencoded}"
    );

    let with_display = r#"{"cmd":"attach-session","wayland_display":"wayland-1","niri_socket":"/run/user/1000/niri.sock","display":":0"}"#;
    roundtrip::<ControlRequest>(with_display);
    let decoded_disp: ControlRequest = serde_json::from_str(with_display).unwrap();
    match decoded_disp.as_wire() {
        ControlRequestWire::AttachSession { display, .. } => {
            assert_eq!(display.as_deref(), Some(":0"));
        }
        _ => panic!("expected AttachSession"),
    }
}

#[test]
fn partial_transcript_round_trip_and_redaction_strips_text() {
    use vold_contract::EventWire;
    let event = Event::try_from(EventWire::PartialTranscript {
        utterance_id: 42,
        segment_id: 3,
        text: "hello live world".into(),
        final_segment: false,
    })
    .unwrap();
    let encoded = serde_json::to_string(&event).unwrap();
    assert!(encoded.contains("partial_transcript"), "{encoded}");
    let decoded: Event = serde_json::from_str(&encoded).unwrap();
    assert!(event == decoded);

    let redacted = Event::redacted(EventWire::PartialTranscript {
        utterance_id: 42,
        segment_id: 3,
        text: "hello live world".into(),
        final_segment: false,
    })
    .unwrap();
    let redacted_json = serde_json::to_string(&redacted).unwrap();
    assert!(
        !redacted_json.contains("hello live world"),
        "{redacted_json}"
    );
    assert!(redacted_json.contains(r#""text":"""#), "{redacted_json}");
}

#[test]
fn oversized_or_control_partial_rejected() {
    use vold_contract::EventWire;
    let oversized = "x".repeat(8193);
    assert!(Event::try_from(EventWire::PartialTranscript {
        utterance_id: 42,
        segment_id: 0,
        text: oversized,
        final_segment: false,
    })
    .is_err());
    assert!(Event::try_from(EventWire::PartialTranscript {
        utterance_id: 42,
        segment_id: 0,
        text: "bad\ntext".into(),
        final_segment: false,
    })
    .is_err());
    assert!(Event::try_from(EventWire::PartialTranscript {
        utterance_id: 0,
        segment_id: 0,
        text: "ok".into(),
        final_segment: false,
    })
    .is_err());
    let at_cap = "x".repeat(8192);
    assert!(Event::try_from(EventWire::PartialTranscript {
        utterance_id: 42,
        segment_id: 0,
        text: at_cap,
        final_segment: true,
    })
    .is_ok());
}
