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
    assert!(serde_json::from_str::<Event>(r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#).is_err());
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
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"NO_TARGET_WINDOW","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"HDMI-A-1","duration_ms":0}"#,
    ] {
        roundtrip::<Event>(input);
    }
    for (outcome, dest) in [
        ("PASTE_DISPATCHED", "window_paste"),
        ("TYPED_DIRECTLY", "window_keys"),
        ("FOCUS_CHANGED_COPIED", "clipboard"),
        ("NO_SPEECH", "none"),
        ("CANCELLED", "discarded"),
        ("PARTIAL_TYPING_CANCELLED", "partial_keys"),
    ] {
        let input = format!(
            r#"{{"event":"utterance_completed","utterance_id":42,"outcome":"{outcome}","destination":"{dest}","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":1}}"#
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
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":"private transcript","fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#,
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
        r#"{"event":"utterance_completed","utterance_id":null,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"NO_TARGET_WINDOW","destination":"none","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":false,"fallback_reason":null,"fallback_chunks":0,"total_chunks":0,"output":"eDP-1","duration_ms":1}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":"timeout","fallback_chunks":2,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#,
        r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":null,"fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":1}"#,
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
