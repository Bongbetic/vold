//! Unix domain socket control client (`ctl.sock`, SRS §8.1, `R5`).
use super::{ClientError, ControlClient};
use crate::ipc::{verify_private_socket, IpcError, MAX_NDJSON_LINE_BYTES};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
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

        let mut stream = UnixStream::connect(&self.socket_path).map_err(|e| {
            if matches!(
                e.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) {
                ClientError::DaemonOffline
            } else {
                ClientError::Io(e.kind().to_string())
            }
        })?;
        stream.set_read_timeout(Some(self.timeout)).ok();
        stream.set_write_timeout(Some(self.timeout)).ok();

        let mut encoded = serde_json::to_vec(request)
            .map_err(|_| ClientError::Io("request serialization failed".into()))?;
        encoded.push(b'\n');
        stream
            .write_all(&encoded)
            .and_then(|_| stream.flush())
            .map_err(|e| {
                if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) {
                    ClientError::DaemonOffline
                } else {
                    ClientError::Io(e.kind().to_string())
                }
            })?;

        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        let read = (&mut reader)
            .take((MAX_NDJSON_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut buf)
            .map_err(|e| ClientError::Io(e.kind().to_string()))?;
        if read == 0 {
            return Err(ClientError::DaemonOffline);
        }
        if read > MAX_NDJSON_LINE_BYTES || buf.last() != Some(&b'\n') {
            return Err(ClientError::MalformedResponse);
        }
        serde_json::from_slice::<ControlResponse>(&buf).map_err(|_| ClientError::MalformedResponse)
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
