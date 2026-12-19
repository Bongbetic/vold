//! NDJSON control socket server (`ctl.sock`, SRS §8.1).
use super::{bind_private_socket, ControlHandler, IpcError, MAX_NDJSON_LINE_BYTES};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;
use vold_contract::{ControlRequest, ControlResponse, ControlResponseWire};

pub struct ControlServer {
    path: PathBuf,
    listener: UnixListener,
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
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Process at most one pending control request without blocking.
    pub fn poll_once<H: ControlHandler>(&self, handler: &mut H) -> Result<bool, IpcError> {
        match self.listener.accept() {
            Ok((stream, _)) => {
                self.handle_stream(stream, handler)?;
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(false),
            Err(e) => Err(IpcError::Io(e.kind().to_string())),
        }
    }

    fn handle_stream<H: ControlHandler>(
        &self,
        stream: UnixStream,
        handler: &mut H,
    ) -> Result<(), IpcError> {
        stream.set_nonblocking(false).ok();
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(2))).ok();

        let mut writer = stream
            .try_clone()
            .map_err(|e| IpcError::Io(e.kind().to_string()))?;
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        let read = (&mut reader)
            .take((MAX_NDJSON_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut buf)
            .map_err(|e| IpcError::Io(e.kind().to_string()))?;
        if read == 0 {
            return Ok(());
        }

        let response = if read > MAX_NDJSON_LINE_BYTES || buf.last() != Some(&b'\n') {
            invalid_request_response()
        } else {
            match serde_json::from_slice::<ControlRequest>(&buf) {
                Ok(req) => handler.handle_request(req),
                Err(_) => invalid_request_response(),
            }
        };

        let mut encoded = serde_json::to_vec(&response)
            .map_err(|_| IpcError::Io("response serialization failed".into()))?;
        encoded.push(b'\n');
        let _ = writer.write_all(&encoded).and_then(|_| writer.flush());
        Ok(())
    }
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
