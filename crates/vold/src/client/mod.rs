//! Control client and standalone local doctor probe contracts (`§8.1`, `REQ-OPS-07`).
pub mod doctor;
pub mod uds;

pub use doctor::{
    summarize_daemon_health, DaemonHealthSummary, DoctorConfig, DoctorEnvironment, LocalDoctor,
    SystemDoctorEnv,
};
pub use uds::{exit_code_for_response, UdsControlClient};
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

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DaemonOffline => f.write_str("vold daemon offline"),
            Self::UnsafeSocket => f.write_str("unsafe control socket permissions"),
            Self::MalformedResponse => f.write_str("malformed daemon response"),
            Self::Io(msg) => write!(f, "client I/O error: {msg}"),
        }
    }
}

impl std::error::Error for ClientError {}

pub trait ControlClient {
    fn send(&self, request: &ControlRequest) -> Result<ControlResponse, ClientError>;
}

pub trait DoctorProbe {
    fn probe_local(&self) -> DoctorReport;
}
