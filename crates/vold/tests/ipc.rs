use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;
use vold::client::{ClientError, ControlClient, UdsControlClient};
use vold::ipc::{
    verify_private_socket, ControlHandler, ControlServer, EventBroadcaster, EventSink,
    EventSubscriber, IpcError,
};
use vold_contract::{
    fixtures, ControlRequest, ControlRequestWire, ControlResponse, ControlResponseWire,
    Destination, Event, EventWire, Mode, NoticeCode, Outcome, State,
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("vold-ipc-{label}-{}-{}", std::process::id(), id));
    let _ = fs::remove_dir_all(&dir);
    dir
}

struct EchoHandler;

impl ControlHandler for EchoHandler {
    fn handle_request(&mut self, request: ControlRequest) -> ControlResponse {
        let state = match request.as_wire() {
            ControlRequestWire::Toggle {} => State::ListeningToggle,
            _ => State::Idle,
        };
        ControlResponse::try_from(ControlResponseWire::Success {
            ok: true,
            state,
            utterance_id: Some(7),
            data: None,
        })
        .unwrap()
    }
}

#[test]
fn socket_permissions_enforced_and_unsafe_paths_rejected() {
    let dir = temp_dir("perms");
    let ctl = dir.join("ctl.sock");
    let _server = ControlServer::bind(&ctl).unwrap();

    let dir_mode = fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777;
    let sock_mode = fs::symlink_metadata(&ctl).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    assert_eq!(sock_mode, 0o600);
    assert!(verify_private_socket(&ctl).is_ok());

    // World-readable socket must be rejected by both verify_private_socket and UdsControlClient.
    fs::set_permissions(&ctl, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        verify_private_socket(&ctl),
        Err(IpcError::UnsafePermissions)
    );
    let client = UdsControlClient::new(ctl.clone());
    let req = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
    assert_eq!(client.send(&req).err(), Some(ClientError::UnsafeSocket));

    // Symlink must be rejected.
    let link = dir.join("link.sock");
    std::os::unix::fs::symlink(&ctl, &link).unwrap();
    assert_eq!(
        verify_private_socket(&link),
        Err(IpcError::UnsafePermissions)
    );

    // Missing socket reports DaemonOffline.
    let missing = UdsControlClient::new(dir.join("absent.sock"));
    assert_eq!(missing.send(&req).err(), Some(ClientError::DaemonOffline));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn control_server_roundtrips_all_section8_requests_and_rejects_malformed() {
    let dir = temp_dir("ctl");
    let ctl = dir.join("ctl.sock");
    let server = ControlServer::bind(&ctl).unwrap();
    let client = UdsControlClient::new(ctl.clone());
    let mut handler = EchoHandler;

    for raw in fixtures::srs_section8_control_requests() {
        let req: ControlRequest = serde_json::from_str(raw).unwrap();
        let client_ref = UdsControlClient::new(ctl.clone());
        let handle = thread::spawn(move || client_ref.send(&req));
        let mut served = false;
        for _ in 0..100 {
            if server.poll_once(&mut handler).unwrap() {
                served = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(served, "failed to serve {raw}");
        let resp = handle.join().unwrap().unwrap();
        assert!(matches!(
            resp.as_wire(),
            ControlResponseWire::Success { ok: true, .. }
        ));
    }

    // Malformed payload rejected without echoing sensitive canary text.
    let ctl_raw = ctl.clone();
    let handle = thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        let mut s = UnixStream::connect(&ctl_raw).unwrap();
        s.write_all(b"{\"cmd\":\"canary-secret-123\"}\n").unwrap();
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).unwrap();
        line
    });
    for _ in 0..100 {
        if server.poll_once(&mut handler).unwrap() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let raw_reply = handle.join().unwrap();
    assert!(!raw_reply.contains("canary-secret-123"));
    let parsed: ControlResponse = serde_json::from_str(&raw_reply).unwrap();
    assert!(matches!(
        parsed.as_wire(),
        ControlResponseWire::Error { exit_code: 2, .. }
    ));

    let _ = client;
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn events_broadcaster_sends_snapshot_redacts_sensitive_and_clears_open_notices() {
    let dir = temp_dir("events");
    let sock = dir.join("events.sock");
    let mut broadcaster = EventBroadcaster::bind(&sock).unwrap();

    // Update state with a sensitive event carrying an app_id -> broadcaster MUST redact it.
    let sensitive_state = Event::redacted(EventWire::StateChanged {
        state: State::ListeningPtt,
        mode: Some(Mode::Ptt),
        utterance_id: Some(42),
        profile: Some("default".into()),
        app_id: Some("org.keepassxc.KeePassXC".into()),
        sensitive: true,
        output: "eDP-1".into(),
    })
    .unwrap();
    broadcaster.publish(&sensitive_state).unwrap();

    let mut sub = EventSubscriber::connect(&sock, Duration::from_millis(500)).unwrap();
    assert_eq!(broadcaster.accept_subscribers().unwrap(), 1);
    let snap = sub.next_event().unwrap().unwrap();
    match snap.as_wire() {
        EventWire::StateSnapshot {
            state,
            utterance_id,
            sensitive,
            app_id,
            ..
        } => {
            assert_eq!(*state, State::ListeningPtt);
            assert_eq!(*utterance_id, Some(42));
            assert!(*sensitive);
            assert!(app_id.is_none());
        }
        _ => panic!("expected state_snapshot"),
    }

    // AT-46: COLD_WARMUP (duration_ms: null) MUST emit transient_cleared BEFORE utterance_completed.
    let notice = Event::redacted(EventWire::TransientNotice {
        code: NoticeCode::ColdWarmup,
        utterance_id: Some(42),
        duration_ms: None,
        output: "eDP-1".into(),
    })
    .unwrap();
    let completed = Event::redacted(EventWire::UtteranceCompleted {
        utterance_id: Some(42),
        outcome: Outcome::PasteDispatched,
        destination: Destination::WindowPaste,
        fallback_used: false,
        fallback_reason: None,
        fallback_chunks: 0,
        total_chunks: 1,
        output: "eDP-1".into(),
        duration_ms: 1200,
    })
    .unwrap();
    broadcaster.publish(&notice).unwrap();
    broadcaster.publish(&completed).unwrap();

    let e1 = sub.next_event().unwrap().unwrap();
    let e2 = sub.next_event().unwrap().unwrap();
    let e3 = sub.next_event().unwrap().unwrap();
    assert!(matches!(
        e1.as_wire(),
        EventWire::TransientNotice {
            code: NoticeCode::ColdWarmup,
            ..
        }
    ));
    assert!(matches!(
        e2.as_wire(),
        EventWire::TransientCleared {
            code: NoticeCode::ColdWarmup,
            utterance_id: 42
        }
    ));
    assert!(matches!(
        e3.as_wire(),
        EventWire::UtteranceCompleted {
            utterance_id: Some(42),
            ..
        }
    ));

    // Dead subscriber dropped without blocking subsequent publishes.
    drop(sub);
    broadcaster.publish(&completed).unwrap();
    assert_eq!(broadcaster.subscriber_count(), 0);

    let _ = fs::remove_dir_all(&dir);
}
