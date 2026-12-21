use std::ffi::OsString;
use std::path::{Path, PathBuf};
use vold::client::{
    exit_code_for_response, ClientError, ControlClient, DoctorConfig, DoctorProbe, LocalDoctor,
    UdsControlClient,
};
use vold::config::VoldConfig;
use vold::models::{Manifest, ModelError, ModelStore};
use vold_contract::{
    CommandMode, ControlRequest, ControlRequestWire, ControlResponseWire, DictAction, ExitCode,
    HistoryAction, SnippetAction,
};

fn models(args: &[OsString], home: &Path) -> Result<(), ModelError> {
    if args[0] == "install" {
        if args.get(1).is_some_and(|arg| arg == "--cuda-qwen-1.5b") {
            ModelStore::initialize_cuda(home)?;
        } else {
            ModelStore::initialize(home)?;
        }
    }
    let mut store = ModelStore::production(home)?;
    match args[0].to_str() {
        Some("list") => {
            for item in store.list()? {
                println!(
                    "{}\t{}",
                    item.artifact.path.display(),
                    if item.verified {
                        "verified"
                    } else {
                        "unverified"
                    }
                );
            }
            Ok(())
        }
        Some("verify") => store.verify(),
        Some("install") => {
            let source = if args[1] == "--cuda-qwen-1.5b" {
                &args[3]
            } else {
                &args[2]
            };
            store.install_selected_from_dir(Path::new(source))
        }
        _ => unreachable!(),
    }
}

fn default_runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("vold")
}

fn default_config_path(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("vold")
        .join("config.toml")
}

fn send_daemon_request(ctl_socket: PathBuf, wire: ControlRequestWire) -> i32 {
    let req = match ControlRequest::try_from(wire) {
        Ok(r) => r,
        Err(msg) => {
            eprintln!("voldctl: {msg}");
            return ExitCode::InvalidArgs as i32;
        }
    };
    let client = UdsControlClient::new(ctl_socket);
    match client.send(&req) {
        Ok(resp) => {
            if let Ok(json) = serde_json::to_string(&resp) {
                println!("{json}");
            }
            if let ControlResponseWire::Error { code, .. } = resp.as_wire() {
                eprintln!("{code}");
            }
            exit_code_for_response(&resp) as i32
        }
        Err(ClientError::DaemonOffline) => {
            eprintln!("DAEMON_OFFLINE");
            ExitCode::DaemonOffline as i32
        }
        Err(ClientError::UnsafeSocket) => {
            eprintln!("UNSAFE_SOCKET");
            ExitCode::General as i32
        }
        Err(ClientError::MalformedResponse) => {
            eprintln!("MALFORMED_RESPONSE");
            ExitCode::General as i32
        }
        Err(ClientError::Io(_)) => {
            eprintln!("IO_ERROR");
            ExitCode::General as i32
        }
    }
}

fn run_doctor(home: &Path, ctl_socket: PathBuf, json_output: bool) -> i32 {
    let cfg = VoldConfig::load_or_default(&default_config_path(home)).unwrap_or_default();
    let doctor = LocalDoctor::new(DoctorConfig {
        home: home.to_path_buf(),
        ctl_socket,
        ptt_config: cfg.to_ptt_config(),
    });
    let report = doctor.probe_local();
    if json_output {
        let proto = report.data_control.map(|p| match p {
            vold_contract::DataControlProtocol::ExtDataControlV1 => "ext_data_control_v1",
            vold_contract::DataControlProtocol::ZwlrDataControlV1 => "zwlr_data_control_v1",
        });
        let checks: Vec<serde_json::Value> = report
            .checks
            .iter()
            .map(|c| {
                serde_json::json!({
                    "name": c.name,
                    "ok": c.ok,
                    "code": c.code,
                    "detail": c.detail,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "checks": checks,
            "data_control": proto,
            "daemon_online": report.daemon_online,
            "exit_code": report.exit_code as i32,
        });
        if let Ok(text) = serde_json::to_string(&payload) {
            println!("{text}");
        }
        return report.exit_code as i32;
    }
    for check in &report.checks {
        let status = if check.ok { "ok" } else { "fail" };
        match &check.code {
            Some(code) => println!("{}: {status} ({code}) - {}", check.name, check.detail),
            None => println!("{}: {status} - {}", check.name, check.detail),
        }
    }
    if let Some(proto) = report.data_control {
        let name = match proto {
            vold_contract::DataControlProtocol::ExtDataControlV1 => "ext_data_control_v1",
            vold_contract::DataControlProtocol::ZwlrDataControlV1 => "zwlr_data_control_v1",
        };
        println!("data_control={name}");
    }
    println!("daemon_online={}", report.daemon_online);
    report.exit_code as i32
}

fn main() {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut runtime_dir = default_runtime_dir();
    let mut args = Vec::with_capacity(raw_args.len());
    let mut i = 0;
    while i < raw_args.len() {
        if raw_args[i] == "--runtime-dir" && i + 1 < raw_args.len() {
            runtime_dir = PathBuf::from(&raw_args[i + 1]);
            i += 2;
        } else {
            args.push(raw_args[i].clone());
            i += 1;
        }
    }

    let ctl_socket = runtime_dir.join("ctl.sock");
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());

    // Offline `models` commands preserve exact M1 CLI contract.
    if args.first().is_some_and(|a| a == "models") {
        let manifest = match args.as_slice() {
            [head, command] if head == "models" && command == "manifest" => Some(false),
            [head, command, profile]
                if head == "models" && command == "manifest" && profile == "--cuda-qwen-1.5b" =>
            {
                Some(true)
            }
            _ => None,
        };
        if let Some(cuda) = manifest {
            match Manifest::embedded_document(cuda) {
                Ok(document) => print!("{document}"),
                Err(error) => {
                    eprintln!("{}", error.code());
                    std::process::exit(error.exit_code() as i32);
                }
            }
            return;
        }
        let valid = match args.as_slice() {
            [head, command] if head == "models" && (command == "list" || command == "verify") => {
                true
            }
            [head, command, option, source]
                if head == "models"
                    && command == "install"
                    && option == "--from-dir"
                    && !source.is_empty() =>
            {
                true
            }
            [head, command, profile, option, source]
                if head == "models"
                    && command == "install"
                    && profile == "--cuda-qwen-1.5b"
                    && option == "--from-dir"
                    && !source.is_empty() =>
            {
                true
            }
            _ => false,
        };
        if !valid {
            eprintln!("voldctl: invalid arguments");
            std::process::exit(2);
        }
        let Some(home) = home else {
            eprintln!("MODEL_VERIFY_FAILED");
            std::process::exit(8);
        };
        if let Err(error) = models(&args[1..], &home) {
            eprintln!("{}", error.code());
            std::process::exit(error.exit_code() as i32);
        }
        return;
    }

    let str_args: Vec<&str> = match args
        .iter()
        .map(|s| s.to_str().ok_or(()))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(v) => v,
        Err(()) => {
            eprintln!("voldctl: invalid arguments");
            std::process::exit(2);
        }
    };

    if str_args.as_slice() == ["doctor"] {
        let h = home.unwrap_or_else(|| PathBuf::from("/"));
        std::process::exit(run_doctor(&h, ctl_socket, false));
    }
    if str_args.as_slice() == ["doctor", "--json"] {
        let h = home.unwrap_or_else(|| PathBuf::from("/"));
        std::process::exit(run_doctor(&h, ctl_socket, true));
    }

    let wire = match str_args.as_slice() {
        ["learn"] => ControlRequestWire::Learn {},
        ["learn", "--undo"] => ControlRequestWire::LearnUndo {},
        ["toggle"] => ControlRequestWire::Toggle {},
        ["stop"] => ControlRequestWire::Stop {},
        ["cancel"] => ControlRequestWire::Cancel {},
        ["status"] => ControlRequestWire::Status {},
        ["command", "--draft"] => ControlRequestWire::Command {
            mode: CommandMode::Draft,
        },
        ["command", "--from-clipboard"] => ControlRequestWire::Command {
            mode: CommandMode::FromClipboard,
        },
        ["attach-session"] => ControlRequestWire::AttachSession {
            wayland_display: std::env::var("WAYLAND_DISPLAY").unwrap_or_default(),
            niri_socket: std::env::var("NIRI_SOCKET").unwrap_or_default(),
            display: std::env::var("DISPLAY").ok().filter(|s| !s.is_empty()),
        },
        ["attach-session", wayland_display, niri_socket] => ControlRequestWire::AttachSession {
            wayland_display: (*wayland_display).to_string(),
            niri_socket: (*niri_socket).to_string(),
            display: std::env::var("DISPLAY").ok().filter(|s| !s.is_empty()),
        },
        ["dict", "add", spoken, canonical] => ControlRequestWire::Dict {
            action: DictAction::Add,
            spoken: Some((*spoken).to_string()),
            canonical: Some((*canonical).to_string()),
            case_insensitive: Some(true),
        },
        ["dict", "add", "--exact", spoken, canonical] => ControlRequestWire::Dict {
            action: DictAction::Add,
            spoken: Some((*spoken).to_string()),
            canonical: Some((*canonical).to_string()),
            case_insensitive: Some(false),
        },
        ["dict", "remove", spoken] => ControlRequestWire::Dict {
            action: DictAction::Remove,
            spoken: Some((*spoken).to_string()),
            canonical: None,
            case_insensitive: None,
        },
        ["dict", "list"] => ControlRequestWire::Dict {
            action: DictAction::List,
            spoken: None,
            canonical: None,
            case_insensitive: None,
        },
        ["snippet", "add", trigger, body] => ControlRequestWire::Snippet {
            action: SnippetAction::Add,
            trigger: Some((*trigger).to_string()),
            body: Some((*body).to_string()),
        },
        ["snippet", "remove", trigger] => ControlRequestWire::Snippet {
            action: SnippetAction::Remove,
            trigger: Some((*trigger).to_string()),
            body: None,
        },
        ["snippet", "enable", trigger] => ControlRequestWire::Snippet {
            action: SnippetAction::Enable,
            trigger: Some((*trigger).to_string()),
            body: None,
        },
        ["snippet", "disable", trigger] => ControlRequestWire::Snippet {
            action: SnippetAction::Disable,
            trigger: Some((*trigger).to_string()),
            body: None,
        },
        ["snippet", "list"] => ControlRequestWire::Snippet {
            action: SnippetAction::List,
            trigger: None,
            body: None,
        },
        ["history", "list"] => ControlRequestWire::History {
            action: HistoryAction::List,
            limit: Some(20),
        },
        ["history", "list", "--limit", n] => match n.parse::<u32>() {
            Ok(limit) => ControlRequestWire::History {
                action: HistoryAction::List,
                limit: Some(limit),
            },
            Err(_) => {
                eprintln!("voldctl: invalid limit");
                std::process::exit(2);
            }
        },
        ["history", "purge"] => ControlRequestWire::History {
            action: HistoryAction::Purge,
            limit: None,
        },
        ["config", "get"] => ControlRequestWire::ConfigGet {},
        ["config", "set", "--stdin"] => {
            use std::io::Read;
            let mut body = String::new();
            if std::io::stdin().read_to_string(&mut body).is_err() {
                eprintln!("voldctl: failed to read config JSON from stdin");
                std::process::exit(2);
            }
            let config: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => {
                    eprintln!("voldctl: invalid config JSON");
                    std::process::exit(2);
                }
            };
            ControlRequestWire::ConfigSet { config }
        }
        ["outcomes", "list"] => ControlRequestWire::OutcomesList { limit: Some(20) },
        ["outcomes", "list", "--limit", n] => match n.parse::<u32>() {
            Ok(limit) => ControlRequestWire::OutcomesList { limit: Some(limit) },
            Err(_) => {
                eprintln!("voldctl: invalid limit");
                std::process::exit(2);
            }
        },
        ["telemetry"] => ControlRequestWire::Telemetry {},
        _ => {
            eprintln!("voldctl: invalid arguments");
            std::process::exit(2);
        }
    };

    std::process::exit(send_daemon_request(ctl_socket, wire));
}
