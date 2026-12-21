//! NDJSON control socket server (`ctl.sock`, SRS §8.1).
use super::{bind_private_socket, ControlHandler, IpcError, MAX_NDJSON_LINE_BYTES};
use std::cell::RefCell;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vold_contract::{ControlRequest, ControlResponse, ControlResponseWire};

pub struct ControlServer {
    path: PathBuf,
    listener: UnixListener,
    peers: RefCell<Vec<Peer>>,
    max_peers: usize,
    accepts_per_turn: usize,
}

impl ControlServer {
    pub fn bind(path: &Path) -> Result<Self, IpcError> {
        let listener = bind_private_socket(path)?;
        listener
            .set_nonblocking(true)
            .map_err(|e| IpcError::Io(e.kind().to_string()))?;
        Ok(Self {
            path: path.to_path_buf(),
            listener,
            peers: RefCell::new(Vec::new()),
            max_peers: 64,
            accepts_per_turn: 16,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Process at most one pending control request without blocking.
    pub fn poll_once<H: ControlHandler>(&self, handler: &mut H) -> Result<bool, IpcError> {
        let mut peers = self.peers.borrow_mut();
        for _ in 0..self.accepts_per_turn {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if peers.len() >= self.max_peers {
                        peers.remove(0);
                    }
                    if stream.set_nonblocking(true).is_ok() {
                        peers.push(Peer {
                            stream,
                            input: Vec::new(),
                            output: Vec::new(),
                            sent: 0,
                            deadline: Instant::now() + Duration::from_millis(500),
                        });
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(IpcError::Io(e.kind().to_string())),
            }
        }
        let mut handled = false;
        peers.retain_mut(|peer| {
            if Instant::now() >= peer.deadline {
                return false;
            }
            if peer.output.is_empty() && !handled {
                let mut chunk = [0u8; 4096];
                loop {
                    match peer.stream.read(&mut chunk) {
                        Ok(0) => return false,
                        Ok(n) => {
                            peer.input.extend_from_slice(&chunk[..n]);
                            let complete = peer.input.iter().position(|b| *b == b'\n');
                            if complete.is_some() || peer.input.len() > MAX_NDJSON_LINE_BYTES {
                                let response =
                                    if complete.is_some_and(|n| n + 1 <= MAX_NDJSON_LINE_BYTES) {
                                        serde_json::from_slice::<ControlRequest>(
                                            &peer.input[..=complete.unwrap()],
                                        )
                                        .map(|req| handler.handle_request(req))
                                        .unwrap_or_else(|_| invalid_request_response())
                                    } else {
                                        invalid_request_response()
                                    };
                                let Ok(mut bytes) = serde_json::to_vec(&response) else {
                                    return false;
                                };
                                bytes.push(b'\n');
                                peer.output = bytes;
                                handled = true;
                                break;
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => return false,
                    }
                }
            }
            if !peer.output.is_empty() {
                let end = (peer.sent + 4096).min(peer.output.len());
                match peer.stream.write(&peer.output[peer.sent..end]) {
                    Ok(0) => return false,
                    Ok(n) => peer.sent += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                    Err(_) => return false,
                }
                if peer.sent == peer.output.len() {
                    return false;
                }
            }
            true
        });
        Ok(handled)
    }
}

struct Peer {
    stream: UnixStream,
    input: Vec<u8>,
    output: Vec<u8>,
    sent: usize,
    deadline: Instant,
}

fn invalid_request_response() -> ControlResponse {
    ControlResponse::try_from(ControlResponseWire::Error {
        ok: false,
        code: "INVALID_REQUEST".into(),
        exit_code: 2,
        message: "malformed control request".into(),
    })
    .expect("valid error response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use vold_contract::{ControlRequestWire, State};

    struct CountingHandler(usize);
    impl ControlHandler for CountingHandler {
        fn handle_request(&mut self, _: ControlRequest) -> ControlResponse {
            self.0 += 1;
            ControlResponse::try_from(ControlResponseWire::Success {
                ok: true,
                state: State::Idle,
                utterance_id: None,
                data: None,
            })
            .unwrap()
        }
    }

    #[test]
    fn incomplete_large_frames_yield_to_healthy_client() {
        for count in [1, 3] {
            let dir = std::env::temp_dir()
                .join(format!("vold-incomplete-{}-{count}", std::process::id()));
            let path = dir.join("ctl.sock");
            let server = ControlServer::bind(&path).unwrap();
            let mut stalled = Vec::new();
            for _ in 0..count {
                let mut client = UnixStream::connect(&path).unwrap();
                client.write_all(&vec![b' '; 4097]).unwrap();
                stalled.push(client);
            }
            let mut healthy = UnixStream::connect(&path).unwrap();
            healthy
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let request = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
            let mut frame = serde_json::to_vec(&request).unwrap();
            frame.push(b'\n');
            healthy.write_all(&frame).unwrap();
            let mut handler = CountingHandler(0);
            let start = Instant::now();
            assert!(server.poll_once(&mut handler).unwrap());
            assert!(start.elapsed() < Duration::from_millis(250));
            assert_eq!(handler.0, 1);
            let mut response = Vec::new();
            healthy.read_to_end(&mut response).unwrap();
            assert!(matches!(
                serde_json::from_slice::<ControlResponse>(&response)
                    .unwrap()
                    .as_wire(),
                ControlResponseWire::Success { .. }
            ));
            drop(stalled);
            drop(server);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn dispatches_only_one_request_per_poll() {
        let dir =
            std::env::temp_dir().join(format!("vold-control-dispatch-{}", std::process::id()));
        let path = dir.join("ctl.sock");
        let server = ControlServer::bind(&path).unwrap();
        let mut a = UnixStream::connect(&path).unwrap();
        let mut b = UnixStream::connect(&path).unwrap();
        let request = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
        let mut frame = serde_json::to_vec(&request).unwrap();
        frame.push(b'\n');
        a.write_all(&frame).unwrap();
        b.write_all(&frame).unwrap();
        let mut handler = CountingHandler(0);
        assert!(server.poll_once(&mut handler).unwrap());
        assert_eq!(handler.0, 1);
        assert!(server.poll_once(&mut handler).unwrap());
        assert_eq!(handler.0, 2);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn padded_valid_request_at_limit_and_one_byte_beyond() {
        let dir = std::env::temp_dir().join(format!(
            "vold-control-frame-boundary-{}",
            std::process::id()
        ));
        let path = dir.join("ctl.sock");
        let server = ControlServer::bind(&path).unwrap();
        let request = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
        let json = serde_json::to_vec(&request).unwrap();
        let mut handler = CountingHandler(0);
        for extra in [0, 1] {
            let mut client = UnixStream::connect(&path).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut frame = json.clone();
            frame.resize(MAX_NDJSON_LINE_BYTES - 1 + extra, b' ');
            frame.push(b'\n');
            client.write_all(&frame).unwrap();
            for _ in 0..(MAX_NDJSON_LINE_BYTES / 4096 + 3) {
                if server.poll_once(&mut handler).unwrap() {
                    break;
                }
            }
            let mut response = Vec::new();
            client.read_to_end(&mut response).unwrap();
            let wire: ControlResponse = serde_json::from_slice(&response).unwrap();
            assert_eq!(
                matches!(wire.as_wire(), ControlResponseWire::Success { .. }),
                extra == 0
            );
            assert_eq!(handler.0, 1);
        }
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn admission_budget_limits_each_poll_without_eviction() {
        let dir = std::env::temp_dir().join(format!("vold-control-budget-{}", std::process::id()));
        let path = dir.join("ctl.sock");
        let mut server = ControlServer::bind(&path).unwrap();
        server.max_peers = 4;
        server.accepts_per_turn = 2;
        let clients: Vec<_> = (0..3)
            .map(|_| UnixStream::connect(&path).unwrap())
            .collect();
        let mut handler = CountingHandler(0);
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow().len(), 2);
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow().len(), 3);
        drop(clients);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn admission_limits_use_configured_capacity_and_per_turn_budget() {
        let dir =
            std::env::temp_dir().join(format!("vold-control-admission-{}", std::process::id()));
        let path = dir.join("ctl.sock");
        let mut server = ControlServer::bind(&path).unwrap();
        server.max_peers = 3;
        server.accepts_per_turn = 2;
        let mut handler = CountingHandler(0);
        let mut clients = Vec::new();
        clients.push(UnixStream::connect(&path).unwrap());
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow().len(), 1); // below both limits
        clients.push(UnixStream::connect(&path).unwrap());
        clients.push(UnixStream::connect(&path).unwrap());
        clients.push(UnixStream::connect(&path).unwrap());
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow().len(), 3); // exactly two accepted this turn
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow().len(), 3); // excess evicts oldest
        clients[0]
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut byte = [0];
        assert_eq!(clients[0].read(&mut byte).unwrap(), 0);
        drop(clients);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn partial_frame_is_discarded_when_original_deadline_expires() {
        let dir = std::env::temp_dir().join(format!("vold-control-expiry-{}", std::process::id()));
        let path = dir.join("ctl.sock");
        let server = ControlServer::bind(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        client.write_all(b"{").unwrap();
        let mut handler = CountingHandler(0);
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow()[0].input, b"{");
        let deadline = server.peers.borrow()[0].deadline;
        client.write_all(b" ").unwrap();
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow()[0].deadline, deadline);
        server.peers.borrow_mut()[0].deadline = Instant::now() - Duration::from_secs(1);
        server.poll_once(&mut handler).unwrap();
        assert!(server.peers.borrow().is_empty());
        assert_eq!(handler.0, 0);
        drop(client);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn blocked_response_is_dropped_and_next_client_succeeds() {
        let dir = std::env::temp_dir().join(format!("vold-control-blocked-{}", std::process::id()));
        let path = dir.join("ctl.sock");
        let server = ControlServer::bind(&path).unwrap();
        let _stalled = UnixStream::connect(&path).unwrap();
        let mut handler = CountingHandler(0);
        server.poll_once(&mut handler).unwrap();
        {
            let mut peers = server.peers.borrow_mut();
            let peer = &mut peers[0];
            loop {
                match peer.stream.write(&[0; 4096]) {
                    Ok(n) => assert!(n > 0),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                }
            }
            peer.output = vec![b'x'];
        }
        server.poll_once(&mut handler).unwrap();
        assert_eq!(server.peers.borrow()[0].sent, 0);
        server.peers.borrow_mut()[0].deadline = Instant::now() - Duration::from_secs(1);
        server.poll_once(&mut handler).unwrap();
        assert!(server.peers.borrow().is_empty());
        let mut healthy = UnixStream::connect(&path).unwrap();
        let request = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
        healthy
            .write_all(&serde_json::to_vec(&request).unwrap())
            .unwrap();
        healthy.write_all(b"\n").unwrap();
        assert!(server.poll_once(&mut handler).unwrap());
        assert_eq!(handler.0, 1);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn status_and_cancel_remain_responsive_with_blocked_reader() {
        let dir =
            std::env::temp_dir().join(format!("vold-control-responsive-{}", std::process::id()));
        let path = dir.join("ctl.sock");
        let server = ControlServer::bind(&path).unwrap();
        let _stalled = UnixStream::connect(&path).unwrap();
        let mut handler = CountingHandler(0);
        server.poll_once(&mut handler).unwrap();
        {
            let mut peers = server.peers.borrow_mut();
            let peer = &mut peers[0];
            loop {
                match peer.stream.write(&[0; 4096]) {
                    Ok(n) => assert!(n > 0),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                }
            }
            peer.output = vec![b'x'];
        }
        for wire in [ControlRequestWire::Status {}, ControlRequestWire::Cancel {}] {
            let mut client = UnixStream::connect(&path).unwrap();
            client
                .set_read_timeout(Some(Duration::from_millis(250)))
                .unwrap();
            let request = ControlRequest::try_from(wire).unwrap();
            let mut frame = serde_json::to_vec(&request).unwrap();
            frame.push(b'\n');
            client.write_all(&frame).unwrap();
            let started = Instant::now();
            assert!(server.poll_once(&mut handler).unwrap());
            let mut response = Vec::new();
            client.read_to_end(&mut response).unwrap();
            assert!(started.elapsed() < Duration::from_millis(250));
            assert!(serde_json::from_slice::<ControlResponse>(&response).is_ok());
        }
        assert_eq!(handler.0, 2);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
