//! Standalone offline local doctor probe (`REQ-OPS-07`, `AT-40`, `AT-54`).
use super::{CapabilityCheck, ControlClient, DoctorProbe, DoctorReport, UdsControlClient};
use crate::delivery::{
    probe_data_control_protocols, DirectTypeBackend, DirectTyper, SystemDirectTyper,
};
use crate::models::ModelStore;
use crate::session::{matches_ptt_device, PttConfig, PttDeviceDescriptor};
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use vold_contract::{
    ControlRequest, ControlRequestWire, ControlResponseWire, DataControlProtocol, ExitCode,
};

#[derive(Clone, Debug)]
pub struct DoctorConfig {
    pub home: PathBuf,
    pub ctl_socket: PathBuf,
    pub ptt_config: PttConfig,
}

pub trait DoctorEnvironment {
    fn data_control_protocols(&self) -> Vec<DataControlProtocol>;
    fn niri_socket_ok(&self) -> bool;
    fn pipewire_ok(&self) -> bool;
    fn cuda_ok(&self) -> bool;
    fn matching_ptt_devices(&self, cfg: &PttConfig) -> usize;
    fn direct_type_backend(&self) -> Option<DirectTypeBackend>;
    fn xdotool_available(&self) -> bool {
        false
    }
    fn models_ok(&self, home: &Path) -> Result<(), String>;
    fn query_daemon_doctor(&self, ctl_socket: &Path) -> Result<bool, String>;
}

pub struct SystemDoctorEnv;

impl DoctorEnvironment for SystemDoctorEnv {
    fn data_control_protocols(&self) -> Vec<DataControlProtocol> {
        probe_data_control_protocols().unwrap_or_default()
    }

    fn niri_socket_ok(&self) -> bool {
        std::env::var_os("NIRI_SOCKET")
            .filter(|s| !s.is_empty())
            .is_some_and(|p| UnixStream::connect(Path::new(&p)).is_ok())
    }

    fn pipewire_ok(&self) -> bool {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
        if runtime.is_empty() {
            return false;
        }
        let remote = std::env::var("PIPEWIRE_REMOTE").unwrap_or_else(|_| "pipewire-0".into());
        Path::new(&runtime).join(remote).exists()
    }

    fn cuda_ok(&self) -> bool {
        Path::new("/dev/nvidia0").exists() || Path::new("/dev/nvidiactl").exists()
    }

    fn matching_ptt_devices(&self, cfg: &PttConfig) -> usize {
        let target_key = evdev::KeyCode::new(cfg.key_code);
        let Ok(entries) = fs::read_dir("/dev/input") else {
            return 0;
        };
        let mut count = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !name.starts_with("event") {
                continue;
            }
            let Ok(device) = evdev::Device::open(&path) else {
                continue;
            };
            let input_id = device.input_id();
            let desc = PttDeviceDescriptor {
                id: path.to_string_lossy().into_owned(),
                name: device.name().unwrap_or_default().to_string(),
                vendor_id: input_id.vendor(),
                product_id: input_id.product(),
                supports_key: device
                    .supported_keys()
                    .is_some_and(|keys| keys.contains(target_key)),
            };
            if matches_ptt_device(&desc, cfg).unwrap_or(false) {
                count += 1;
            }
        }
        count
    }

    fn direct_type_backend(&self) -> Option<DirectTypeBackend> {
        SystemDirectTyper::detect_from_path().backend()
    }

    fn xdotool_available(&self) -> bool {
        SystemDirectTyper::detect_from_path().has_xdotool()
    }

    fn models_ok(&self, home: &Path) -> Result<(), String> {
        let store = ModelStore::production(home).map_err(|e| e.code().to_string())?;
        store.verify().map_err(|e| e.code().to_string())
    }

    fn query_daemon_doctor(&self, ctl_socket: &Path) -> Result<bool, String> {
        let client = UdsControlClient::new(ctl_socket.to_path_buf());
        let req =
            ControlRequest::try_from(ControlRequestWire::Doctor {}).expect("valid doctor req");
        match client.send(&req) {
            Ok(resp) => match resp.as_wire() {
                ControlResponseWire::Success { ok: true, .. } => Ok(true),
                ControlResponseWire::Error { code, .. } => Err(code.clone()),
                _ => Ok(true),
            },
            Err(super::ClientError::DaemonOffline) => Ok(false),
            Err(err) => Err(err.to_string()),
        }
    }
}

pub struct LocalDoctor<E = SystemDoctorEnv> {
    config: DoctorConfig,
    env: E,
}

impl LocalDoctor<SystemDoctorEnv> {
    pub fn new(config: DoctorConfig) -> Self {
        Self {
            config,
            env: SystemDoctorEnv,
        }
    }
}

impl<E: DoctorEnvironment> LocalDoctor<E> {
    pub fn with_env(config: DoctorConfig, env: E) -> Self {
        Self { config, env }
    }
}

impl<E: DoctorEnvironment> DoctorProbe for LocalDoctor<E> {
    fn probe_local(&self) -> DoctorReport {
        let mut checks = Vec::new();
        let mut failed_local = false;

        // 1. Wayland data-control protocol (`AT-54`, must NOT be masked by daemon offline).
        let protocols = self.env.data_control_protocols();
        let data_control = protocols.first().copied();
        if let Some(proto) = data_control {
            let name = match proto {
                DataControlProtocol::ExtDataControlV1 => "ext_data_control_v1",
                DataControlProtocol::ZwlrDataControlV1 => "zwlr_data_control_v1",
            };
            checks.push(CapabilityCheck {
                name: "wayland_data_control".into(),
                ok: true,
                code: None,
                detail: name.into(),
            });
        } else {
            failed_local = true;
            checks.push(CapabilityCheck {
                name: "wayland_data_control".into(),
                ok: false,
                code: Some("DATA_CONTROL_UNAVAILABLE".into()),
                detail: "no advertised Wayland data-control protocol".into(),
            });
        }

        // 2. Niri socket.
        let niri_ok = self.env.niri_socket_ok();
        if !niri_ok {
            failed_local = true;
        }
        checks.push(CapabilityCheck {
            name: "niri_socket".into(),
            ok: niri_ok,
            code: if niri_ok {
                None
            } else {
                Some("NIRI_UNAVAILABLE".into())
            },
            detail: if niri_ok {
                "connected".into()
            } else {
                "NIRI_SOCKET unavailable".into()
            },
        });

        // 3. PipeWire socket.
        let pw_ok = self.env.pipewire_ok();
        if !pw_ok {
            failed_local = true;
        }
        checks.push(CapabilityCheck {
            name: "pipewire".into(),
            ok: pw_ok,
            code: if pw_ok {
                None
            } else {
                Some("PIPEWIRE_UNAVAILABLE".into())
            },
            detail: if pw_ok {
                "socket present".into()
            } else {
                "PipeWire socket missing".into()
            },
        });

        // 4. CUDA device.
        let cuda_ok = self.env.cuda_ok();
        if !cuda_ok {
            failed_local = true;
        }
        checks.push(CapabilityCheck {
            name: "cuda".into(),
            ok: cuda_ok,
            code: if cuda_ok {
                None
            } else {
                Some("CUDA_UNAVAILABLE".into())
            },
            detail: if cuda_ok {
                "device present".into()
            } else {
                "NVIDIA device node missing".into()
            },
        });

        // 5. PTT evdev device (`AT-40`).
        let ptt_count = self.env.matching_ptt_devices(&self.config.ptt_config);
        let ptt_ok = ptt_count > 0;
        if !ptt_ok {
            failed_local = true;
        }
        checks.push(CapabilityCheck {
            name: "ptt_evdev".into(),
            ok: ptt_ok,
            code: if ptt_ok {
                None
            } else {
                Some("PTT_DEVICE_NOT_FOUND".into())
            },
            detail: format!("{ptt_count} matching device(s)"),
        });

        // 6. Direct typing backend (informational/capability).
        let typing_backend = self.env.direct_type_backend();
        let has_xdotool = self.env.xdotool_available();
        let typing_detail = match (typing_backend, has_xdotool) {
            (Some(DirectTypeBackend::Wtype), true) => "wtype (xdotool available)",
            (Some(DirectTypeBackend::Ydotool), true) => "ydotool (xdotool available)",
            (Some(DirectTypeBackend::Xdotool), _) => "xdotool",
            (Some(DirectTypeBackend::Wtype), false) => "wtype",
            (Some(DirectTypeBackend::Ydotool), false) => "ydotool",
            (None, true) => "none (xdotool available)",
            (None, false) => "none",
        };
        checks.push(CapabilityCheck {
            name: "direct_typing".into(),
            ok: typing_backend.is_some(),
            code: if typing_backend.is_some() {
                None
            } else {
                Some("PRIVACY_NO_DIRECT_BACKEND".into())
            },
            detail: typing_detail.into(),
        });

        // 7. Model manifest verification.
        let models_res = self.env.models_ok(&self.config.home);
        let models_ok = models_res.is_ok();
        if !models_ok {
            failed_local = true;
        }
        checks.push(CapabilityCheck {
            name: "models".into(),
            ok: models_ok,
            code: models_res.err(),
            detail: if models_ok {
                "verified".into()
            } else {
                "model verification failed".into()
            },
        });

        // 8. Optional live daemon check (never masks failed local capability!).
        let daemon_online = match self.env.query_daemon_doctor(&self.config.ctl_socket) {
            Ok(online) => {
                checks.push(CapabilityCheck {
                    name: "daemon".into(),
                    ok: true,
                    code: None,
                    detail: if online {
                        "online (breaker reset requested)".into()
                    } else {
                        "offline".into()
                    },
                });
                online
            }
            Err(err) => {
                checks.push(CapabilityCheck {
                    name: "daemon".into(),
                    ok: false,
                    code: Some(err),
                    detail: "daemon query failed".into(),
                });
                false
            }
        };

        let exit_code = if failed_local {
            ExitCode::General
        } else {
            ExitCode::Success
        };

        DoctorReport {
            data_control,
            checks,
            daemon_online,
            exit_code,
        }
    }
}
