//! NDJSON event socket broadcaster and subscriber (`events.sock`, SRS §8.3, `R4`).
use super::{
    bind_private_socket, verify_private_socket, EventSink, IpcError, MAX_NDJSON_LINE_BYTES,
};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;
use vold_contract::{Event, EventWire, NoticeCode, State};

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
        let mut accepted = 0;
        let snapshot_bytes = encode_event(&self.latest_snapshot)?;
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(true).ok();
                    stream
                        .set_write_timeout(Some(Duration::from_millis(50)))
                        .ok();
                    if stream.write_all(&snapshot_bytes).is_ok() {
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
        let safe =
            Event::redacted(event.as_wire().clone()).map_err(|_| IpcError::MalformedMessage)?;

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
                if !self.open_notices.contains(&(*code, *uid)) {
                    self.open_notices.push((*code, *uid));
                }
            }
            EventWire::TransientCleared { code, utterance_id } => {
                self.open_notices
                    .retain(|(c, id)| !(*c == *code && *id == *utterance_id));
            }
            _ => {}
        }

        if let Some(snapshot) = to_snapshot_event(safe.as_wire()) {
            self.latest_snapshot = snapshot;
        }

        let bytes = encode_event(&safe)?;
        self.broadcast_raw(&bytes);
        Ok(())
    }
}

fn encode_event(event: &Event) -> Result<Vec<u8>, IpcError> {
    let mut bytes =
        serde_json::to_vec(event).map_err(|_| IpcError::Io("event serialization failed".into()))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Client reader for `events.sock` verifying socket privacy before connecting.
pub struct EventSubscriber {
    reader: BufReader<UnixStream>,
}

impl EventSubscriber {
    pub fn connect(path: &Path, read_timeout: Duration) -> Result<Self, IpcError> {
        verify_private_socket(path)?;
        let stream = UnixStream::connect(path).map_err(|e| IpcError::Io(e.kind().to_string()))?;
        stream
            .set_read_timeout(Some(read_timeout))
            .map_err(|e| IpcError::Io(e.kind().to_string()))?;
        Ok(Self {
            reader: BufReader::new(stream),
        })
    }

    pub fn next_event(&mut self) -> Result<Option<Event>, IpcError> {
        let mut buf = Vec::new();
        match (&mut self.reader)
            .take((MAX_NDJSON_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut buf)
        {
            Ok(0) => Err(IpcError::Disconnected),
            Ok(n) if n > MAX_NDJSON_LINE_BYTES || buf.last() != Some(&b'\n') => {
                Err(IpcError::MalformedMessage)
            }
            Ok(_) => {
                let event = serde_json::from_slice::<Event>(&buf)
                    .map_err(|_| IpcError::MalformedMessage)?;
                Ok(Some(event))
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(IpcError::Io(e.kind().to_string())),
        }
    }
}
