//! Control and event IPC contracts (`§8.1`, `§8.3`, `R4`, `R5`).
pub mod control;
pub mod events;

pub use control::ControlServer;
pub use events::{EventBroadcaster, EventSubscriber};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::Path;
use vold_contract::{ControlRequest, ControlResponse, Event};

pub const SOCKET_DIR_MODE: u32 = 0o700;
pub const SOCKET_FILE_MODE: u32 = 0o600;
pub const MAX_NDJSON_LINE_BYTES: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpcError {
    UnsafePermissions,
    MalformedMessage,
    Disconnected,
    Io(String),
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsafePermissions => {
                f.write_str("unsafe runtime directory or socket permissions")
            }
            Self::MalformedMessage => f.write_str("malformed IPC message"),
            Self::Disconnected => f.write_str("IPC peer disconnected"),
            Self::Io(msg) => write!(f, "IPC I/O error: {msg}"),
        }
    }
}

impl std::error::Error for IpcError {}

pub trait ControlHandler {
    fn handle_request(&mut self, request: ControlRequest) -> ControlResponse;
}

pub trait EventSink {
    fn publish(&mut self, event: &Event) -> Result<(), IpcError>;
}

fn current_euid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and always succeeds.
    unsafe { libc::geteuid() }
}

/// Ensure `dir` exists, is not a symlink, is owned by current euid, and has mode `0o700` (`R5`).
pub fn ensure_private_dir(dir: &Path) -> Result<(), IpcError> {
    if !dir.exists() {
        DirBuilder::new()
            .recursive(true)
            .mode(SOCKET_DIR_MODE)
            .create(dir)
            .map_err(|e| IpcError::Io(e.kind().to_string()))?;
    }
    let meta = fs::symlink_metadata(dir).map_err(|e| IpcError::Io(e.kind().to_string()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != current_euid() {
        return Err(IpcError::UnsafePermissions);
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode != SOCKET_DIR_MODE {
        fs::set_permissions(dir, fs::Permissions::from_mode(SOCKET_DIR_MODE))
            .map_err(|e| IpcError::Io(e.kind().to_string()))?;
        let verify = fs::symlink_metadata(dir).map_err(|e| IpcError::Io(e.kind().to_string()))?;
        if (verify.permissions().mode() & 0o777) != SOCKET_DIR_MODE {
            return Err(IpcError::UnsafePermissions);
        }
    }
    Ok(())
}

/// Bind a Unix domain socket inside a `0o700` dir and enforce `0o600` socket permissions (`R5`).
pub fn bind_private_socket(path: &Path) -> Result<UnixListener, IpcError> {
    let parent = path.parent().ok_or(IpcError::UnsafePermissions)?;
    ensure_private_dir(parent)?;

    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || meta.is_dir() || meta.uid() != current_euid() {
            return Err(IpcError::UnsafePermissions);
        }
        fs::remove_file(path).map_err(|e| IpcError::Io(e.kind().to_string()))?;
    }

    let listener = UnixListener::bind(path).map_err(|e| IpcError::Io(e.kind().to_string()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_FILE_MODE))
        .map_err(|e| IpcError::Io(e.kind().to_string()))?;
    verify_private_socket(path)?;
    Ok(listener)
}

/// Reject symlinks, non-sockets, foreign ownership, or group/other access bits (`R5`).
pub fn verify_private_socket(path: &Path) -> Result<(), IpcError> {
    let meta = fs::symlink_metadata(path).map_err(|e| IpcError::Io(e.kind().to_string()))?;
    if meta.file_type().is_symlink()
        || !meta.file_type().is_socket()
        || meta.uid() != current_euid()
        || (meta.permissions().mode() & 0o077) != 0
    {
        return Err(IpcError::UnsafePermissions);
    }
    Ok(())
}
