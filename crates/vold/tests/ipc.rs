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

/// Live partial text exists only for socket subscribers: the broadcaster
/// must NOT apply the logging redaction (which clears text) to it, while
/// sensitive state events still lose app_id. Regression: live transcript
/// published empty text because publish() redacted every event.
#[test]
fn events_broadcaster_delivers_partial_text_but_redacts_sensitive_state() {
    let dir = temp_dir("events-partial");
    let sock = dir.join("events.sock");
    let mut broadcaster = EventBroadcaster::bind(&sock).unwrap();
    let mut sub = EventSubscriber::connect(&sock, Duration::from_millis(500)).unwrap();
    assert_eq!(broadcaster.accept_subscribers().unwrap(), 1);
    let _snapshot = sub.next_event().unwrap().unwrap();

    let partial = Event::try_from(EventWire::PartialTranscript {
        utterance_id: 7,
        segment_id: 0,
        text: "hello live world".into(),
        final_segment: false,
    })
    .unwrap();
    broadcaster.publish(&partial).unwrap();
    let got = sub.next_event().unwrap().unwrap();
    match got.as_wire() {
        EventWire::PartialTranscript { text, .. } => assert_eq!(text, "hello live world"),
        _other => panic!("expected partial_transcript"),
    }

    let sensitive_state = Event::redacted(EventWire::StateChanged {
        state: State::ListeningPtt,
        mode: Some(Mode::Ptt),
        utterance_id: Some(7),
        profile: Some("default".into()),
        app_id: Some("org.keepassxc.KeePassXC".into()),
        sensitive: true,
        output: "eDP-1".into(),
    })
    .unwrap();
    broadcaster.publish(&sensitive_state).unwrap();
    let got = sub.next_event().unwrap().unwrap();
    match got.as_wire() {
        EventWire::StateChanged { app_id, .. } => assert!(app_id.is_none()),
        _other => panic!("expected state_changed"),
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_ac3_partial_control_frame_keeps_poll_responsive() {
    use std::io::Write;
    use std::time::Instant;

    let dir = temp_dir("partial-frame");
    let ctl = dir.join("ctl.sock");
    let server = ControlServer::bind(&ctl).unwrap();
    let mut partial = UnixStream::connect(&ctl).unwrap();
    partial.write_all(b"{").unwrap();
    let mut handler = EchoHandler;
    let start = Instant::now();
    let _ = server.poll_once(&mut handler);
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_millis(250));
    drop(partial);
    drop(server);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn test_ac4_trickled_response_respects_total_deadline() {
    use std::io::{Read, Write};
    use std::time::Instant;
    let dir = temp_dir("trickle");
    let ctl = dir.join("ctl.sock");
    let listener = std::os::unix::net::UnixListener::bind(&{
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        ctl.clone()
    })
    .unwrap();
    fs::set_permissions(&ctl, fs::Permissions::from_mode(0o600)).unwrap();
    let worker = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut byte = [0];
        while stream.read_exact(&mut byte).is_ok() && byte[0] != b'\n' {}
        for _ in 0..20 {
            if stream.write_all(b" ").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
    });
    let client = UdsControlClient::with_timeout(ctl, Duration::from_millis(100));
    let request = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
    let start = Instant::now();
    assert!(client.send(&request).is_err());
    let elapsed = start.elapsed();
    worker.join().unwrap();
    let _ = fs::remove_dir_all(dir);
    assert!(elapsed < Duration::from_millis(300));
}

#[test]
fn test_ac4_stalled_connections_leave_healthy_client_responsive() {
    use std::io::{BufRead, BufReader, Write};
    use std::time::Instant;

    let dir = temp_dir("stalled-connections");
    let ctl = dir.join("ctl.sock");
    let server = ControlServer::bind(&ctl).unwrap();
    let mut stalled = UnixStream::connect(&ctl).unwrap();
    stalled.write_all(b"{").unwrap();
    let mut healthy = UnixStream::connect(&ctl).unwrap();
    let request = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
    serde_json::to_writer(&mut healthy, &request).unwrap();
    healthy.write_all(b"\n").unwrap();
    healthy
        .set_read_timeout(Some(Duration::from_millis(250)))
        .unwrap();
    let mut handler = EchoHandler;
    let start = Instant::now();
    for _ in 0..4 {
        let _ = server.poll_once(&mut handler);
        if start.elapsed() >= Duration::from_millis(250) {
            break;
        }
    }
    assert!(start.elapsed() < Duration::from_millis(250));
    let mut response = String::new();
    BufReader::new(healthy).read_line(&mut response).unwrap();
    let response: ControlResponse = serde_json::from_str(&response).unwrap();
    assert!(matches!(
        response.as_wire(),
        ControlResponseWire::Success {
            state: State::Idle,
            ..
        }
    ));
    drop(stalled);
    drop(server);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn test_ac4_idle_event_disconnects_release_capacity() {
    let dir = temp_dir("event-recovery");
    let sock = dir.join("events.sock");
    let mut broadcaster = EventBroadcaster::bind(&sock).unwrap();
    for _ in 0..4 {
        let peers: Vec<_> = (0..16)
            .map(|_| UnixStream::connect(&sock).unwrap())
            .collect();
        assert_eq!(broadcaster.accept_subscribers().unwrap(), 16);
        drop(peers);
    }
    let mut healthy = EventSubscriber::connect(&sock, Duration::from_millis(500)).unwrap();
    assert_eq!(broadcaster.accept_subscribers().unwrap(), 1);
    assert!(healthy.next_event().unwrap().is_some());
    drop(broadcaster);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn test_ac4_overlong_control_frame_is_rejected() {
    use std::io::{BufRead, BufReader, Write};
    use std::time::Instant;
    let dir = temp_dir("overlong");
    let ctl = dir.join("ctl.sock");
    let server = ControlServer::bind(&ctl).unwrap();
    let mut peer = UnixStream::connect(&ctl).unwrap();
    peer.write_all(&vec![b' '; 65_537]).unwrap();
    peer.write_all(b"\n").unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut handler = EchoHandler;
    let start = Instant::now();
    while !server.poll_once(&mut handler).unwrap() && start.elapsed() < Duration::from_millis(250) {
    }
    assert!(start.elapsed() < Duration::from_millis(250));
    let mut reply = String::new();
    BufReader::new(peer).read_line(&mut reply).unwrap();
    let response: ControlResponse = serde_json::from_str(&reply).unwrap();
    assert!(matches!(
        response.as_wire(),
        ControlResponseWire::Error { exit_code: 2, .. }
    ));
    drop(server);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn test_ac4_event_trickle_has_total_deadline() {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::time::Instant;
    let dir = temp_dir("event-trickle");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let sock = dir.join("events.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).unwrap();
    let worker = thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        for _ in 0..20 {
            if peer.write_all(b" ").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
    });
    let mut subscriber = EventSubscriber::connect(&sock, Duration::from_millis(100)).unwrap();
    let start = Instant::now();
    let result = subscriber.next_event();
    let elapsed = start.elapsed();
    drop(subscriber);
    worker.join().unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(
        elapsed < Duration::from_millis(300),
        "assertion failed: event read took {elapsed:?}"
    );
    assert!(!matches!(result, Ok(Some(_))));
}

#[test]
fn test_ac4_event_connect_full_queue_has_deadline() {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    let dir = temp_dir("full-event-queue");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let sock = dir.join("events.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let queued = UnixStream::connect(&sock).unwrap();
    let (tx, rx) = mpsc::channel();
    let worker_sock = sock.clone();
    let worker = thread::spawn(move || {
        let result = EventSubscriber::connect(&worker_sock, Duration::from_millis(100));
        let _ = tx.send(result.is_err());
    });
    let within_deadline = rx.recv_timeout(Duration::from_millis(300));
    drop(listener);
    drop(queued);
    worker.join().unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(
        within_deadline,
        Ok(true),
        "full queue connect must fail within its deadline"
    );
}

#[test]
fn test_ac4_event_cleanup_keeps_descriptor_count_stable() {
    fn fds() -> usize {
        fs::read_dir("/proc/self/fd").unwrap().count()
    }
    let dir = temp_dir("fd-cleanup");
    let sock = dir.join("events.sock");
    let mut broadcaster = EventBroadcaster::bind(&sock).unwrap();
    let event = broadcaster.latest_snapshot().clone();
    let baseline = fds();
    for _ in 0..32 {
        let peer = UnixStream::connect(&sock).unwrap();
        assert_eq!(broadcaster.accept_subscribers().unwrap(), 1);
        drop(peer);
        broadcaster.publish(&event).unwrap();
    }
    assert_eq!(broadcaster.subscriber_count(), 0);
    assert!(fds() <= baseline, "event cleanup retained descriptors");
    let mut healthy = EventSubscriber::connect(&sock, Duration::from_millis(100)).unwrap();
    assert_eq!(broadcaster.accept_subscribers().unwrap(), 1);
    assert!(healthy.next_event().unwrap().is_some());
    drop(healthy);
    drop(broadcaster);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_ac4_control_connect_full_queue_has_deadline() {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    let dir = temp_dir("full-control-queue");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let sock = dir.join("ctl.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    fs::set_permissions(&sock, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let queued = UnixStream::connect(&sock).unwrap();
    let (tx, rx) = mpsc::channel();
    let path = sock.clone();
    let worker = thread::spawn(move || {
        let req = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
        let result = UdsControlClient::with_timeout(path, Duration::from_millis(100)).send(&req);
        tx.send(result.is_err()).unwrap();
    });
    let result = rx.recv_timeout(Duration::from_millis(300));
    drop(listener);
    drop(queued);
    worker.join().unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(result, Ok(true));
}

#[test]
fn test_ac4_control_cleanup_keeps_descriptor_count_stable() {
    use std::io::Write;
    fn fds() -> usize {
        fs::read_dir("/proc/self/fd").unwrap().count()
    }
    let dir = temp_dir("control-fd-cleanup");
    let sock = dir.join("ctl.sock");
    let server = ControlServer::bind(&sock).unwrap();
    let baseline = fds();
    let mut handler = EchoHandler;
    for _ in 0..32 {
        let mut peer = UnixStream::connect(&sock).unwrap();
        peer.write_all(b"{").unwrap();
        let started = std::time::Instant::now();
        let result = server.poll_once(&mut handler);
        assert!(started.elapsed() < Duration::from_millis(250));
        assert!(result.is_ok(), "partial control peer caused a poll error");
        drop(peer);
        assert!(
            server.poll_once(&mut handler).is_ok(),
            "closed peer cleanup failed"
        );
    }
    assert!(fds() <= baseline, "control cleanup retained descriptors");
    let mut peer = UnixStream::connect(&sock).unwrap();
    peer.write_all(b"{\"cmd\":\"status\"}\n").unwrap();
    assert!(server.poll_once(&mut handler).unwrap());
    drop(peer);
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_ac4_stalled_control_writer_does_not_block_healthy_client() {
    use std::io::{BufRead, BufReader, Write};
    struct LargeReply;
    impl ControlHandler for LargeReply {
        fn handle_request(&mut self, request: ControlRequest) -> ControlResponse {
            let data = if matches!(request.as_wire(), ControlRequestWire::Status {}) {
                Some(serde_json::json!({"padding": "x".repeat(2_000_000)}))
            } else {
                None
            };
            ControlResponse::try_from(ControlResponseWire::Success {
                ok: true,
                state: State::Idle,
                utterance_id: None,
                data,
            })
            .unwrap()
        }
    }
    use std::os::fd::AsRawFd;
    fn queued(peer: &UnixStream) -> i32 {
        let mut n = 0;
        assert_eq!(
            unsafe { libc::ioctl(peer.as_raw_fd(), libc::FIONREAD, &mut n) },
            0
        );
        n
    }
    let dir = temp_dir("control-write-stall");
    let server = ControlServer::bind(&dir.join("ctl.sock")).unwrap();
    let mut stalled = UnixStream::connect(server.path()).unwrap();
    stalled.write_all(b"{\"cmd\":\"status\"}\n").unwrap();
    let mut handler = LargeReply;
    assert!(server.poll_once(&mut handler).unwrap());
    for _ in 0..512 {
        server.poll_once(&mut handler).unwrap();
    }
    let n = queued(&stalled);
    assert!(n > 0 && n < 2_000_000);
    for _ in 0..16 {
        server.poll_once(&mut handler).unwrap();
    }
    assert_eq!(queued(&stalled), n, "writer did not stall");
    let mut healthy = UnixStream::connect(server.path()).unwrap();
    healthy
        .set_read_timeout(Some(Duration::from_millis(250)))
        .unwrap();
    healthy.write_all(b"{\"cmd\":\"cancel\"}\n").unwrap();
    assert!(server.poll_once(&mut handler).unwrap());
    let mut line = String::new();
    BufReader::new(healthy).read_line(&mut line).unwrap();
    let response: ControlResponse = serde_json::from_str(&line).unwrap();
    assert!(matches!(
        response.as_wire(),
        ControlResponseWire::Success { ok: true, .. }
    ));
    drop(stalled);
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_ac4_stalled_event_writer_is_removed_and_healthy_client_recovers() {
    use std::os::fd::AsRawFd;
    let dir = temp_dir("event-write-stall");
    let sock = dir.join("events.sock");
    let mut server = EventBroadcaster::bind(&sock).unwrap();
    let stalled = UnixStream::connect(&sock).unwrap();
    let small: libc::c_int = 4096;
    assert_eq!(
        unsafe {
            libc::setsockopt(
                stalled.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                (&small as *const libc::c_int).cast(),
                std::mem::size_of_val(&small) as libc::socklen_t,
            )
        },
        0
    );
    assert_eq!(server.accept_subscribers().unwrap(), 1);
    let event = Event::redacted(EventWire::StateChanged {
        state: State::Idle,
        mode: None,
        utterance_id: None,
        profile: None,
        app_id: None,
        sensitive: false,
        output: "x".repeat(8000),
    })
    .unwrap();
    for _ in 0..1000 {
        server.publish(&event).unwrap();
        if server.subscriber_count() == 0 {
            break;
        }
    }
    assert_eq!(
        server.subscriber_count(),
        0,
        "subscriber was not dropped on blocked write"
    );
    let mut healthy = EventSubscriber::connect(&sock, Duration::from_millis(250)).unwrap();
    assert_eq!(server.accept_subscribers().unwrap(), 1);
    assert!(healthy.next_event().unwrap().is_some());
    drop(healthy);
    drop(stalled);
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}
