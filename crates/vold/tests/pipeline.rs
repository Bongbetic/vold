use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use vold::models::ModelStore;

static SERIAL: AtomicU64 = AtomicU64::new(0);
fn home() -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "vold-pipeline-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    root
}
fn ctl(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_voldctl"))
        .env_clear()
        .env("HOME", home)
        .args(args)
        .output()
        .unwrap()
}
#[test]
fn offline_model_list_and_verify_use_the_pinned_store() {
    let home = home();
    ModelStore::initialize(&home).unwrap();
    let list = ctl(&home, &["models", "list"]);
    assert!(list.status.success(), "list failed");
    let stdout = String::from_utf8(list.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 35);
    assert!(stdout.lines().all(|line| line.ends_with("\tunverified")));
    assert!(stdout.contains("encoder.fp16.onnx\tunverified"));
    let verify = ctl(&home, &["models", "verify"]);
    assert_eq!(verify.status.code(), Some(8));
    assert_eq!(
        String::from_utf8(verify.stderr).unwrap(),
        "MODEL_VERIFY_FAILED\n"
    );
    std::fs::remove_dir_all(home).unwrap();
}
#[test]
fn offline_model_cli_rejects_invalid_arguments_and_untrusted_manifest() {
    let home = home();
    let invalid = ctl(&home, &["models", "install", "--from-dir"]);
    assert_eq!(invalid.status.code(), Some(2));
    ModelStore::initialize(&home).unwrap();
    std::fs::write(home.join(".config/vold/models.toml"), "artifacts = []\n").unwrap();
    let result = ctl(&home, &["models", "list"]);
    assert_eq!(result.status.code(), Some(8));
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        "MODEL_VERIFY_FAILED\n"
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn loader_search_path_rejects_delimiters_and_dynamic_tokens_before_exec() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use vold::supervision::valid_loader_path;
    assert!(valid_loader_path(Path::new(
        "/run/user/1000/vold/worker/loader/lib"
    )));
    for path in [
        "relative/lib",
        "/run/lib:/other",
        "/run/lib;/other",
        "/run/$ORIGIN/lib",
        "/run/$LIB",
        "/run/$PLATFORM",
    ] {
        assert!(!valid_loader_path(Path::new(path)), "unsafe search path");
    }
    assert!(valid_loader_path(Path::new(OsStr::from_bytes(
        b"/run/worker-\xff/loader/lib"
    ))));
}

#[test]
fn crash_breaker_counts_five_exits_within_the_rolling_minute() {
    use std::time::{Duration, Instant};
    use vold::supervision::CrashWindow;
    let origin = Instant::now();
    let mut breaker = CrashWindow::default();
    for i in 0..4 {
        assert!(!breaker.record_exit(origin + Duration::from_secs(i)));
    }
    assert!(breaker.record_exit(origin + Duration::from_secs(4)));
    assert!(breaker.is_open());
    breaker.reset();
    assert!(!breaker.is_open());
    for i in [0, 1, 2, 3] {
        assert!(!breaker.record_exit(origin + Duration::from_secs(i)));
    }
    assert!(!breaker.record_exit(origin + Duration::from_secs(62)));
}
