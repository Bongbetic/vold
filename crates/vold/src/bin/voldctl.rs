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

fn send_daemon_request(
    ctl_socket: PathBuf,
    wire: ControlRequestWire,
) -> (i32, Option<&'static str>) {
    let req = match ControlRequest::try_from(wire) {
        Ok(r) => r,
        Err(msg) => {
            eprintln!("voldctl: {msg}");
            return (ExitCode::InvalidArgs as i32, None);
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
            let status = match resp.as_wire() {
                ControlResponseWire::Success {
                    data: Some(data), ..
                } if matches!(
                    data.get("saved_count").and_then(|v| v.as_u64()),
                    Some(2..=8)
                ) =>
                {
                    Some("group")
                }
                ControlResponseWire::Success { .. } => Some("saved"),
                ControlResponseWire::Error { code, .. } => match code.as_str() {
                    "LEARN_DISABLED" => Some("disabled"),
                    "LEARN_EXPIRED" => Some("expired"),
                    "LEARN_SELECTION" => Some("selection"),
                    "LEARN_CONTEXT" => Some("context"),
                    "LEARN_AMBIGUOUS" => Some("ambiguous"),
                    "LEARN_UNSUPPORTED" => Some("unsupported"),
                    "LEARN_STORAGE" | "LEARNING_UNDO_FAILED" => Some("storage"),
                    "LEARN_UNAVAILABLE" => Some("unavailable"),
                    _ => None,
                },
            };
            (exit_code_for_response(&resp) as i32, status)
        }
        Err(ClientError::DaemonOffline) => {
            eprintln!("DAEMON_OFFLINE");
            (ExitCode::DaemonOffline as i32, None)
        }
        Err(ClientError::UnsafeSocket) => {
            eprintln!("UNSAFE_SOCKET");
            (ExitCode::General as i32, None)
        }
        Err(ClientError::MalformedResponse) => {
            eprintln!("MALFORMED_RESPONSE");
            (ExitCode::General as i32, None)
        }
        Err(ClientError::Io(_)) => {
            eprintln!("IO_ERROR");
            (ExitCode::General as i32, None)
        }
    }
}

// Only fixed local copy reaches the notification service. Several desktop
// shells collapse the body, so the title has to describe the result by itself.
fn learning_notification(status: Option<&str>) -> (&'static str, &'static str) {
    match status {
        Some("saved") => ("Correction saved", ""),
        Some("group") => ("Corrections saved", ""),
        Some("disabled") => ("Learning is disabled", ""),
        Some("expired") => (
            "Teach window expired",
            "Dictate again and try within 60 seconds.",
        ),
        Some("selection") => (
            "Teach needs a fresh selection",
            "Dictate again and select the full corrected paste.",
        ),
        Some("context") => (
            "Teach lost the original editor",
            "Stay in the same eligible editor while correcting the text.",
        ),
        Some("ambiguous") => (
            "Teach couldn’t separate the edits",
            "Keep unchanged words around each edit. Select the full paste.",
        ),
        Some("unsupported") => (
            "Teach can’t save these edits",
            "Use Dictionary for protected or overlapping phrases. Nothing was saved.",
        ),
        Some("storage") => (
            "Couldn’t save corrections",
            "Check local storage before trying a new dictation.",
        ),
        Some("unavailable") => (
            "No recent paste to teach",
            "Dictate again and try within 60 seconds.",
        ),
        _ => ("Teach couldn’t reach V.O.L.D.", ""),
    }
}

fn notify_learning_status(status: Option<&str>) {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let (summary, detail) = learning_notification(status);
    let mut command = Command::new("notify-send");
    let timeout = if matches!(status, Some("saved" | "group")) {
        "1500"
    } else {
        "4000"
    };
    command.args(["-e", "-t", timeout, summary]);
    if !detail.is_empty() {
        command.arg(detail);
    }
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(5)),
            ),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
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

    let is_learn = matches!(&wire, ControlRequestWire::Learn {});
    let (code, teach_status) = send_daemon_request(ctl_socket, wire);
    if is_learn {
        notify_learning_status(teach_status);
    }
    std::process::exit(code);
}

#[cfg(test)]
mod learning_notification_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    struct OwnedChild(std::process::Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn notifier_timeout_reaps_owned_child_and_preserves_unrelated_process() {
        let dir = std::env::temp_dir().join(format!("vold-notify-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let notifier = dir.join("notify-send");
        let pidfile = dir.join("pid");
        std::fs::write(
            &notifier,
            "#!/bin/sh\nprintf '%s' \"$$\" > \"$NOTIFY_PIDFILE\"\nexec /bin/sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&notifier, std::fs::Permissions::from_mode(0o700)).unwrap();
        let old_path = std::env::var_os("PATH");
        std::env::set_var("PATH", &dir);
        std::env::set_var("NOTIFY_PIDFILE", &pidfile);
        let args_file = dir.join("args");
        std::env::set_var("NOTIFY_ARGS_FILE", &args_file);
        std::fs::write(
            &notifier,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$NOTIFY_ARGS_FILE\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&notifier, std::fs::Permissions::from_mode(0o700)).unwrap();
        notify_learning_status(Some("saved"));
        assert_eq!(
            std::fs::read_to_string(&args_file).unwrap(),
            "-e\n-t\n1500\nCorrection saved\n"
        );
        notify_learning_status(None);
        assert_eq!(
            std::fs::read_to_string(&args_file).unwrap(),
            "-e\n-t\n4000\nTeach couldn’t reach V.O.L.D.\n"
        );
        std::fs::write(
            &notifier,
            "#!/bin/sh\nprintf '%s' \"$$\" > \"$NOTIFY_PIDFILE\"\nexec /bin/sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&notifier, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut unrelated = OwnedChild(
            Command::new("/bin/sleep")
                .arg("30")
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        notify_learning_status(Some("saved"));
        let elapsed = start.elapsed();
        let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().parse().unwrap();
        assert!(elapsed < Duration::from_secs(2));
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert!(unrelated.0.try_wait().unwrap().is_none());
        drop(unrelated);
        std::fs::remove_file(&notifier).unwrap();
        notify_learning_status(None);
        std::fs::write(&notifier, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&notifier, std::fs::Permissions::from_mode(0o700)).unwrap();
        notify_learning_status(None);
        if let Some(path) = old_path {
            std::env::set_var("PATH", path);
        } else {
            std::env::remove_var("PATH");
        }
        std::env::remove_var("NOTIFY_PIDFILE");
        std::env::remove_var("NOTIFY_ARGS_FILE");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn private_peers_preserve_cli_results_and_send_only_fixed_notifications() {
        use std::io::{BufRead, BufReader, Write};
        let exe = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("voldctl");
        for (case, command, response, expected_exit, expected_error, expected_notice) in [
            (
                "success",
                "learn",
                Some(r#"{"ok":true,"state":"IDLE","utterance_id":null}"#),
                0,
                "",
                Some("Correction saved"),
            ),
            (
                "group",
                "learn",
                Some(r#"{"ok":true,"state":"IDLE","utterance_id":null,"data":{"saved_count":2}}"#),
                0,
                "",
                Some("Corrections saved"),
            ),
            (
                "ambiguous",
                "learn",
                Some(r#"{"ok":false,"code":"LEARN_AMBIGUOUS","exit_code":1,"message":"private peer detail"}"#),
                1,
                "LEARN_AMBIGUOUS",
                Some("Teach couldn’t separate the edits\nKeep unchanged words around each edit. Select the full paste."),
            ),
            (
                "disabled",
                "learn",
                Some(
                    r#"{"ok":false,"code":"LEARN_DISABLED","exit_code":1,"message":"Learning is disabled"}"#,
                ),
                1,
                "LEARN_DISABLED",
                Some("Learning is disabled"),
            ),
            (
                "unavailable",
                "learn",
                Some(
                    r#"{"ok":false,"code":"LEARN_UNAVAILABLE","exit_code":1,"message":"Learning unavailable"}"#,
                ),
                1,
                "LEARN_UNAVAILABLE",
                Some("No recent paste to teach\nDictate again and try within 60 seconds."),
            ),
            (
                "malformed",
                "learn",
                Some("not json"),
                1,
                "MALFORMED_RESPONSE",
                Some("Teach couldn’t reach V.O.L.D."),
            ),
            (
                "false_success",
                "learn",
                Some(r#"{"ok":false,"state":"IDLE","utterance_id":null}"#),
                1,
                "MALFORMED_RESPONSE",
                Some("Teach couldn’t reach V.O.L.D."),
            ),
            (
                "offline",
                "learn",
                None,
                3,
                "DAEMON_OFFLINE",
                Some("Teach couldn’t reach V.O.L.D."),
            ),
            (
                "undo",
                "undo",
                Some(r#"{"ok":true,"state":"IDLE","utterance_id":null}"#),
                0,
                "",
                None,
            ),
            (
                "status",
                "status",
                Some(r#"{"ok":true,"state":"IDLE","utterance_id":null}"#),
                0,
                "",
                None,
            ),
        ] {
            let dir =
                std::env::temp_dir().join(format!("vold-cli-peer-{}-{case}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let bin = dir.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let notifier = bin.join("notify-send");
            std::fs::write(
                &notifier,
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$NOTIFY_ARGS_FILE\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&notifier, std::fs::Permissions::from_mode(0o700)).unwrap();
            let capture = dir.join("notice");
            let listener =
                response.map(|_| vold::ipc::bind_private_socket(&dir.join("ctl.sock")).unwrap());
            let peer = listener.as_ref().map(|listener| {
                let server = listener.try_clone().unwrap();
                let response = response.unwrap();
                std::thread::spawn(move || {
                    let (mut stream, _) = server.accept().unwrap();
                    let mut request = String::new();
                    BufReader::new(stream.try_clone().unwrap())
                        .read_line(&mut request)
                        .unwrap();
                    let parsed: serde_json::Value = serde_json::from_str(&request).unwrap();
                    let expected = if command == "undo" {
                        "learn_undo"
                    } else {
                        command
                    };
                    assert_eq!(parsed["cmd"], expected);
                    writeln!(stream, "{response}").unwrap();
                })
            });
            let mut cli = Command::new(&exe);
            cli.arg("--runtime-dir").arg(&dir);
            if command == "undo" {
                cli.args(["learn", "--undo"]);
            } else {
                cli.arg(command);
            }
            let output = cli
                .env("HOME", &dir)
                .env("XDG_RUNTIME_DIR", &dir)
                .env("PATH", &bin)
                .env("NOTIFY_ARGS_FILE", &capture)
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("NIRI_SOCKET")
                .output()
                .unwrap();
            if let Some(peer) = peer {
                peer.join().unwrap();
            }
            if let Some(listener) = listener {
                listener.set_nonblocking(true).unwrap();
                assert!(listener.accept().is_err());
            }
            assert_eq!(output.status.code(), Some(expected_exit), "{case}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(
                stderr,
                if expected_error.is_empty() {
                    String::new()
                } else {
                    format!("{expected_error}\n")
                },
                "{case}"
            );
            if expected_exit == 0
                || expected_error == "LEARN_AMBIGUOUS"
                || expected_error == "LEARN_DISABLED"
                || expected_error == "LEARN_UNAVAILABLE"
            {
                let actual: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                let expected: serde_json::Value = serde_json::from_str(response.unwrap()).unwrap();
                assert_eq!(actual, expected, "{case}");
            } else {
                assert!(output.stdout.is_empty(), "{case}");
            }
            if let Some(message) = expected_notice {
                assert_eq!(
                    std::fs::read_to_string(&capture).unwrap_or_default(),
                    format!("-e\n-t\n{}\n{message}\n", if expected_exit==0 {1500} else {4000}),
                    "{case}"
                );
            } else {
                assert!(!capture.exists(), "{case}");
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
