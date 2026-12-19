//! Control client and standalone local doctor probe contracts (`§8.1`, `REQ-OPS-07`).
use vold_contract::{ControlRequest, ControlResponse, DataControlProtocol, ExitCode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityCheck {
    pub name: String,
    pub ok: bool,
    pub code: Option<String>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctorReport {
    pub data_control: Option<DataControlProtocol>,
    pub checks: Vec<CapabilityCheck>,
    pub daemon_online: bool,
    pub exit_code: ExitCode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    DaemonOffline,
    UnsafeSocket,
    MalformedResponse,
    Io(String),
}

pub trait ControlClient {
    fn send(&self, request: &ControlRequest) -> Result<ControlResponse, ClientError>;
}

pub trait DoctorProbe {
    fn probe_local(&self) -> DoctorReport;
}
