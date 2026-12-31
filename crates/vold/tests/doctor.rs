use std::path::{Path, PathBuf};
use vold::client::{DoctorConfig, DoctorEnvironment, DoctorProbe, LocalDoctor};
use vold::delivery::DirectTypeBackend;
use vold::session::PttConfig;
use vold_contract::{DataControlProtocol, ExitCode};

struct FakeEnv {
    protocols: Vec<DataControlProtocol>,
    niri_ok: bool,
    pw_ok: bool,
    cuda_ok: bool,
    ptt_count: usize,
    typing: Option<DirectTypeBackend>,
    xdotool: bool,
    models_ok: bool,
    daemon_online: bool,
}

impl FakeEnv {
    fn healthy() -> Self {
        Self {
            protocols: vec![DataControlProtocol::ExtDataControlV1],
            niri_ok: true,
            pw_ok: true,
            cuda_ok: true,
            ptt_count: 1,
            typing: Some(DirectTypeBackend::Wtype),
            xdotool: false,
            models_ok: true,
            daemon_online: true,
        }
    }
}

impl DoctorEnvironment for FakeEnv {
    fn data_control_protocols(&self) -> Vec<DataControlProtocol> {
        self.protocols.clone()
    }
    fn niri_socket_ok(&self) -> bool {
        self.niri_ok
    }
    fn pipewire_ok(&self) -> bool {
        self.pw_ok
    }
    fn cuda_ok(&self) -> bool {
        self.cuda_ok
    }
    fn matching_ptt_devices(&self, _cfg: &PttConfig) -> usize {
        self.ptt_count
    }
    fn direct_type_backend(&self) -> Option<DirectTypeBackend> {
        self.typing
    }
    fn xdotool_available(&self) -> bool {
        self.xdotool
    }
    fn models_ok(&self, _home: &Path) -> Result<(), String> {
        if self.models_ok {
            Ok(())
        } else {
            Err("MODEL_VERIFY_FAILED".into())
        }
    }
    fn query_daemon_doctor(&self, _ctl_socket: &Path) -> Result<bool, String> {
        Ok(self.daemon_online)
    }
}

fn cfg() -> DoctorConfig {
    DoctorConfig {
        home: PathBuf::from("/tmp/fake-home"),
        ctl_socket: PathBuf::from("/tmp/fake-ctl.sock"),
        ptt_config: PttConfig::default(),
    }
}

#[test]
fn at54_missing_data_control_offline_daemon_returns_exit_1_not_3() {
    let mut env = FakeEnv::healthy();
    env.protocols.clear();
    env.daemon_online = false;

    let report = LocalDoctor::with_env(cfg(), env).probe_local();
    assert!(!report.daemon_online);
    assert_eq!(report.data_control, None);
    assert_eq!(report.exit_code, ExitCode::General);
    assert!(report
        .checks
        .iter()
        .any(|c| !c.ok && c.code.as_deref() == Some("DATA_CONTROL_UNAVAILABLE")));
}

#[test]
fn at54_healthy_reference_reports_protocol_and_exits_0() {
    let report = LocalDoctor::with_env(cfg(), FakeEnv::healthy()).probe_local();
    assert!(report.daemon_online);
    assert_eq!(
        report.data_control,
        Some(DataControlProtocol::ExtDataControlV1)
    );
    assert_eq!(report.exit_code, ExitCode::Success);
    assert!(report
        .checks
        .iter()
        .any(|c| c.name == "wayland_data_control" && c.detail == "ext_data_control_v1"));
}

#[test]
fn at40_missing_ptt_device_reports_ptt_device_not_found() {
    let mut env = FakeEnv::healthy();
    env.ptt_count = 0;

    let report = LocalDoctor::with_env(cfg(), env).probe_local();
    assert_eq!(report.exit_code, ExitCode::General);
    assert!(report
        .checks
        .iter()
        .any(|c| !c.ok && c.code.as_deref() == Some("PTT_DEVICE_NOT_FOUND")));
}

#[test]
fn doctor_reports_xdotool_availability_alongside_wayland_backend() {
    let mut env = FakeEnv::healthy();
    env.xdotool = true;
    let report = LocalDoctor::with_env(cfg(), env).probe_local();
    assert!(report
        .checks
        .iter()
        .any(|c| c.name == "direct_typing" && c.ok && c.detail == "wtype (xdotool available)"));

    let mut no_wl = FakeEnv::healthy();
    no_wl.typing = None;
    no_wl.xdotool = true;
    let report_no_wl = LocalDoctor::with_env(cfg(), no_wl).probe_local();
    assert!(report_no_wl.checks.iter().any(|c| c.name == "direct_typing"
        && !c.ok
        && c.code.as_deref() == Some("PRIVACY_NO_DIRECT_BACKEND")
        && c.detail == "none (xdotool available)"));
}

#[test]
fn doctor_health_summary_is_whitelisted_and_content_free() {
    let health = serde_json::json!({
        "learning_enabled": true,
        "teach_candidate": "available",
        "teach_candidate_absent_reason": "zqxcanaryreason",
        "teach_last_code": "zqxcanarycode",
        "learned_pairs": 3,
        "learned_applied_last_utterance": true,
        "live_transcript_enabled": true,
        "partial_segments_emitted": 2,
        "partial_dropped": 1,
        "partial_skipped_cold": 3,
        "output": "zqxcanary output should never appear",
        "asr": "ready",
        "cleanup": "ready",
        "phase": "IDLE",
    });
    let summary = vold::client::summarize_daemon_health(&health);
    let all = format!(
        "{} {} {} {}",
        summary.teach, summary.pipeline, summary.workers, summary.live
    );
    assert!(!all.contains("zqxcanary"), "{all}");
    assert!(
        summary.teach.contains("learned_pairs=3"),
        "{}",
        summary.teach
    );
    assert!(
        summary.live.contains("segments_emitted=2"),
        "{}",
        summary.live
    );
    assert!(summary.live.contains("skipped_cold=3"), "{}", summary.live);
    assert!(summary.workers.contains("asr=ready"), "{}", summary.workers);
}
