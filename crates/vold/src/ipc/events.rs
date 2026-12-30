//! NDJSON event socket broadcaster and subscriber (`events.sock`, SRS §8.3, `R4`).
use super::{
    bind_private_socket, verify_private_socket, EventSink, IpcError, MAX_NDJSON_LINE_BYTES,
};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vold_contract::{Event, EventWire, NoticeCode, State, WORKER_NOTICE_ID};

fn default_idle_snapshot() -> Event {
    Event::redacted(EventWire::StateSnapshot {
        state: State::Idle,
        mode: None,
        utterance_id: None,
        profile: None,
        app_id: None,
        sensitive: false,
        output: String::new(),
    })
    .expect("valid idle snapshot")
}

fn to_snapshot_event(wire: &EventWire) -> Option<Event> {
    match wire {
        EventWire::StateSnapshot { .. } => Event::redacted(wire.clone()).ok(),
        EventWire::StateChanged {
            state,
            mode,
            utterance_id,
            profile,
            app_id,
            sensitive,
            output,
        } => Event::redacted(EventWire::StateSnapshot {
            state: *state,
            mode: *mode,
            utterance_id: *utterance_id,
            profile: profile.clone(),
            app_id: app_id.clone(),
            sensitive: *sensitive,
            output: output.clone(),
        })
        .ok(),
        _ => None,
    }
}

pub struct EventBroadcaster {
    path: PathBuf,
    listener: UnixListener,
    subscribers: Vec<UnixStream>,
    latest_snapshot: Event,
    worker_warmup: Option<Vec<u8>>,
    open_notices: Vec<(NoticeCode, u64)>,
}

impl EventBroadcaster {
    pub fn bind(path: &Path) -> Result<Self, IpcError> {
        let listener = bind_private_socket(path)?;
        listener
            .set_nonblocking(true)
            .map_err(|e| IpcError::Io(e.kind().to_string()))?;
        Ok(Self {
            path: path.to_path_buf(),
            listener,
            subscribers: Vec::new(),
            latest_snapshot: default_idle_snapshot(),
            worker_warmup: None,
            open_notices: Vec::new(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    pub fn latest_snapshot(&self) -> &Event {
        &self.latest_snapshot
    }

    /// Accept all waiting subscribers and immediately send each a redacted `state_snapshot`.
    pub fn accept_subscribers(&mut self) -> Result<usize, IpcError> {
        self.accept_with_limits(16, 64)
    }

    fn accept_with_limits(&mut self, per_turn: usize, capacity: usize) -> Result<usize, IpcError> {
        // Subscribers are receive-only. Reap closed peers even while idle.
        self.subscribers.retain(|stream| {
            use std::os::fd::AsRawFd;
            let mut byte = 0u8;
            let result = unsafe {
                libc::recv(
                    stream.as_raw_fd(),
                    (&mut byte as *mut u8).cast(),
                    1,
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                )
            };
            result < 0 && std::io::Error::last_os_error().kind() == ErrorKind::WouldBlock
        });
        let mut accepted = 0;
        let snapshot_bytes = encode_event(&self.latest_snapshot)?;
        for _ in 0..per_turn {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    if self.subscribers.len() >= capacity || stream.set_nonblocking(true).is_err() {
                        continue;
                    }
                    stream
                        .set_write_timeout(Some(Duration::from_millis(50)))
                        .ok();
                    // Replay only the persistent, already redacted worker notice.
                    // Timed and utterance notices belong to the original connection.
                    if stream.write_all(&snapshot_bytes).is_ok()
                        && self
                            .worker_warmup
                            .as_ref()
                            .is_none_or(|bytes| stream.write_all(bytes).is_ok())
                    {
                        let _ = stream.flush();
                        self.subscribers.push(stream);
                        accepted += 1;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(IpcError::Io(e.kind().to_string())),
            }
        }
        Ok(accepted)
    }

    fn broadcast_raw(&mut self, bytes: &[u8]) {
        self.subscribers
            .retain_mut(|stream| match stream.write_all(bytes) {
                Ok(()) => {
                    let _ = stream.flush();
                    true
                }
                Err(_) => false,
            });
    }
}

impl EventSink for EventBroadcaster {
    fn publish(&mut self, event: &Event) -> Result<(), IpcError> {
        // Defense-in-depth redaction (`R4`, §8.3): sensitive events never expose app_id.
        // Partial transcripts are the exception: their text exists only for
        // these live socket subscribers (display-only, §8); redacted forms
        // are for logging/replay/persistence, which never see live text.
        let safe = match event.as_wire() {
            EventWire::PartialTranscript { .. } => event.clone(),
            _ => {
                Event::redacted(event.as_wire().clone()).map_err(|_| IpcError::MalformedMessage)?
            }
        };

        let bytes = encode_event(&safe)?;
        let snapshot = to_snapshot_event(safe.as_wire());
        if let Some(snapshot) = &snapshot {
            encode_event(snapshot)?;
        }

        // SRS §8.3 / AT-46: clear every open notice for an utterance BEFORE `utterance_completed`.
        if let EventWire::UtteranceCompleted {
            utterance_id: Some(uid),
            ..
        } = safe.as_wire()
        {
            let to_clear: Vec<NoticeCode> = self
                .open_notices
                .iter()
                .filter(|(_, id)| id == uid)
                .map(|(code, _)| *code)
                .collect();
            self.open_notices.retain(|(_, id)| id != uid);
            for code in to_clear {
                let cleared = Event::redacted(EventWire::TransientCleared {
                    code,
                    utterance_id: *uid,
                })
                .map_err(|_| IpcError::MalformedMessage)?;
                let cleared_bytes = encode_event(&cleared)?;
                self.broadcast_raw(&cleared_bytes);
            }
        }

        match safe.as_wire() {
            EventWire::TransientNotice {
                code,
                utterance_id: Some(uid),
                duration_ms: None,
                ..
            } => {
                if (*code, *uid) == (NoticeCode::ColdWarmup, WORKER_NOTICE_ID) {
                    self.worker_warmup = Some(bytes.clone());
                }
                if !self.open_notices.contains(&(*code, *uid)) {
                    self.open_notices.push((*code, *uid));
                }
            }
            EventWire::TransientCleared { code, utterance_id } => {
                if (*code, *utterance_id) == (NoticeCode::ColdWarmup, WORKER_NOTICE_ID) {
                    self.worker_warmup = None;
                }
                self.open_notices
                    .retain(|(c, id)| !(*c == *code && *id == *utterance_id));
            }
            _ => {}
        }

        if let Some(snapshot) = snapshot {
            self.latest_snapshot = snapshot;
        }

        self.broadcast_raw(&bytes);
        Ok(())
    }
}

fn encode_event(event: &Event) -> Result<Vec<u8>, IpcError> {
    let mut bytes =
        serde_json::to_vec(event).map_err(|_| IpcError::Io("event serialization failed".into()))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_NDJSON_LINE_BYTES {
        return Err(IpcError::MalformedMessage);
    }
    Ok(bytes)
}

/// Client reader for `events.sock` verifying socket privacy before connecting.
pub struct EventSubscriber {
    stream: UnixStream,
    timeout: Duration,
    poisoned: bool,
}

impl EventSubscriber {
    pub fn connect(path: &Path, read_timeout: Duration) -> Result<Self, IpcError> {
        verify_private_socket(path)?;
        let stream = crate::client::uds::connect_bounded(path, Instant::now() + read_timeout)
            .map_err(|e| IpcError::Io(e.to_string()))?;
        Ok(Self {
            stream,
            timeout: read_timeout,
            poisoned: false,
        })
    }

    pub fn next_event(&mut self) -> Result<Option<Event>, IpcError> {
        if self.poisoned {
            return Err(IpcError::Disconnected);
        }
        let deadline = Instant::now() + self.timeout;
        let mut buf = Vec::new();
        loop {
            if crate::client::uds::wait_ready(&self.stream, libc::POLLIN, deadline).is_err() {
                if !buf.is_empty() {
                    self.poisoned = true;
                }
                return Ok(None);
            }
            let mut byte = [0u8; 1];
            match self.stream.read(&mut byte) {
                Ok(0) => {
                    self.poisoned = true;
                    return Err(IpcError::Disconnected);
                }
                Ok(_) => {
                    buf.push(byte[0]);
                    if buf.len() > MAX_NDJSON_LINE_BYTES {
                        self.poisoned = true;
                        return Err(IpcError::MalformedMessage);
                    }
                    if byte[0] == b'\n' {
                        return serde_json::from_slice::<Event>(&buf)
                            .map(Some)
                            .map_err(|_| IpcError::MalformedMessage);
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => (),
                Err(e) => {
                    self.poisoned = true;
                    return Err(IpcError::Io(e.kind().to_string()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn startup_warmup_replays_after_snapshot_until_explicit_clear() {
        let dir = std::env::temp_dir().join(format!("vold-event-warm-{}", std::process::id()));
        let path = dir.join("events.sock");
        let mut server = EventBroadcaster::bind(&path).unwrap();
        let notice = Event::redacted(EventWire::TransientNotice {
            code: NoticeCode::ColdWarmup,
            utterance_id: Some(0),
            duration_ms: None,
            output: "first".into(),
        })
        .unwrap();
        server.publish(&notice).unwrap();
        let connect = |server: &mut EventBroadcaster| {
            let mut client = EventSubscriber::connect(&path, Duration::from_millis(100)).unwrap();
            assert_eq!(server.accept_subscribers().unwrap(), 1);
            assert!(matches!(
                client.next_event().unwrap().unwrap().as_wire(),
                EventWire::StateSnapshot { .. }
            ));
            client
        };
        let mut client = connect(&mut server);
        assert!(matches!(
            client.next_event().unwrap().as_ref().map(Event::as_wire),
            Some(EventWire::TransientNotice {
                utterance_id: Some(0),
                ..
            })
        ));
        server
            .publish(
                &Event::redacted(EventWire::TransientCleared {
                    code: NoticeCode::ColdWarmup,
                    utterance_id: 0,
                })
                .unwrap(),
            )
            .unwrap();
        assert!(matches!(
            client.next_event().unwrap().unwrap().as_wire(),
            EventWire::TransientCleared {
                utterance_id: 0,
                ..
            }
        ));
        assert!(connect(&mut server).next_event().unwrap().is_none());
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oversized_event_preserves_snapshot_for_later_subscriber() {
        let dir = std::env::temp_dir().join(format!("vold-event-oversize-{}", std::process::id()));
        let path = dir.join("events.sock");
        let mut server = EventBroadcaster::bind(&path).unwrap();
        let original = encode_event(server.latest_snapshot()).unwrap();
        let event = Event::redacted(EventWire::StateChanged {
            state: State::Idle,
            mode: None,
            utterance_id: None,
            profile: None,
            app_id: None,
            sensitive: false,
            output: "x".repeat(MAX_NDJSON_LINE_BYTES),
        })
        .unwrap();
        assert!(server.publish(&event).is_err());
        let mut client = UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        assert_eq!(server.accept_subscribers().unwrap(), 1);
        let mut received = vec![0; original.len()];
        client.read_exact(&mut received).unwrap();
        assert_eq!(received, original);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn subscriber_admission_enforces_turn_and_capacity_boundaries() {
        let dir = std::env::temp_dir().join(format!("vold-event-limits-{}", std::process::id()));
        let path = dir.join("events.sock");
        let mut server = EventBroadcaster::bind(&path).unwrap();
        let mut clients = Vec::new();
        clients.push(UnixStream::connect(&path).unwrap());
        assert_eq!(server.accept_with_limits(2, 3).unwrap(), 1);
        for _ in 0..3 {
            clients.push(UnixStream::connect(&path).unwrap());
        }
        assert_eq!(server.accept_with_limits(2, 4).unwrap(), 2);
        assert_eq!(server.subscriber_count(), 3);
        assert_eq!(server.accept_with_limits(2, 3).unwrap(), 0);
        assert_eq!(server.subscriber_count(), 3);
        drop(clients);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn subscriber_accepts_boundary_and_rejects_oversized_frame() {
        for extra in 0..=1 {
            let (mut writer, reader) = UnixStream::pair().unwrap();
            reader.set_nonblocking(true).unwrap();
            let event = Event::redacted(EventWire::AudioLevel {
                utterance_id: 1,
                rms: 0.5,
            })
            .unwrap();
            let mut frame = serde_json::to_vec(&event).unwrap();
            frame.resize(MAX_NDJSON_LINE_BYTES - 1 + extra, b' ');
            frame.push(b'\n');
            let worker = thread::spawn(move || {
                let _ = writer.write_all(&frame);
            });
            let mut subscriber = EventSubscriber {
                stream: reader,
                timeout: Duration::from_secs(2),
                poisoned: false,
            };
            let result = subscriber.next_event();
            if extra == 0 {
                assert!(matches!(result, Ok(Some(_))));
            } else {
                assert!(matches!(result, Err(IpcError::MalformedMessage)));
            }
            worker.join().unwrap();
        }
    }

    #[test]
    fn trickled_frame_expires_without_resuming() {
        let dir = std::env::temp_dir().join(format!("vold-event-trickle-{}", std::process::id()));
        let path = dir.join("events.sock");
        let listener = bind_private_socket(&path).unwrap();
        let writer = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            for _ in 0..20 {
                if peer.write_all(b" ").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
        });
        let mut subscriber = EventSubscriber::connect(&path, Duration::from_millis(100)).unwrap();
        let started = Instant::now();
        assert!(subscriber.next_event().is_ok());
        assert!(started.elapsed() < Duration::from_millis(300));
        assert!(subscriber.next_event().is_err());
        drop(subscriber);
        writer.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn timed_out_partial_event_cannot_accept_a_later_valid_suffix() {
        let (mut writer, reader) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut subscriber = EventSubscriber {
            stream: reader,
            timeout: Duration::from_millis(10),
            poisoned: false,
        };
        writer.write_all(b"{").unwrap();
        assert!(matches!(subscriber.next_event(), Ok(None)));
        writer
            .write_all(&encode_event(&default_idle_snapshot()).unwrap())
            .unwrap();
        assert!(matches!(
            subscriber.next_event(),
            Err(IpcError::Disconnected)
        ));
    }

    #[test]
    fn blocked_subscriber_is_removed_and_next_subscriber_succeeds() {
        let dir = std::env::temp_dir().join(format!("vold-event-blocked-{}", std::process::id()));
        let path = dir.join("events.sock");
        let mut server = EventBroadcaster::bind(&path).unwrap();
        let _stalled = UnixStream::connect(&path).unwrap();
        assert_eq!(server.accept_subscribers().unwrap(), 1);
        loop {
            match server.subscribers[0].write(&[0; 4096]) {
                Ok(n) => assert!(n > 0),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
        server.broadcast_raw(b"x");
        assert_eq!(server.subscriber_count(), 0);
        let mut healthy = UnixStream::connect(&path).unwrap();
        healthy
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        assert_eq!(server.accept_subscribers().unwrap(), 1);
        let mut received = [0; 4096];
        assert!(healthy.read(&mut received).unwrap() > 0);
        drop(server);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
