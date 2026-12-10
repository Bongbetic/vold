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
