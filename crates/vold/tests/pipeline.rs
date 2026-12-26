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
fn embedded_manifest_identity_is_read_only_and_cpu_exact() {
    let home = home();
    let result = ctl(&home, &["models", "manifest"]);
    assert!(result.status.success());
    assert_eq!(
        result.stdout,
        include_bytes!("../../../models/reference-models.toml")
    );
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
    let unavailable = ctl(&home, &["models", "manifest", "--cuda-qwen-1.5b"]);
    match vold::models::Manifest::embedded_document(true) {
        Ok(document) => {
            assert!(unavailable.status.success());
            assert_eq!(unavailable.stdout, document.as_bytes());
        }
        Err(_) => {
            assert_eq!(unavailable.status.code(), Some(8));
            assert!(unavailable.stdout.is_empty());
        }
    }
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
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
fn cuda_opt_in_refuses_to_replace_existing_cpu_home() {
    let home = home();
    ModelStore::initialize(&home).unwrap();
    let manifest = home.join(".config/vold/models.toml");
    let before = std::fs::read(&manifest).unwrap();
    let result = ctl(
        &home,
        &[
            "models",
            "install",
            "--cuda-qwen-1.5b",
            "--from-dir",
            "/nonexistent",
        ],
    );
    assert_eq!(result.status.code(), Some(8));
    assert_eq!(std::fs::read(&manifest).unwrap(), before);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn cuda_opt_in_with_missing_source_fails_closed() {
    let home = home();
    let result = ctl(
        &home,
        &[
            "models",
            "install",
            "--cuda-qwen-1.5b",
            "--from-dir",
            "/nonexistent",
        ],
    );
    assert!(!result.status.success());
    assert!(ModelStore::production(&home)
        .and_then(|store| store.verify())
        .is_err());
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

#[test]
fn long_dictation_worker_errors_are_redacted_and_reusable() {
    use std::{
        os::unix::net::UnixStream,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let (parent, worker) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = worker.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = worker.into();
    let child=Command::new("/bin/sh").arg("-c").arg(r#"
        id=0
        for code in BUSY INVALID_GRAPH_OUTPUT private-marker; do
            IFS= read -r request || exit 1
            id=$((id+1))
            printf '{"status":"error","utterance_id":%s,"code":"%s","message":"private-detail"}\n' "$id" "$code"
        done
        IFS= read -r request
        echo '{"status":"ok","utterance_id":4,"text":"result","latency_ms":2}'
        IFS= read -r stop
    "#).stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut session = AsrSession::new(child, parent);
    for (id, expected) in [
        (1, AsrOutcome::Failed("asr_busy")),
        (2, AsrOutcome::Failed("invalid_graph_output")),
        (3, AsrOutcome::Failed("transcription")),
        (
            4,
            AsrOutcome::Text {
                utterance_id: 4,
                text: "result".into(),
            },
        ),
    ] {
        let lease = store.create(id, &[1, 2], Duration::from_secs(1)).unwrap();
        let path = lease.worker_path().to_owned();
        let outcome = session
            .transcribe(
                lease,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(outcome, expected);
        assert!(!path.exists());
    }
    session.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_owned_process_transcribes_and_scrubs_pcm() {
    use std::{
        os::unix::net::UnixStream,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(42, &[1, 2], Duration::from_secs(5)).unwrap();
    let pcm_path = lease.worker_path().to_owned();
    let (parent, child_socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = child_socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = child_socket.into();
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg("IFS= read -r request; printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":42,\"text\":\"result\",\"latency_ms\":2}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut session = AsrSession::new(child, parent);
    let result = session
        .transcribe(
            lease,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(matches!(result, AsrOutcome::Text { utterance_id: 42, text } if text == "result"));
    assert!(!pcm_path.exists());
    session.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_timeout_reaps_worker_and_scrubs_five_second_lease() {
    use std::{
        os::unix::net::UnixStream,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{transcription_timeout, AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store
        .create(77, &vec![1; 80_000], Duration::from_secs(5))
        .unwrap();
    let path = lease.worker_path().to_owned();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg("IFS= read -r request; exec /bin/sleep 30")
        .stdin(std::process::Stdio::from(input))
        .stdout(std::process::Stdio::from(output))
        .spawn()
        .unwrap();
    let pid = child.id() as libc::pid_t;
    let mut session = AsrSession::new(child, parent);
    let start = Instant::now();
    let result = session
        .transcribe(
            lease,
            Deadline(start + transcription_timeout(Duration::from_secs(5))),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(result, AsrOutcome::Timeout);
    assert!(start.elapsed() >= Duration::from_millis(3500));
    assert!(start.elapsed() < Duration::from_millis(4000));
    assert!(!path.exists());
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_rejects_valid_looking_late_reply_and_never_publishes_text() {
    use std::{
        os::unix::net::UnixStream,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(90, &[1], Duration::from_secs(1)).unwrap();
    let path = lease.worker_path().to_owned();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh").arg("-c")
        .arg("IFS= read -r request; sleep 0.15; printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":90,\"text\":\"late secret\",\"latency_ms\":1}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut session = AsrSession::new(child, parent);
    let result = session
        .transcribe(
            lease,
            Deadline(Instant::now() + Duration::from_millis(50)),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(result, AsrOutcome::Timeout);
    assert!(!path.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_cancel_revokes_authority_and_reaps_unresponsive_child() {
    use std::{
        os::unix::net::UnixStream,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(91, &[1], Duration::from_secs(1)).unwrap();
    let path = lease.worker_path().to_owned();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg("IFS= read -r request; exec /bin/sleep 30")
        .stdin(std::process::Stdio::from(input))
        .stdout(std::process::Stdio::from(output))
        .spawn()
        .unwrap();
    let pid = child.id() as libc::pid_t;
    let mut session = AsrSession::new(child, parent);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let trigger = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        flag.store(true, Ordering::Release);
    });
    let start = Instant::now();
    let result = session
        .transcribe(lease, Deadline(start + Duration::from_secs(2)), &cancel)
        .unwrap();
    trigger.join().unwrap();
    assert_eq!(result, AsrOutcome::Cancelled);
    assert!(start.elapsed() < Duration::from_millis(900));
    assert!(!path.exists());
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_rejects_unowned_lease_before_sending_request() {
    use std::{
        os::unix::net::UnixStream,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmLease,
        supervision::{AsrSession, Deadline},
    };
    let (parent, mut peer) = UnixStream::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let mut session = AsrSession::new(child, parent);
    let lease = PcmLease::new(8, "/tmp/not-owned".into(), Duration::from_secs(1));
    assert!(session
        .transcribe(
            lease,
            Deadline(Instant::now() + Duration::from_secs(1)),
            &AtomicBool::new(false)
        )
        .is_err());
    let mut byte = [0u8; 1];
    assert!(std::io::Read::read(&mut peer, &mut byte).is_err());
    session.terminate().unwrap();
}

#[test]
fn asr_socket_must_belong_to_the_selected_child() {
    use std::{
        os::unix::{fs::PermissionsExt, net::UnixListener},
        time::{Duration, Instant},
    };
    use vold::supervision::{AsrSession, Deadline};
    let root = home();
    let socket = root.join("asr.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let pid = child.id() as libc::pid_t;
    assert!(AsrSession::connect(
        child,
        &socket,
        Deadline(Instant::now() + Duration::from_secs(1))
    )
    .is_err());
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_socket_connects_to_the_actual_managed_process() {
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};
    use vold::{
        capture::PcmStore,
        supervision::{AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let socket = root.join("child.sock");
    let program = r#"import json,os,socket,sys
s=socket.socket(socket.AF_UNIX);s.bind(sys.argv[1]);os.chmod(sys.argv[1],0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0);req=json.loads(f.readline())
f.write(json.dumps({'status':'ok','utterance_id':req['utterance_id'],'text':'child result','latency_ms':1}).encode()+b'\n')
f.readline()
"#;
    let child = Command::new("python3")
        .arg("-c")
        .arg(program)
        .arg(&socket)
        .spawn()
        .unwrap();
    let mut session = AsrSession::connect(
        child,
        &socket,
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(55, &[1], Duration::from_secs(1)).unwrap();
    let result = session
        .transcribe(
            lease,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(
        matches!(result, AsrOutcome::Text { utterance_id: 55, text } if text == "child result")
    );
    session.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_full_socket_backlog_obeys_startup_deadline() {
    use std::{
        os::{
            fd::AsRawFd,
            unix::{
                fs::PermissionsExt,
                net::{UnixListener, UnixStream},
            },
        },
        time::{Duration, Instant},
    };
    use vold::supervision::{AsrSession, Deadline};
    let root = home();
    let socket = root.join("full.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let _occupied = UnixStream::connect(&socket).unwrap();
    let child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let start = Instant::now();
    assert!(
        AsrSession::connect(child, &socket, Deadline(start + Duration::from_millis(100))).is_err()
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_does_not_accept_buffered_success_from_exited_child() {
    use std::{
        os::unix::net::UnixStream,
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(92, &[1], Duration::from_secs(1)).unwrap();
    let path = lease.worker_path().to_owned();
    let (parent, socket) = UnixStream::pair().unwrap();
    let output: std::os::fd::OwnedFd = socket.into();
    let mut child = Command::new("/bin/sh").arg("-c").arg("printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":92,\"text\":\"stale\",\"latency_ms\":1}'")
        .stdout(std::process::Stdio::from(output)).spawn().unwrap();
    assert!(child.wait().unwrap().success());
    let mut session = AsrSession::new(child, parent);
    let result = session
        .transcribe(
            lease,
            Deadline(Instant::now() + Duration::from_secs(1)),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(result, AsrOutcome::Crashed);
    assert!(!path.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stage_pipeline_uses_real_asr_and_whole_transcript_fallback() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{AsrSession, Deadline},
    };
    use vold_contract::FallbackReason;
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(50, &[1], Duration::from_secs(1)).unwrap();
    let pcm = lease.worker_path().to_owned();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh").arg("-c").arg("IFS= read -r request; printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":50,\"text\":\"hello there\",\"latency_ms\":1}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut pipeline = StagePipeline::new(
        AsrSession::new(child, parent),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        root.join("absent.sock"),
    );
    let outcome = pipeline
        .dictate(
            lease,
            LlmAvailability::Unavailable,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default(),
        )
        .unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 50,
            fallback_reason: Some(FallbackReason::LlmUnavailable)
        }
    ));
    assert_eq!(
        pipeline.destination().completions,
        [(50, "hello there".into())]
    );
    assert_eq!(pipeline.take_raw_asr(), Some((50, "hello there".into())));
    assert!(pipeline.take_raw_asr().is_none());
    assert!(!pcm.exists());
    pipeline.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stage_pipeline_rejects_cuda_failure_without_delivering_fallback() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(51, &[1], Duration::from_secs(1)).unwrap();
    let pcm = lease.worker_path().to_owned();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh").arg("-c").arg("IFS= read -r request; printf '%s\\n' '{\"status\":\"error\",\"utterance_id\":51,\"code\":\"CUDA_OOM\",\"message\":\"redacted\"}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut pipeline = StagePipeline::new(
        AsrSession::new(child, parent),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        root.join("absent.sock"),
    );
    let outcome = pipeline
        .dictate(
            lease,
            LlmAvailability::Unavailable,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default(),
        )
        .unwrap();
    assert!(matches!(outcome, StageOutcome::CudaUnavailable));
    assert!(pipeline.destination().completions.is_empty());
    assert!(!pcm.exists());
    pipeline.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stage_pipeline_command_aborts_when_cleanup_is_unavailable() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{CommandFailure, LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(52, &[1], Duration::from_secs(1)).unwrap();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh").arg("-c").arg("IFS= read -r request; printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":52,\"text\":\"edit this\",\"latency_ms\":1}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut pipeline = StagePipeline::new(
        AsrSession::new(child, parent),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        root.join("absent.sock"),
    );
    let outcome = pipeline
        .command(
            lease,
            Some("clipboard text"),
            LlmAvailability::Unavailable,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default(),
        )
        .unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::CommandFailed(CommandFailure::Unavailable)
    ));
    assert!(pipeline.destination().completions.is_empty());
    pipeline.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_asr_launch_uses_private_tree_and_reaps_owned_socket() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let script = root.join("fake-worker");
    std::fs::write(&script, r##"#!/usr/sbin/python3
import json,os,socket
assert os.umask(0o177)==0o177
assert set(os.environ).issubset({'HOME','XDG_RUNTIME_DIR','VOLD_ASR_LAUNCH_DIR','LD_LIBRARY_PATH','LC_CTYPE'})
root=os.environ['XDG_RUNTIME_DIR']; launch=os.environ['VOLD_ASR_LAUNCH_DIR']
assert os.environ['LD_LIBRARY_PATH']==launch+'/loader/lib'
assert os.getcwd()==launch+'/cwd'
s=socket.socket(socket.AF_UNIX);p=root+'/vold/asr.sock';s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0);q=json.loads(f.readline())
f.write(json.dumps({'status':'ok','utterance_id':q['utterance_id'],'text':'fixture','latency_ms':1}).encode()+b'\n')
f.readline()
"##).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let worker = ManagedAsr::spawn(
        &root,
        &runtime,
        &script,
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    let lease = store.create(80, &[1], Duration::from_secs(1)).unwrap();
    let mut pipeline = StagePipeline::new(
        worker,
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        runtime.join("vold/llm.sock"),
    );
    let result = pipeline
        .dictate(
            lease,
            LlmAvailability::Unavailable,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default(),
        )
        .unwrap();
    assert!(matches!(
        result,
        StageOutcome::Delivered {
            utterance_id: 80,
            ..
        }
    ));
    assert_eq!(pipeline.destination().completions, [(80, "fixture".into())]);
    pipeline.terminate().unwrap();
    pipeline.terminate().unwrap();
    assert!(!runtime.join("vold/asr.sock").exists());
    assert_eq!(
        std::fs::read_dir(runtime.join("vold"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("asr-launch-"))
            .count(),
        0
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_asr_rejects_existing_foreign_socket_without_removal() {
    use std::{
        os::unix::{fs::PermissionsExt, net::UnixListener},
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let socket = runtime.join("vold/asr.sock");
    let _foreign = UnixListener::bind(&socket).unwrap();
    assert!(ManagedAsr::spawn(
        &root,
        &runtime,
        std::path::Path::new("/bin/sleep"),
        Deadline(Instant::now() + Duration::from_secs(1))
    )
    .is_err());
    assert!(socket.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_asr_never_unlinks_replaced_socket() {
    use std::{
        os::unix::{fs::PermissionsExt, net::UnixListener},
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let script = root.join("fake-worker");
    std::fs::write(&script, "#!/usr/sbin/python3\nimport os,socket\ns=socket.socket(socket.AF_UNIX);p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();c.recv(1)\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut worker = ManagedAsr::spawn(
        &root,
        &runtime,
        &script,
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    let socket = runtime.join("vold/asr.sock");
    std::fs::rename(&socket, runtime.join("vold/original.sock")).unwrap();
    let _foreign = UnixListener::bind(&socket).unwrap();
    assert!(worker.terminate().is_err());
    assert!(socket.exists());
    drop(worker);
    assert!(socket.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_asr_rejects_unsafe_loader_path_before_exec() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime;unsafe");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let script = root.join("fake-worker");
    let marker = root.join("executed");
    std::fs::write(&script, format!("#!/bin/sh\n: > '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ManagedAsr::spawn(
        &root,
        &runtime,
        &script,
        Deadline(Instant::now() + Duration::from_secs(1))
    )
    .is_err());
    assert!(!marker.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_stage_timeout_can_reap_restart_and_deliver_next_utterance() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{transcription_timeout, Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let script = root.join("worker");
    let marker = root.join("first");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0);q=json.loads(f.readline())
marker={:?}
if not os.path.exists(marker):
 open(marker,'w').close();time.sleep(30)
else:
 f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'second','latency_ms':1}}).encode()+b'\n');f.readline()
"##,
        marker.to_str().unwrap()
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let spawn = || {
        ManagedAsr::spawn(
            &root,
            &runtime,
            &script,
            Deadline(Instant::now() + Duration::from_secs(2)),
        )
    };
    let worker = spawn().unwrap();
    let mut pipeline = StagePipeline::new(
        worker,
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        runtime.join("vold/llm.sock"),
    );
    let a = store.create(101, &[1], Duration::from_secs(5)).unwrap();
    let first_path = a.worker_path().to_owned();
    let start = Instant::now();
    let result = pipeline
        .dictate(
            a,
            LlmAvailability::Unavailable,
            Deadline(start + transcription_timeout(Duration::from_secs(5))),
            &StageCancellation::default(),
        )
        .unwrap();
    assert!(matches!(result, StageOutcome::AsrTimeout));
    assert!(!first_path.exists());
    assert!(start.elapsed() < Duration::from_millis(4000));
    pipeline.restart_asr(spawn).unwrap();
    let b = store.create(102, &[2], Duration::from_secs(1)).unwrap();
    let result = pipeline
        .dictate(
            b,
            LlmAvailability::Unavailable,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default(),
        )
        .unwrap();
    assert!(matches!(
        result,
        StageOutcome::Delivered {
            utterance_id: 102,
            ..
        }
    ));
    assert_eq!(pipeline.destination().completions, [(102, "second".into())]);
    pipeline.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_bind_then_exit_can_be_reclaimed_before_next_start() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let fail = root.join("bind-exit");
    std::fs::write(&fail, "#!/usr/sbin/python3\nimport os,socket\ns=socket.socket(socket.AF_UNIX);s.bind(os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock');os.chmod(os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock',0o600);os._exit(0)\n").unwrap();
    std::fs::set_permissions(&fail, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ManagedAsr::spawn(
        &root,
        &runtime,
        &fail,
        Deadline(Instant::now() + Duration::from_secs(2))
    )
    .is_err());
    assert!(!runtime.join("vold/asr.sock").exists());
    let good = root.join("good");
    std::fs::write(&good, "#!/usr/sbin/python3\nimport os,socket\ns=socket.socket(socket.AF_UNIX);p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();c.recv(1)\n").unwrap();
    std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut worker = ManagedAsr::spawn(
        &root,
        &runtime,
        &good,
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    worker.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_start_is_serialized_by_checked_runtime_lock() {
    use std::{
        os::{
            fd::AsRawFd,
            unix::fs::{OpenOptionsExt, PermissionsExt},
        },
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(runtime.join("vold/asr-supervisor.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert!(ManagedAsr::spawn(
        &root,
        &runtime,
        std::path::Path::new("/bin/sleep"),
        Deadline(Instant::now() + Duration::from_secs(1))
    )
    .is_err());
    assert!(!runtime.join("vold/asr.sock").exists());
    drop(lock);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancel_during_destination_commit_reports_already_committed() {
    use std::{
        os::unix::net::UnixStream,
        sync::{mpsc, Arc},
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{
            CancellationResult, FinalDestination, StageCancellation, StageOutcome, StagePipeline,
        },
        supervision::{AsrSession, Deadline},
    };
    struct BarrierDestination {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl FinalDestination for BarrierDestination {
        type Error = std::convert::Infallible;
        fn deliver(&mut self, _: u64, _: String) -> Result<(), Self::Error> {
            self.entered.send(()).unwrap();
            self.release.recv().unwrap();
            Ok(())
        }
    }
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(150, &[1], Duration::from_secs(1)).unwrap();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh").arg("-c").arg("IFS= read -r request; printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":150,\"text\":\"ok\",\"latency_ms\":1}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let cancel = Arc::new(StageCancellation::default());
    let stage_cancel = cancel.clone();
    let mut pipeline = StagePipeline::new(
        AsrSession::new(child, parent),
        BarrierDestination {
            entered: entered_tx,
            release: release_rx,
        },
        Profile::Prompt,
        vec![],
        root.join("llm.sock"),
    );
    let stage = std::thread::spawn(move || {
        let result = pipeline
            .dictate(
                lease,
                LlmAvailability::Unavailable,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &stage_cancel,
            )
            .unwrap();
        pipeline.terminate().unwrap();
        result
    });
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let (cancel_tx, cancel_rx) = mpsc::channel();
    let cancelling = std::thread::spawn(move || {
        cancel_tx.send(cancel.cancel().unwrap()).unwrap();
    });
    assert!(cancel_rx.recv_timeout(Duration::from_millis(50)).is_err());
    release_tx.send(()).unwrap();
    assert!(matches!(
        stage.join().unwrap(),
        StageOutcome::Delivered {
            utterance_id: 150,
            ..
        }
    ));
    assert_eq!(
        cancel_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        CancellationResult::AlreadyCommitted
    );
    cancelling.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancel_accepts_matching_terminal_reply_and_keeps_child_for_next_request() {
    use std::{
        os::unix::net::UnixStream,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{AsrOutcome, AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let a = store.create(160, &[1], Duration::from_secs(1)).unwrap();
    let b = store.create(161, &[2], Duration::from_secs(1)).unwrap();
    let marker = root.join("started");
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let script = format!("IFS= read -r first; : > '{}'; IFS= read -r cancel; printf '%s\\n' '{{\"status\":\"ok\",\"utterance_id\":160,\"text\":\"discard\",\"latency_ms\":1}}'; IFS= read -r second; printf '%s\\n' '{{\"status\":\"ok\",\"utterance_id\":161,\"text\":\"next\",\"latency_ms\":1}}'; IFS= read -r stop", marker.display());
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .stdin(std::process::Stdio::from(input))
        .stdout(std::process::Stdio::from(output))
        .spawn()
        .unwrap();
    let mut session = AsrSession::new(child, parent);
    let flag = Arc::new(AtomicBool::new(false));
    let trigger_flag = flag.clone();
    let trigger = std::thread::spawn(move || {
        for _ in 0..200 {
            if marker.exists() {
                trigger_flag.store(true, Ordering::Release);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("first request not received");
    });
    assert_eq!(
        session
            .transcribe(a, Deadline(Instant::now() + Duration::from_secs(2)), &flag)
            .unwrap(),
        AsrOutcome::Cancelled
    );
    trigger.join().unwrap();
    let result = session
        .transcribe(
            b,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(matches!(result, AsrOutcome::Text { utterance_id: 161, text } if text == "next"));
    session.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_asr_start_preserves_socket_with_unexpected_mode() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{Deadline, ManagedAsr},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    let fail = root.join("bind-exit");
    std::fs::write(&fail, "#!/usr/sbin/python3\nimport os,socket\ns=socket.socket(socket.AF_UNIX);p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s.bind(p);os.chmod(p,0o666);os._exit(0)\n").unwrap();
    std::fs::set_permissions(&fail, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ManagedAsr::spawn(
        &root,
        &runtime,
        &fail,
        Deadline(Instant::now() + Duration::from_secs(2))
    )
    .is_err());
    assert!(runtime.join("vold/asr.sock").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn llama_launch_rejects_missing_verified_generation_without_touching_socket() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        supervision::{Deadline, ManagedLlama},
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&runtime).unwrap();
    store.sweep().unwrap();
    assert!(ManagedLlama::spawn(
        &root,
        &runtime,
        Deadline(Instant::now() + Duration::from_millis(200))
    )
    .is_err());
    assert!(!runtime.join("vold/llm.sock").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asr_warmup_and_unload_use_the_correlated_control_protocol() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::supervision::{AsrControl, AsrSession, Deadline};
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child=Command::new("/bin/sh").arg("-c").arg("IFS= read -r warm; printf '%s\\n' '{\"op\":\"warmup\",\"status\":\"ready\"}'; IFS= read -r unload; printf '%s\\n' '{\"op\":\"unload\",\"status\":\"ok\"}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut session = AsrSession::new(child, parent);
    assert_eq!(
        session
            .warmup(Deadline(Instant::now() + Duration::from_secs(2)), 1)
            .unwrap(),
        AsrControl::Ready
    );
    assert_eq!(
        session
            .unload(Deadline(Instant::now() + Duration::from_secs(2)))
            .unwrap(),
        AsrControl::Ready
    );
    session.terminate().unwrap();
}

#[test]
fn asr_warmup_cuda_error_is_not_a_child_crash() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::supervision::{AsrControl, AsrSession, Deadline};
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child=Command::new("/bin/sh").arg("-c").arg("IFS= read -r warm; printf '%s\\n' '{\"op\":\"warmup\",\"status\":\"error\",\"code\":\"CUDA_OOM\",\"message\":\"private diagnostic\"}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut session = AsrSession::new(child, parent);
    assert_eq!(
        session
            .warmup(Deadline(Instant::now() + Duration::from_secs(2)), 7)
            .unwrap(),
        AsrControl::CudaUnavailable
    );
    session.terminate().unwrap();
}

#[test]
fn asr_warmup_deadline_reaps_unresponsive_child() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::supervision::{AsrControl, AsrSession, Deadline};
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg("IFS= read -r warm; exec /bin/sleep 30")
        .stdin(std::process::Stdio::from(input))
        .stdout(std::process::Stdio::from(output))
        .spawn()
        .unwrap();
    let pid = child.id() as libc::pid_t;
    let mut session = AsrSession::new(child, parent);
    let start = Instant::now();
    assert_eq!(
        session
            .warmup(Deadline(start + Duration::from_millis(50)), 7)
            .unwrap(),
        AsrControl::Timeout
    );
    assert!(start.elapsed() < Duration::from_millis(800));
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}

#[test]
fn daemon_stage_starts_capture_while_warming_and_clears_notice_on_fallback() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, PipelineNotice, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source(std::path::PathBuf);
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            std::fs::write(&self.0, b"started").unwrap();
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let marker = root.join("capture-started");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
q=json.loads(f.readline());assert q['op']=='warmup'
while not os.path.exists({:?}): time.sleep(.005)
f.write(b'{{"op":"warmup","status":"ready"}}\n')
q=json.loads(f.readline());assert q['op']=='transcribe';f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'fixture','latency_ms':1}}).encode()+b'\n')
f.readline()
"##,
        marker.to_str().unwrap()
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source(marker),
        Vad,
        Profile::Prompt,
        vec![],
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    assert!(matches!(
        daemon
            .start(200, Deadline(Instant::now() + Duration::from_secs(2)))
            .unwrap(),
        StartOutcome::Recording
    ));
    let result = daemon
        .finish_dictation(200, &StageCancellation::default())
        .unwrap();
    assert!(matches!(
        result,
        StageOutcome::Delivered {
            utterance_id: 200,
            ..
        }
    ));
    assert_eq!(
        daemon.destination().unwrap().completions,
        [(200, "fixture".into())]
    );
    assert_eq!(
        daemon.notices(),
        [
            PipelineNotice::ColdWarmup(200),
            PipelineNotice::Cleared(200)
        ]
    );
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_timeout_automatically_restarts_for_the_next_utterance() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 80_000])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let marker = root.join("first");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
marker={:?};q=json.loads(f.readline());assert q['op']=='warmup';f.write(b'{{"op":"warmup","status":"ready"}}\n');
if os.path.exists(marker): open(marker+'-restart','w').close()
q=json.loads(f.readline());assert q['op']=='transcribe'
if not os.path.exists(marker): open(marker,'w').write(str(time.monotonic_ns()));time.sleep(30)
else: f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'next','latency_ms':1}}).encode()+b'\n');f.readline()
"##,
        marker.to_str().unwrap()
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Prompt,
        vec![],
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    assert!(matches!(
        daemon
            .start(201, Deadline(Instant::now() + Duration::from_secs(2)))
            .unwrap(),
        StartOutcome::Recording
    ));
    let outcome = daemon
        .finish_dictation(201, &StageCancellation::default())
        .unwrap();
    let mut timestamp = std::mem::MaybeUninit::<libc::timespec>::uninit();
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, timestamp.as_mut_ptr()) },
        0
    );
    let timestamp = unsafe { timestamp.assume_init() };
    let terminal_ns = (timestamp.tv_sec as u64) * 1_000_000_000 + timestamp.tv_nsec as u64;
    let received_ns: u64 = std::fs::read_to_string(&marker).unwrap().parse().unwrap();
    assert!(matches!(outcome, StageOutcome::AsrTimeout));
    assert!(
        terminal_ns - received_ns < 4_000_000_000,
        "timeout exceeded 4 seconds from request receipt"
    );
    assert!(!runtime.join("vold/tmp/201.pcm").exists());
    let restarted = root.join("first-restart");
    let until = Instant::now() + Duration::from_secs(3);
    while !restarted.exists() && Instant::now() < until {
        daemon
            .tick(
                Instant::now(),
                Deadline(Instant::now() + Duration::from_secs(2)),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(restarted.exists(), "ASR did not restart while idle");
    assert!(matches!(
        daemon
            .start(202, Deadline(Instant::now() + Duration::from_secs(3)))
            .unwrap(),
        StartOutcome::Recording
    ));
    assert!(matches!(
        daemon
            .finish_dictation(202, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered {
            utterance_id: 202,
            ..
        }
    ));
    assert_eq!(
        daemon.destination().unwrap().completions,
        [(202, "next".into())]
    );
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn llama_availability_is_resolved_after_asr_completes() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(220, &[1], Duration::from_secs(1)).unwrap();
    let marker = root.join("asr-done");
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let script=format!("IFS= read -r req; : > '{}'; printf '%s\\n' '{{\"status\":\"ok\",\"utterance_id\":220,\"text\":\"fixture\",\"latency_ms\":1}}'; IFS= read -r stop",marker.display());
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .stdin(std::process::Stdio::from(input))
        .stdout(std::process::Stdio::from(output))
        .spawn()
        .unwrap();
    let mut stage = StagePipeline::new(
        AsrSession::new(child, parent),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        root.join("llm.sock"),
    );
    let outcome = stage
        .dictate_with(
            lease,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default(),
            || {
                assert!(marker.exists(), "health resolved before ASR");
                LlmAvailability::Unavailable
            },
        )
        .unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 220,
            ..
        }
    ));
    stage.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_start_returns_while_worker_is_still_warming() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, s: &[i16]) -> Result<Vec<i16>, String> {
            Ok(s.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let marker = root.join("release-warmup");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0);q=json.loads(f.readline());assert q['op']=='warmup'
while not os.path.exists({:?}): time.sleep(.005)
f.write(b'{{"op":"warmup","status":"ready"}}\n');q=json.loads(f.readline());f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'ok','latency_ms':1}}).encode()+b'\n');f.readline()
"##,
        marker.to_str().unwrap()
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Prompt,
        vec![],
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    let before = Instant::now();
    assert!(matches!(
        daemon
            .start(230, Deadline(Instant::now() + Duration::from_secs(2)))
            .unwrap(),
        StartOutcome::Recording
    ));
    assert!(before.elapsed() < Duration::from_millis(500));
    std::fs::write(marker, b"ok").unwrap();
    assert!(matches!(
        daemon
            .finish_dictation(230, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered {
            utterance_id: 230,
            ..
        }
    ));
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_command_unavailable_never_delivers_text() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::{CommandFailure, Profile},
        pipeline::{DaemonPipeline, PipelineNotice, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source(std::path::PathBuf);
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            std::fs::write(&self.0, b"started").unwrap();
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let marker = root.join("capture-started");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
q=json.loads(f.readline());assert q['op']=='warmup'
while not os.path.exists({:?}): time.sleep(.005)
f.write(b'{{"op":"warmup","status":"ready"}}\n')
q=json.loads(f.readline());assert q['op']=='transcribe';f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'fixture','latency_ms':1}}).encode()+b'\n')
f.readline()
"##,
        marker.to_str().unwrap()
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source(marker),
        Vad,
        Profile::Prompt,
        vec![],
        Deadline(Instant::now() + Duration::from_secs(2)),
    )
    .unwrap();
    assert!(matches!(
        daemon
            .start(200, Deadline(Instant::now() + Duration::from_secs(2)))
            .unwrap(),
        StartOutcome::Recording
    ));
    let result = daemon
        .finish_command(200, None, &StageCancellation::default())
        .unwrap();
    assert!(matches!(
        result,
        StageOutcome::CommandFailed(CommandFailure::Unavailable)
    ));
    assert!(daemon.destination().unwrap().completions.is_empty());
    assert_eq!(
        daemon.notices(),
        [
            PipelineNotice::ColdWarmup(200),
            PipelineNotice::Cleared(200)
        ]
    );
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fixture_capture_consumes_each_utterance_once_and_can_be_reused() {
    use vold::{capture::CaptureSource, pipeline::FixtureCapture};
    let mut source = FixtureCapture::default();
    source.set_samples(vec![1, -2, 3]).unwrap();
    source.start().unwrap();
    assert_eq!(source.finish().unwrap(), vec![1, -2, 3]);
    assert!(source.start().is_err());
    source.set_samples(vec![7]).unwrap();
    source.start().unwrap();
    source.cancel().unwrap();
    assert!(source.start().is_err());
}

#[cfg(feature = "native-capture")]
#[test]
fn reference_pipeline_rejects_missing_generation_before_starting_asr() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        cleanup::Profile,
        pipeline::{DaemonPipeline, FixtureCapture},
        supervision::Deadline,
    };
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let marker = root.join("executed");
    let worker = root.join("worker");
    std::fs::write(
        &worker,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    let result = DaemonPipeline::open_reference(
        &root,
        &runtime,
        &worker,
        FixtureCapture::default(),
        Profile::Default,
        vec![],
        Deadline(Instant::now() + Duration::from_secs(2)),
    );
    assert!(result.is_err());
    assert!(!marker.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fixture_pipeline_does_not_replace_pending_audio() {
    use vold::{capture::CaptureSource, pipeline::FixtureCapture};
    let mut source = FixtureCapture::default();
    source.set_samples(vec![10, 20]).unwrap();
    assert!(source.set_samples(vec![30]).is_err());
    source.start().unwrap();
    assert_eq!(source.finish().unwrap(), vec![10, 20]);
}

#[test]
fn reference_cli_rejects_incomplete_arguments_without_echoing_them() {
    let output = Command::new(env!("CARGO_BIN_EXE_vold"))
        .args(["--reference-pcm", "private-test-canary"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private-test-canary"));
    assert!(output.stdout.is_empty());
}

#[test]
fn worker_recovery_is_independent_and_caps_backoff_until_reset() {
    use std::time::{Duration, Instant};
    use vold::supervision::WorkerRecovery;
    let now = Instant::now();
    let mut asr = WorkerRecovery::default();
    let mut llama = WorkerRecovery::default();
    for (n, secs) in [1, 2, 4, 8].into_iter().enumerate() {
        llama.record_crash(now + Duration::from_millis(n as u64));
        assert!(!llama.may_start(now + Duration::from_millis(n as u64)));
        assert!(llama.may_start(now + Duration::from_millis(n as u64) + Duration::from_secs(secs)));
        assert!(asr.may_start(now));
    }
    llama.record_crash(now + Duration::from_secs(1));
    assert!(llama.is_open());
    assert!(!llama.may_start(now + Duration::from_secs(3600)));
    asr.record_crash(now);
    llama.reset();
    assert!(llama.may_start(now));
    assert!(!asr.may_start(now));
}

#[test]
fn private_result_stream_is_not_inherited_by_child() {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    use vold::pipeline::private_result_stream;
    let root = home();
    let path = root.join("result");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    let fd = file.as_raw_fd();
    assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETFD, 0) }, 0);
    let _result = private_result_stream(file).unwrap();
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("test ! -e /proc/self/fd/{fd}"))
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn reference_profile_selector_accepts_only_srs_profiles() {
    use vold::{cleanup::Profile, pipeline::reference_profile};
    assert_eq!(reference_profile("default"), Some(Profile::Default));
    assert_eq!(reference_profile("code"), Some(Profile::Code));
    assert_eq!(reference_profile("prompt"), Some(Profile::Prompt));
    assert_eq!(reference_profile("document"), Some(Profile::Document));
    assert_eq!(reference_profile("Code"), None);
    assert_eq!(reference_profile("default\n"), None);
}

#[test]
fn reference_runner_keeps_one_worker_for_two_scored_utterances() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::SpeechDetector,
        cleanup::Profile,
        pipeline::{DaemonPipeline, FixtureCapture, ReferenceRunner},
        supervision::Deadline,
    };
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    std::fs::write(&script, r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
q=json.loads(f.readline());assert q['op']=='warmup';f.write(b'{"op":"warmup","status":"ready"}\n')
for _ in range(2):
 q=json.loads(f.readline());assert q['op']=='transcribe';f.write(json.dumps({'status':'ok','utterance_id':q['utterance_id'],'text':'raw words','latency_ms':1}).encode()+b'\n')
f.readline()
"##).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(3));
    let pipeline = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        FixtureCapture::default(),
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    let mut runner = ReferenceRunner::new(pipeline);
    let silence = runner.process(1, vec![0; 100], deadline()).unwrap();
    assert_eq!(silence.status, "no_speech");
    assert!(silence.raw_asr.is_none());
    assert!(silence.stop_to_stage2_done_us.is_none());
    assert!(silence.chunk_durations_us.is_none());
    for id in [2, 3] {
        let result = runner.process(id, vec![1; 2400], deadline()).unwrap();
        assert_eq!(result.utterance_id, id);
        assert_eq!(result.raw_asr.as_deref(), Some("raw words"));
        assert!(result.text.is_some());
        assert_eq!(result.status, "delivered");
        assert_eq!(result.post_vad_ms, 150);
        assert!(result.fallback_reason.is_some());
        assert_eq!(result.total_chunks, 1);
        assert_eq!(result.fallback_chunks, 1);
        assert!(result.stop_to_stage2_done_us.is_some());
        assert!(result.stop_to_stage2_done_us.unwrap() <= result.stop_to_terminal_ms * 1000 + 999);
        assert!(result.chunk_durations_us.is_none());
        let wire = serde_json::to_value(&result).unwrap();
        assert!(wire["stop_to_stage2_done_us"].is_number());
        assert!(wire["chunk_durations_us"].is_null());
    }
    let silence = runner.process(4, vec![0; 100], deadline()).unwrap();
    assert_eq!(silence.status, "no_speech");
    assert!(silence.stop_to_stage2_done_us.is_none());
    assert!(silence.chunk_durations_us.is_none());
    runner.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_recovers_asr_exit_while_idle_without_a_new_trigger() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    let stop = root.join("stop");
    let restarted = root.join("restarted");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
stop={:?};restarted={:?};q=json.loads(f.readline());f.write(b'{{"op":"warmup","status":"ready"}}\n')
if os.path.exists(stop):
 open(restarted,'w').close();f.readline()
else:
 q=json.loads(f.readline());f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'ok','latency_ms':1}}).encode()+b'\n')
 while not os.path.exists(stop):time.sleep(.005)
"##,
        stop.to_str().unwrap(),
        restarted.to_str().unwrap()
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    daemon.start(900, deadline()).unwrap();
    assert!(matches!(
        daemon
            .finish_dictation(900, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    std::fs::write(stop, b"go").unwrap();
    let until = Instant::now() + Duration::from_secs(4);
    while !restarted.exists() && Instant::now() < until {
        daemon.tick(Instant::now(), deadline()).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(restarted.exists());
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_unloads_after_idle_and_rewarms_for_next_capture() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    std::fs::write(&script, r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
for op in ['warmup','transcribe','unload','warmup','transcribe']:
 q=json.loads(f.readline());assert q['op']==op
 if op=='transcribe': f.write(json.dumps({'status':'ok','utterance_id':q['utterance_id'],'text':'ok','latency_ms':1}).encode()+b'\n')
 else: f.write(json.dumps({'op':op,'status':'ok' if op=='unload' else 'ready'}).encode()+b'\n')
f.readline()
"##).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    daemon.start(901, deadline()).unwrap();
    assert!(matches!(
        daemon
            .finish_dictation(901, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    daemon
        .tick(Instant::now() + Duration::from_secs(601), deadline())
        .unwrap();
    daemon.start(902, deadline()).unwrap();
    assert!(matches!(
        daemon
            .finish_dictation(902, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_discards_active_capture_when_warmup_reports_cuda_failure() {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source(Arc<AtomicBool>);
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            panic!("capture should be discarded")
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            self.0.store(true, Ordering::SeqCst);
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    std::fs::write(&script, r##"#!/usr/sbin/python3
import os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0);f.readline();f.write(b'{"op":"warmup","status":"error","code":"CUDA_OOM","message":"redacted"}\n');f.readline()
"##).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source(cancelled.clone()),
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    assert!(matches!(
        daemon.start(910, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    let until = Instant::now() + Duration::from_secs(2);
    let result = loop {
        daemon.tick(Instant::now(), deadline()).unwrap();
        if let Some(value) = daemon.take_terminal() {
            break value;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(result.0, 910);
    assert!(matches!(result.1, StageOutcome::CudaUnavailable));
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(matches!(
        daemon.start(911, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn private_result_stream_accepts_only_private_file_or_pipe() {
    use std::{
        fs::OpenOptions,
        os::{
            fd::{FromRawFd, OwnedFd},
            unix::{
                fs::{OpenOptionsExt, PermissionsExt},
                net::UnixStream,
            },
        },
    };
    use vold::pipeline::private_result_stream;
    let root = home();
    let private = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join("private"))
        .unwrap();
    assert!(private_result_stream(private).is_ok());
    let public_path = root.join("public");
    let public = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&public_path)
        .unwrap();
    std::fs::set_permissions(&public_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(private_result_stream(public).is_err());
    let mut pair = [0; 2];
    assert_eq!(unsafe { libc::pipe(pair.as_mut_ptr()) }, 0);
    let read = unsafe { OwnedFd::from_raw_fd(pair[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(pair[1]) };
    assert!(private_result_stream(write.into()).is_ok());
    drop(read);
    let fifo = root.join("public-fifo");
    let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    std::fs::set_permissions(&fifo, std::fs::Permissions::from_mode(0o666)).unwrap();
    let public_fifo = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    assert!(private_result_stream(public_fifo).is_err());
    let (socket, _) = UnixStream::pair().unwrap();
    let socket: OwnedFd = socket.into();
    assert!(private_result_stream(socket.into()).is_err());
    for fd in [1, 2] {
        let duplicate = unsafe { libc::dup(fd) };
        assert!(duplicate >= 0);
        let duplicate = unsafe { OwnedFd::from_raw_fd(duplicate) };
        assert!(private_result_stream(duplicate.into()).is_err());
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_reports_capture_device_unavailable_and_disconnect() {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source(Arc<AtomicBool>);
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            if self.0.swap(false, Ordering::SeqCst) {
                Err(SourceError::Unavailable)
            } else {
                Ok(())
            }
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Err(SourceError::Disconnected)
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, s: &[i16]) -> Result<Vec<i16>, String> {
            Ok(s.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    std::fs::write(&script,r##"#!/usr/sbin/python3
import os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0);f.readline();f.write(b'{"op":"warmup","status":"ready"}\n');f.readline()
"##).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source(Arc::new(AtomicBool::new(true))),
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    assert!(matches!(
        daemon.start(920, deadline()).unwrap(),
        StartOutcome::MicUnavailable
    ));
    assert!(matches!(
        daemon.start(921, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    assert!(matches!(
        daemon
            .finish_dictation(921, &StageCancellation::default())
            .unwrap(),
        StageOutcome::DeviceDisconnected
    ));
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancellation_remains_responsive_while_stage_two_readiness_is_pending() {
    use std::{
        os::unix::net::UnixStream,
        sync::{mpsc, Arc},
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{AsrSession, Deadline},
    };
    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(930, &[1], Duration::from_secs(1)).unwrap();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child=Command::new("/bin/sh").arg("-c").arg("IFS= read -r x; printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":930,\"text\":\"test\",\"latency_ms\":1}'; IFS= read -r x").stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let stage = StagePipeline::new(
        AsrSession::new(child, parent),
        MemoryDestination::default(),
        Profile::Default,
        vec![],
        root.join("llm.sock"),
    );
    let cancel = Arc::new(StageCancellation::default());
    let thread_cancel = cancel.clone();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut stage = stage;
        let result = stage
            .dictate_with(
                lease,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &thread_cancel,
                || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    LlmAvailability::Unavailable
                },
            )
            .unwrap();
        stage.terminate().unwrap();
        (result, stage.destination().completions.len())
    });
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let before = Instant::now();
    cancel.cancel().unwrap();
    assert!(before.elapsed() < Duration::from_millis(100));
    release_tx.send(()).unwrap();
    let (outcome, count) = worker.join().unwrap();
    assert!(matches!(outcome, StageOutcome::Cancelled));
    assert_eq!(count, 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_recovers_asr_exit_after_idle_unload_once() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    let stop = root.join("stop");
    let restarted = root.join("restarted");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
stop={:?};restarted={:?};q=json.loads(f.readline());f.write(b'{{"op":"warmup","status":"ready"}}\n')
if os.path.exists(stop):
 open(restarted,'w').close();f.readline()
else:
 q=json.loads(f.readline());f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'ok','latency_ms':1}}).encode()+b'\n')
 q=json.loads(f.readline());assert q['op']=='unload';f.write(b'{{"op":"unload","status":"ok"}}\n')
 while not os.path.exists(stop):time.sleep(.005)
"##,
        stop.to_str().unwrap(),
        restarted.to_str().unwrap()
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    daemon.start(900, deadline()).unwrap();
    assert!(matches!(
        daemon
            .finish_dictation(900, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    daemon.idle_unload(deadline()).unwrap();
    std::fs::write(stop, b"go").unwrap();
    let until = Instant::now() + Duration::from_secs(4);
    while !restarted.exists() && Instant::now() < until {
        daemon.tick(Instant::now(), deadline()).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(restarted.exists());
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_reports_cuda_failure_even_when_capture_cancel_fails() {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source(Arc<AtomicBool>);
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            panic!("capture should be discarded")
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            self.0.store(true, Ordering::SeqCst);
            Err(SourceError::Disconnected)
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    std::fs::write(&script, r##"#!/usr/sbin/python3
import os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0);f.readline();f.write(b'{"op":"warmup","status":"error","code":"CUDA_OOM","message":"redacted"}\n');f.readline()
"##).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source(cancelled.clone()),
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    assert!(matches!(
        daemon.start(910, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    let until = Instant::now() + Duration::from_secs(2);
    let result = loop {
        daemon.tick(Instant::now(), deadline()).unwrap();
        if let Some(value) = daemon.take_terminal() {
            break value;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(result.0, 910);
    assert!(matches!(result.1, StageOutcome::CudaUnavailable));
    assert!(cancelled.load(Ordering::SeqCst));
    assert!(matches!(
        daemon.start(911, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_prewarm_starts_asr_without_notice_and_start_reuses_inflight_task() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, PipelineNotice, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let warmup_started = root.join("warmup-started");
    let warmup_release = root.join("warmup-release");
    let warmup_count = root.join("warmup-count");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
q=json.loads(f.readline());assert q['op']=='warmup'
with open({count:?},'a') as cf: cf.write('1\n')
open({started:?},'w').close()
while not os.path.exists({release:?}): time.sleep(0.01)
f.write(b'{{"op":"warmup","status":"ready"}}\n')
q=json.loads(f.readline());assert q['op']=='transcribe'
f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'warmed','latency_ms':1}}).encode()+b'\n')
f.readline()
"##,
        count = warmup_count.to_str().unwrap(),
        started = warmup_started.to_str().unwrap(),
        release = warmup_release.to_str().unwrap(),
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(3));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();

    // Prewarm starts ASR non-blockingly with no active utterance and no spurious notice.
    daemon.prewarm(deadline(), false).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while !warmup_started.exists() {
        assert!(Instant::now() < until, "prewarm did not start ASR warmup");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(daemon.take_notices().is_empty());

    // A trigger arriving mid-prewarm reuses the in-flight task and emits ColdWarmup.
    assert!(matches!(
        daemon.start(950, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    let start_notices = daemon.take_notices();
    assert_eq!(start_notices, vec![PipelineNotice::ColdWarmup(950)]);

    daemon.set_context(
        Profile::Default,
        vec![vold::cleanup::Entry::learned("warmed", "ready")],
    );
    // Release the warmup and verify only one warmup ran and the utterance finishes cleanly.
    std::fs::write(&warmup_release, b"go").unwrap();
    assert!(matches!(
        daemon
            .finish_dictation(950, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    assert_eq!(daemon.take_completion().unwrap().1.trim(), "ready");
    let finish_notices = daemon.take_notices();
    assert!(finish_notices.contains(&PipelineNotice::Cleared(950)));
    assert_eq!(
        std::fs::read_to_string(&warmup_count)
            .unwrap()
            .lines()
            .count(),
        1
    );
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_prewarm_transient_fault_does_not_poison_next_trigger() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let fail_once = root.join("fail-once");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
q=json.loads(f.readline());assert q['op']=='warmup'
if not os.path.exists({marker:?}):
 open({marker:?},'w').close()
 f.write(b'{{"op":"warmup","status":"error","code":"CUDA_OOM","message":"transient"}}\n')
else:
 f.write(b'{{"op":"warmup","status":"ready"}}\n')
q=json.loads(f.readline())
if q['op']=='warmup':
 f.write(b'{{"op":"warmup","status":"ready"}}\n')
 q=json.loads(f.readline())
assert q['op']=='transcribe'
f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'recovered','latency_ms':1}}).encode()+b'\n')
f.readline()
"##,
        marker = fail_once.to_str().unwrap(),
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(3));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();

    daemon.prewarm(deadline(), false).unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while !fail_once.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Give poll_workers a moment to reap the failed idle prewarm task.
    std::thread::sleep(Duration::from_millis(50));
    daemon.poll().unwrap();
    assert!(daemon.take_terminal().is_none());

    assert_eq!(daemon.worker_health(Instant::now()).0, "retrying");
    // The next unrelated trigger must NOT be poisoned by the idle prewarm fault.
    assert!(matches!(
        daemon.start(951, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    let outcome = daemon
        .finish_dictation(951, &StageCancellation::default())
        .unwrap();
    assert!(
        matches!(outcome, StageOutcome::Delivered { .. }),
        "expected Delivered after transient idle prewarm fault"
    );
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_idle_unload_builder_honors_custom_and_disabled_timeout() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let unload_log = root.join("unloads");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
while True:
 line=f.readline()
 if not line: break
 q=json.loads(line)
 if q['op']=='warmup': f.write(b'{{"op":"warmup","status":"ready"}}\n')
 elif q['op']=='unload':
  with open({log:?},'a') as lf: lf.write('unload\n')
  f.write(b'{{"op":"unload","status":"ok"}}\n')
 elif q['op']=='transcribe':
  f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'ok','latency_ms':1}}).encode()+b'\n')
 else:
  break
"##,
        log = unload_log.to_str().unwrap(),
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));

    // Disabled idle unload (`None`) does not unload even well past 600s.
    let mut disabled = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap()
    .with_idle_unload(None);
    disabled.start(960, deadline()).unwrap();
    assert!(matches!(
        disabled
            .finish_dictation(960, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    disabled
        .tick(Instant::now() + Duration::from_secs(3600), deadline())
        .unwrap();
    assert!(!unload_log.exists(), "None idle_unload must not unload");
    disabled.shutdown().unwrap();
    drop(disabled);

    // Custom short idle unload (`Some(5s)`) unloads once 6s have elapsed.
    let mut custom = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap()
    .with_idle_unload(Some(Duration::from_secs(5)));
    custom.start(961, deadline()).unwrap();
    assert!(matches!(
        custom
            .finish_dictation(961, &StageCancellation::default())
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    custom
        .tick(Instant::now() + Duration::from_secs(6), deadline())
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&unload_log)
            .unwrap()
            .lines()
            .count(),
        1
    );
    custom.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_prewarm_controls_llm_startup_flag() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::DaemonPipeline,
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    std::fs::write(
        &script,
        r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
while True:
 line=f.readline()
 if not line: break
 q=json.loads(line)
 if q['op']=='warmup': f.write(b'{"op":"warmup","status":"ready"}\n')
 else: break
"##,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let deadline = || Deadline(Instant::now() + Duration::from_secs(3));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();

    // `enable_llm = false` must NOT initiate LLM startup.
    daemon.prewarm(deadline(), false).unwrap();
    assert!(!daemon.llama_desired());
    assert!(daemon.take_notices().is_empty());

    // `enable_llm = true` MUST initiate LLM startup without emitting a notice.
    daemon.prewarm(deadline(), true).unwrap();
    assert!(daemon.llama_desired());
    assert!(daemon.take_notices().is_empty());
    assert!(daemon.take_terminal().is_none());

    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn daemon_prewarm_timeout_and_crash_do_not_poison_next_trigger() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }

    // 1. Timeout during idle background prewarm.
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let timeout_marker = root.join("timed-out-once");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
q=json.loads(f.readline());assert q['op']=='warmup'
if not os.path.exists({marker:?}):
 open({marker:?},'w').close()
 time.sleep(5)
else:
 f.write(b'{{"op":"warmup","status":"ready"}}\n')
 q=json.loads(f.readline());assert q['op']=='transcribe'
 f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'after-timeout','latency_ms':1}}).encode()+b'\n')
 f.readline()
"##,
        marker = timeout_marker.to_str().unwrap(),
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        Deadline(Instant::now() + Duration::from_secs(3)),
    )
    .unwrap();
    daemon
        .prewarm(Deadline(Instant::now() + Duration::from_millis(120)), false)
        .unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while !timeout_marker.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Wait past the warmup deadline (120 ms) plus the 450 ms cancel grace period.
    std::thread::sleep(Duration::from_millis(800));
    daemon.poll().unwrap();
    assert!(daemon.take_terminal().is_none());

    assert!(matches!(
        daemon
            .start(952, Deadline(Instant::now() + Duration::from_secs(4)))
            .unwrap(),
        StartOutcome::Recording
    ));
    let outcome = daemon
        .finish_dictation(952, &StageCancellation::default())
        .unwrap();
    assert!(
        matches!(outcome, StageOutcome::Delivered { .. }),
        "expected Delivered after idle prewarm timeout"
    );
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();

    // 2. Worker crash (immediate exit) during idle background prewarm.
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let crash_marker = root.join("crashed-once");
    let script = root.join("asr");
    let code = format!(
        r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
q=json.loads(f.readline());assert q['op']=='warmup'
if not os.path.exists({marker:?}):
 open({marker:?},'w').close()
 os._exit(1)
else:
 f.write(b'{{"op":"warmup","status":"ready"}}\n')
 q=json.loads(f.readline());assert q['op']=='transcribe'
 f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'after-crash','latency_ms':1}}).encode()+b'\n')
 f.readline()
"##,
        marker = crash_marker.to_str().unwrap(),
    );
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source,
        Vad,
        Profile::Default,
        vec![],
        Deadline(Instant::now() + Duration::from_secs(3)),
    )
    .unwrap();
    daemon
        .prewarm(Deadline(Instant::now() + Duration::from_secs(2)), false)
        .unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while !crash_marker.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    daemon.poll().unwrap();
    assert!(daemon.take_terminal().is_none());

    assert!(matches!(
        daemon
            .start(953, Deadline(Instant::now() + Duration::from_secs(4)))
            .unwrap(),
        StartOutcome::Recording
    ));
    let outcome = daemon
        .finish_dictation(953, &StageCancellation::default())
        .unwrap();
    assert!(
        matches!(outcome, StageOutcome::Delivered { .. }),
        "expected Delivered after idle prewarm crash"
    );
    daemon.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn config_validate_rejects_zero_warmup_timeout_and_keeps_default() {
    let mut cfg = vold::config::VoldConfig::default();
    assert_eq!(cfg.asr.warmup_timeout_ms, 10_000);
    assert!(cfg.validate().is_ok());
    cfg.asr.warmup_timeout_ms = 0;
    assert!(cfg.validate().is_err());
}

mod recovery_regressions {
    use super::home;
    use std::{
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome},
        supervision::Deadline,
    };
    struct Source;
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![1; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    fn fixture() -> (PathBuf, PathBuf, PathBuf, DaemonPipeline<Source, Vad>) {
        let root = home();
        let runtime = root.join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("asr");
        let marker = root.join("first");
        let launches = root.join("launches");
        let code = format!(
            r##"#!/usr/sbin/python3
import json,os,socket
open({launches:?},'a').write('launch\n')
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
f.readline();f.write(b'{{"op":"warmup","status":"ready"}}\n');q=json.loads(f.readline())
if not os.path.exists({marker:?}):
 open({marker:?},'w').close()
else:
 f.write(json.dumps({{'status':'ok','utterance_id':q['utterance_id'],'text':'recovered','latency_ms':1}}).encode()+b'\n');f.readline()
"##,
            marker = marker.to_str().unwrap(),
            launches = launches.to_str().unwrap()
        );
        std::fs::write(&script, code).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let daemon = DaemonPipeline::open(
            &root,
            &runtime,
            &script,
            Source,
            Vad,
            Profile::Default,
            vec![],
            deadline(),
        )
        .unwrap();
        (root, script, launches, daemon)
    }
    fn deadline() -> Deadline {
        Deadline(Instant::now() + Duration::from_secs(2))
    }

    #[test]
    fn test_ac7_shutdown_cancels_hung_warmup_before_deadline() {
        let root = home();
        let runtime = root.join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("asr");
        let marker = root.join("warmup");
        let pidfile = root.join("pid");
        let code = format!(
            r##"#!/usr/sbin/python3
import os,socket,time
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0)
open({pid:?},'w').write(str(os.getpid()))
f.readline();open({marker:?},'w').close();time.sleep(10)
"##,
            pid = pidfile.to_str().unwrap(),
            marker = marker.to_str().unwrap()
        );
        std::fs::write(&script, code).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut daemon = DaemonPipeline::open(
            &root,
            &runtime,
            &script,
            Source,
            Vad,
            Profile::Default,
            vec![],
            Deadline(Instant::now() + Duration::from_secs(3)),
        )
        .unwrap();
        daemon
            .prewarm(Deadline(Instant::now() + Duration::from_secs(3)), false)
            .unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !marker.exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        let pid: libc::pid_t = std::fs::read_to_string(pidfile).unwrap().parse().unwrap();
        let before = Instant::now();
        daemon.shutdown().unwrap();
        let elapsed = before.elapsed();
        let gone = unsafe { libc::kill(pid, 0) } == -1;
        std::fs::remove_dir_all(root).unwrap();
        assert!(gone);
        assert!(elapsed < Duration::from_millis(800));
    }

    #[test]
    fn test_ac5_inference_disconnect_recovers_next_dictation() {
        let (root, _script, _launches, mut daemon) = fixture();
        daemon.start(900, deadline()).unwrap();
        let first = daemon.finish_dictation(900, &StageCancellation::default());
        assert!(!matches!(first, Ok(StageOutcome::Delivered { .. })));
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            daemon.tick(Instant::now(), deadline()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        daemon.start(901, deadline()).unwrap();
        let second = daemon.finish_dictation(901, &StageCancellation::default());
        assert!(matches!(second, Ok(StageOutcome::Delivered { .. })));
        daemon.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_ac6_expired_retry_deadlines_do_not_count_as_worker_crashes() {
        let (root, _script, launches, mut daemon) = fixture();
        daemon.start(900, deadline()).unwrap();
        let first = daemon.finish_dictation(900, &StageCancellation::default());
        assert!(!matches!(first, Ok(StageOutcome::Delivered { .. })));
        for id in 901..905 {
            let short = Deadline(Instant::now() + Duration::from_millis(5));
            let start = daemon.start(id, short).unwrap();
            assert_eq!(
                std::fs::read_to_string(&launches).unwrap().lines().count(),
                1
            );
            assert!(!matches!(start, StartOutcome::AsrCrashed));
            assert!(matches!(start, StartOutcome::Recording));
            let _ = daemon.finish_dictation(id, &StageCancellation::default());
        }
        std::thread::sleep(Duration::from_millis(1100));
        assert!(matches!(
            daemon.start(905, deadline()).unwrap(),
            StartOutcome::Recording
        ));
        assert!(matches!(
            daemon.finish_dictation(905, &StageCancellation::default()),
            Ok(StageOutcome::Delivered { .. })
        ));
        daemon.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_ac5_reopens_after_temporary_worker_launch_failure() {
        let (root, script, _launches, mut daemon) = fixture();
        daemon.start(900, deadline()).unwrap();
        let first = daemon.finish_dictation(900, &StageCancellation::default());
        assert!(!matches!(first, Ok(StageOutcome::Delivered { .. })));
        let saved = root.join("asr.saved");
        std::fs::rename(&script, &saved).unwrap();
        let failed = root.join("failed-launch");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", failed.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        daemon.tick(Instant::now(), deadline()).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while !failed.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(failed.exists());
        let settled = Instant::now() + Duration::from_secs(3);
        while daemon.destination().is_none() && Instant::now() < settled {
            daemon.poll().unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(daemon.destination().is_some());
        std::fs::rename(&saved, &script).unwrap();
        daemon.reset_asr_breaker();
        daemon.start(901, deadline()).unwrap();
        let second = daemon.finish_dictation(901, &StageCancellation::default());
        assert!(matches!(second, Ok(StageOutcome::Delivered { .. })));
        daemon.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_ac5_retry_timeout_does_not_delay_recovery() {
        let (root, _script, launches, mut daemon) = fixture();
        daemon.start(900, deadline()).unwrap();
        let first = daemon.finish_dictation(900, &StageCancellation::default());
        assert!(!matches!(first, Ok(StageOutcome::Delivered { .. })));
        let short = Deadline(Instant::now() + Duration::from_millis(5));
        assert!(matches!(
            daemon.start(901, short).unwrap(),
            StartOutcome::Recording
        ));
        let _ = daemon.finish_dictation(901, &StageCancellation::default());
        assert_eq!(
            std::fs::read_to_string(&launches).unwrap().lines().count(),
            1
        );
        std::thread::sleep(Duration::from_millis(1100));
        let retry = Deadline(Instant::now() + Duration::from_millis(700));
        assert!(matches!(
            daemon.start(902, retry).unwrap(),
            StartOutcome::Recording
        ));
        let result = daemon.finish_dictation(902, &StageCancellation::default());
        assert!(matches!(result, Ok(StageOutcome::Delivered { .. })));
        daemon.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn recovery_empty_transcript() {
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use vold::{
        capture::PcmStore,
        cleanup::{LlmAvailability, Profile},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
        supervision::{AsrSession, Deadline},
    };

    let root = home();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(50, &[1], Duration::from_secs(1)).unwrap();
    let pcm = lease.worker_path().to_owned();
    let (parent, socket) = UnixStream::pair().unwrap();
    let input: std::os::fd::OwnedFd = socket.try_clone().unwrap().into();
    let output: std::os::fd::OwnedFd = socket.into();
    let child = Command::new("/bin/sh").arg("-c").arg("IFS= read -r request; printf '%s\\n' '{\"status\":\"ok\",\"utterance_id\":50,\"text\":\"   \",\"latency_ms\":1}'; IFS= read -r stop")
        .stdin(std::process::Stdio::from(input)).stdout(std::process::Stdio::from(output)).spawn().unwrap();
    let mut pipeline = StagePipeline::new(
        AsrSession::new(child, parent),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        root.join("absent.sock"),
    );
    let outcome = pipeline
        .dictate(
            lease,
            LlmAvailability::Unavailable,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default(),
        )
        .unwrap();
    assert!(!matches!(outcome, StageOutcome::Delivered { .. }));
    assert!(pipeline.destination().completions.is_empty());
    assert!(!pcm.exists());
    pipeline.terminate().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn recovery_failed_cancel_releases_capture() {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };
    use vold::{
        capture::{CaptureSource, SourceError, SpeechDetector},
        cleanup::Profile,
        pipeline::{DaemonPipeline, StageCancellation, StartOutcome},
        supervision::Deadline,
    };
    struct Source(Arc<AtomicBool>);
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            panic!("capture should be discarded")
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            self.0.store(true, Ordering::SeqCst);
            Err(SourceError::Disconnected)
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = home();
    let runtime = root.join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let script = root.join("asr");
    std::fs::write(&script, r##"#!/usr/sbin/python3
import os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock';s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1);c,_=s.accept();f=c.makefile('rwb',buffering=0);f.readline();f.readline()
"##).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    let mut daemon = DaemonPipeline::open(
        &root,
        &runtime,
        &script,
        Source(cancelled.clone()),
        Vad,
        Profile::Default,
        vec![],
        deadline(),
    )
    .unwrap();
    assert!(matches!(
        daemon.start(910, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    assert!(daemon
        .cancel_capture(910, &StageCancellation::default())
        .is_err());
    assert!(matches!(
        daemon.start(911, deadline()).unwrap(),
        StartOutcome::Recording
    ));
    drop(daemon);
    std::fs::remove_dir_all(root).unwrap();
}
