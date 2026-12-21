//! Unix domain socket control client (`ctl.sock`, SRS §8.1, `R5`).
use super::{ClientError, ControlClient};
use crate::ipc::{verify_private_socket, IpcError, MAX_NDJSON_LINE_BYTES};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vold_contract::{ControlRequest, ControlResponse, ControlResponseWire, ExitCode};

pub struct UdsControlClient {
    socket_path: PathBuf,
    timeout: Duration,
}

impl UdsControlClient {
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            timeout: Duration::from_secs(5),
        }
    }

    pub fn with_timeout(socket_path: PathBuf, timeout: Duration) -> Self {
        Self {
            socket_path,
            timeout,
        }
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

impl ControlClient for UdsControlClient {
    fn send(&self, request: &ControlRequest) -> Result<ControlResponse, ClientError> {
        if !self.socket_path.exists() {
            return Err(ClientError::DaemonOffline);
        }
        verify_private_socket(&self.socket_path).map_err(|err| match err {
            IpcError::UnsafePermissions => ClientError::UnsafeSocket,
            IpcError::Io(msg) => ClientError::Io(msg),
            _ => ClientError::UnsafeSocket,
        })?;

        let deadline = Instant::now() + self.timeout;
        let mut stream = connect_bounded(&self.socket_path, deadline)?;
        let mut encoded = serde_json::to_vec(request)
            .map_err(|_| ClientError::Io("request serialization failed".into()))?;
        encoded.push(b'\n');
        if encoded.len() > MAX_NDJSON_LINE_BYTES {
            return Err(ClientError::Io("request too large".into()));
        }
        write_bounded(
            &encoded,
            || wait_ready(&stream, libc::POLLOUT, deadline),
            |bytes| (&stream).write(bytes),
        )?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            wait_ready(&stream, libc::POLLIN, deadline)?;
            match stream.read(&mut chunk) {
                Ok(0) => return Err(ClientError::DaemonOffline),
                Ok(n) => {
                    let end = chunk[..n].iter().position(|b| *b == b'\n');
                    buf.extend_from_slice(&chunk[..end.map_or(n, |i| i + 1)]);
                    if buf.len() > MAX_NDJSON_LINE_BYTES {
                        return Err(ClientError::MalformedResponse);
                    }
                    if end.is_some() {
                        break;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => (),
                Err(e) => return Err(ClientError::Io(e.kind().to_string())),
            }
        }
        serde_json::from_slice::<ControlResponse>(&buf).map_err(|_| ClientError::MalformedResponse)
    }
}

fn write_bounded(
    encoded: &[u8],
    mut ready: impl FnMut() -> Result<(), ClientError>,
    mut write: impl FnMut(&[u8]) -> std::io::Result<usize>,
) -> Result<(), ClientError> {
    let mut sent = 0;
    while sent < encoded.len() {
        ready()?;
        match write(&encoded[sent..]) {
            Ok(0) => return Err(ClientError::DaemonOffline),
            Ok(n) => sent += n,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => (),
            Err(e) => return Err(ClientError::Io(e.kind().to_string())),
        }
    }
    Ok(())
}

pub(crate) fn wait_ready(
    stream: &UnixStream,
    events: libc::c_short,
    deadline: Instant,
) -> Result<(), ClientError> {
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| ClientError::Io("timed out".into()))?;
        let mut fd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events,
            revents: 0,
        };
        let ms = remaining
            .as_millis()
            .saturating_add(1)
            .min(i32::MAX as u128) as i32;
        let result = unsafe { libc::poll(&mut fd, 1, ms) };
        if result > 0 {
            return Ok(());
        }
        if result == 0 {
            return Err(ClientError::Io("timed out".into()));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(ClientError::Io(error.kind().to_string()));
        }
    }
}

pub(crate) fn connect_bounded(path: &Path, deadline: Instant) -> Result<UnixStream, ClientError> {
    let bytes = path.as_os_str().as_bytes();
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
        return Err(ClientError::UnsafeSocket);
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, src) in addr.sun_path.iter_mut().zip(bytes) {
        *dst = *src as libc::c_char;
    }
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(ClientError::Io(
            std::io::Error::last_os_error().kind().to_string(),
        ));
    }
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    finish_connect(&stream, deadline, || {
        let result = unsafe {
            libc::connect(
                fd,
                (&addr as *const libc::sockaddr_un).cast(),
                std::mem::size_of_val(&addr) as libc::socklen_t,
            )
        };
        if result < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    })?;
    Ok(stream)
}

fn finish_connect(
    stream: &UnixStream,
    deadline: Instant,
    connect: impl FnOnce() -> std::io::Result<()>,
) -> Result<(), ClientError> {
    if let Err(error) = connect() {
        if error.raw_os_error() == Some(libc::EINPROGRESS) {
            wait_ready(stream, libc::POLLOUT, deadline)?;
            if let Some(error) = stream
                .take_error()
                .map_err(|e| ClientError::Io(e.kind().to_string()))?
            {
                return Err(ClientError::Io(error.kind().to_string()));
            }
        } else {
            return Err(connect_error(error));
        }
    }
    Ok(())
}

fn connect_error(error: std::io::Error) -> ClientError {
    if matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused
    ) {
        ClientError::DaemonOffline
    } else {
        ClientError::Io(error.kind().to_string())
    }
}

pub fn exit_code_for_response(response: &ControlResponse) -> ExitCode {
    match response.as_wire() {
        ControlResponseWire::Success { .. } => ExitCode::Success,
        ControlResponseWire::Error { exit_code, .. } => match exit_code {
            1 => ExitCode::General,
            2 => ExitCode::InvalidArgs,
            3 => ExitCode::DaemonOffline,
            4 => ExitCode::Busy,
            5 => ExitCode::AlreadyCommitted,
            6 => ExitCode::PartialTypingCancelled,
            7 => ExitCode::PrivacyBlocked,
            8 => ExitCode::ModelVerifyFailed,
            _ => ExitCode::General,
        },
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn client_request_and_response_frame_boundaries() {
        use std::thread;
        use vold_contract::{ControlRequestWire, State};
        for extra in 0..=1 {
            let dir = std::env::temp_dir()
                .join(format!("vold-client-frame-{}-{extra}", std::process::id()));
            let path = dir.join("ctl.sock");
            let listener = crate::ipc::bind_private_socket(&path).unwrap();
            let base = ControlRequest::try_from(ControlRequestWire::AttachSession {
                wayland_display: String::new(),
                niri_socket: String::new(),
                display: None,
            })
            .unwrap();
            let base_len = serde_json::to_vec(&base).unwrap().len() + 1;
            let request = ControlRequest::try_from(ControlRequestWire::AttachSession {
                wayland_display: "x".repeat(MAX_NDJSON_LINE_BYTES - base_len + extra),
                niri_socket: String::new(),
                display: None,
            })
            .unwrap();
            let worker = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut bytes = Vec::new();
                let mut byte = [0];
                while stream.read(&mut byte).unwrap_or(0) == 1 {
                    bytes.push(byte[0]);
                    if byte[0] == b'\n' {
                        break;
                    }
                }
                if extra == 0 {
                    assert_eq!(bytes.len(), MAX_NDJSON_LINE_BYTES);
                    let response = ControlResponse::try_from(ControlResponseWire::Success {
                        ok: true,
                        state: State::Idle,
                        utterance_id: None,
                        data: None,
                    })
                    .unwrap();
                    let mut frame = serde_json::to_vec(&response).unwrap();
                    frame.push(b'\n');
                    stream.write_all(&frame).unwrap();
                } else {
                    assert!(bytes.is_empty());
                }
            });
            let result =
                UdsControlClient::with_timeout(path, Duration::from_secs(2)).send(&request);
            assert_eq!(result.is_ok(), extra == 0);
            worker.join().unwrap();
            std::fs::remove_dir_all(dir).unwrap();
        }
        for extra in 0..=1 {
            let dir = std::env::temp_dir().join(format!(
                "vold-response-frame-{}-{extra}",
                std::process::id()
            ));
            let path = dir.join("ctl.sock");
            let listener = crate::ipc::bind_private_socket(&path).unwrap();
            let worker = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut bytes = [0; 256];
                let _ = stream.read(&mut bytes).unwrap();
                let response = ControlResponse::try_from(ControlResponseWire::Success {
                    ok: true,
                    state: State::Idle,
                    utterance_id: None,
                    data: None,
                })
                .unwrap();
                let mut frame = serde_json::to_vec(&response).unwrap();
                frame.resize(MAX_NDJSON_LINE_BYTES - 1 + extra, b' ');
                frame.push(b'\n');
                stream.write_all(&frame).unwrap();
            });
            let req = ControlRequest::try_from(ControlRequestWire::Status {}).unwrap();
            let result = UdsControlClient::with_timeout(path, Duration::from_secs(2)).send(&req);
            assert_eq!(result.is_ok(), extra == 0);
            worker.join().unwrap();
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn expired_deadline_rejects_even_a_ready_socket() {
        let (mut writer, reader) = UnixStream::pair().unwrap();
        writer.write_all(b"ready").unwrap();
        let expired = Instant::now() - Duration::from_millis(1);
        assert!(wait_ready(&reader, libc::POLLIN, expired).is_err());
        assert!(wait_ready(&writer, libc::POLLOUT, expired).is_err());
    }

    #[test]
    fn blocked_write_obeys_expired_deadline() {
        let (mut writer, _reader) = UnixStream::pair().unwrap();
        writer.set_nonblocking(true).unwrap();
        let chunk = [0u8; 4096];
        loop {
            match writer.write(&chunk) {
                Ok(n) => assert!(n > 0),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => panic!("unexpected write error: {e}"),
            }
        }
        assert!(wait_ready(
            &writer,
            libc::POLLOUT,
            Instant::now() - Duration::from_millis(1)
        )
        .is_err());
    }

    #[test]
    fn simulated_partial_and_blocked_write_share_one_deadline() {
        use std::cell::Cell;
        let now = Cell::new(0u8);
        let calls = Cell::new(0u8);
        let result = write_bounded(
            b"abcd",
            || {
                if now.get() >= 3 {
                    Err(ClientError::Io("timed out".into()))
                } else {
                    Ok(())
                }
            },
            |bytes| {
                let call = calls.get();
                calls.set(call + 1);
                now.set(now.get() + 1);
                match call {
                    0 => {
                        assert_eq!(bytes, b"abcd");
                        Ok(2)
                    }
                    1 | 2 => {
                        assert_eq!(bytes, b"cd");
                        Err(std::io::ErrorKind::WouldBlock.into())
                    }
                    _ => panic!("write after deadline"),
                }
            },
        );
        assert!(result.is_err());
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn unavailable_connect_slot_is_reported_without_retry() {
        let (stream, _peer) = UnixStream::pair().unwrap();
        let called = std::cell::Cell::new(false);
        let error = finish_connect(&stream, Instant::now() + Duration::from_secs(1), || {
            called.set(true);
            Err(std::io::Error::from_raw_os_error(libc::EAGAIN))
        });
        assert!(called.get());
        assert!(matches!(error, Err(ClientError::Io(_))));
    }
}
