//! Control and event IPC contracts (`§8.1`, `§8.3`, `R4`, `R5`).
use vold_contract::{ControlRequest, ControlResponse, Event};

pub const SOCKET_DIR_MODE: u32 = 0o700;
pub const SOCKET_FILE_MODE: u32 = 0o600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpcError {
    UnsafePermissions,
    MalformedMessage,
    Disconnected,
    Io(String),
}

pub trait ControlHandler {
    fn handle_request(&mut self, request: ControlRequest) -> ControlResponse;
}

pub trait EventSink {
    fn publish(&mut self, event: &Event) -> Result<(), IpcError>;
}
