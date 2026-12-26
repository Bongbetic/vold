use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use vold_asr::{serve_connection, Adapter, ProviderError};

struct Synthetic(std::sync::mpsc::Sender<()>);
impl Adapter for Synthetic {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn unload(&mut self) {}
    fn transcribe(&mut self, pcm: &[u8], cancelled: &AtomicBool) -> Result<String, ProviderError> {
        assert_eq!(pcm, &[1, 0, 2, 0]);
        self.0.send(()).unwrap();
        while !cancelled.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok("private text".into())
    }
}
#[test]
fn socket_cancels_running_request_and_keeps_pcm() {
    let root = std::env::temp_dir().join(format!("vold-asr-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(root.join("vold")).unwrap();
    std::fs::set_permissions(root.join("vold"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(root.join("vold/tmp")).unwrap();
    std::fs::set_permissions(
        root.join("vold/tmp"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let path = root.join("vold/tmp/42.pcm");
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut lease = store.create(42, &[1, 2], Duration::from_millis(1)).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let runtime = root.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(Synthetic(started_tx))),
        )
        .unwrap()
    });
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":42,\"pcm_path\":\"{}\"}}",
        path.display()
    )
    .unwrap();
    started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    writeln!(client, "{{\"op\":\"cancel\",\"utterance_id\":42}}").unwrap();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, "{\"status\":\"cancelled\",\"utterance_id\":42}\n");
    assert_eq!(std::fs::read(&path).unwrap(), [1, 0, 2, 0]);
    drop(client);
    worker.join().unwrap();
    lease.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn executable_socket_is_private_and_provider_fails_closed() {
    use std::os::unix::fs::MetadataExt;
    let root = std::env::temp_dir().join(format!("vold-asr-process-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for p in [root.clone(), root.join("vold"), root.join("vold/tmp")] {
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let pcm = root.join("vold/tmp/3.pcm");
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut lease = store.create(3, &[0], Duration::from_millis(1)).unwrap();
    let launch = root.join("vold/worker-one");
    for p in [
        launch.clone(),
        launch.join("loader"),
        launch.join("loader/lib"),
        launch.join("cwd"),
    ] {
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_vold-asr"))
        .env_clear()
        .env("HOME", &root)
        .env("VOLD_ASR_LAUNCH_DIR", &launch)
        .env("LD_LIBRARY_PATH", launch.join("loader/lib"))
        .current_dir(launch.join("cwd"))
        .env("XDG_RUNTIME_DIR", &root)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let socket = root.join("vold/asr.sock");
    let mut connection = None;
    for _ in 0..200 {
        if let Ok(stream) = UnixStream::connect(&socket) {
            connection = Some(stream);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut stream = connection.expect("worker socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    assert_eq!(std::fs::metadata(&socket).unwrap().mode() & 0o7777, 0o600);
    writeln!(stream, "{{\"op\":\"warmup\"}}").unwrap();
    writeln!(stream, "{{\"op\":\"unload\"}}").unwrap();
    writeln!(
        stream,
        "{{\"op\":\"transcribe\",\"utterance_id\":3,\"pcm_path\":\"{}\"}}",
        pcm.display()
    )
    .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"op\":\"warmup\",\"status\":\"error\",\"code\":\"CUDA_INIT_FAILED\",\"message\":\"CUDA provider unavailable\"}\n");
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"op\":\"unload\",\"status\":\"ok\"}\n");
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"status\":\"error\",\"utterance_id\":3,\"code\":\"CUDA_INIT_FAILED\",\"message\":\"CUDA provider unavailable\"}\n");
    child.kill().unwrap();
    child.wait().unwrap();
    let mut diagnostics = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut diagnostics).unwrap();
    assert!(diagnostics.contains("vold-asr-diagnostic stage=generation_store component=0"));
    assert!(!diagnostics.contains(root.to_str().unwrap()));
    lease.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn executable_rejects_untrusted_launch_inputs() {
    let root = std::env::temp_dir().join(format!("vold-launch-invalid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for p in [
        root.clone(),
        root.join("vold"),
        root.join("vold/tmp"),
        root.join("vold/worker"),
        root.join("vold/worker/loader"),
        root.join("vold/worker/loader/lib"),
        root.join("vold/worker/cwd"),
    ] {
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let launch = root.join("vold/worker");
    for case in 0..4 {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_vold-asr"));
        cmd.env_clear()
            .env("HOME", &root)
            .env("XDG_RUNTIME_DIR", &root)
            .env("VOLD_ASR_LAUNCH_DIR", &launch)
            .env(
                "LD_LIBRARY_PATH",
                if case == 0 {
                    format!("{}:", launch.join("loader/lib").display())
                } else {
                    launch.join("loader/lib").display().to_string()
                },
            )
            .current_dir(if case == 1 {
                root.clone()
            } else {
                launch.join("cwd")
            });
        if case == 2 {
            cmd.env("ORT_UNEXPECTED", "1");
        }
        if case == 3 {
            std::fs::write(launch.join("loader/lib/unexpected"), b"x").unwrap();
        }
        let mut child = cmd.spawn().unwrap();
        let mut status = None;
        for _ in 0..100 {
            if let Some(done) = child.try_wait().unwrap() {
                status = Some(done);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if status.is_none() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert!(
            status.is_some_and(|s| !s.success()),
            "case {case} was accepted"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn launch_rejects_loader_separators_and_dynamic_tokens() {
    let root = std::env::temp_dir().join(format!("vold-launch-special-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for p in [root.clone(), root.join("vold"), root.join("vold/tmp")] {
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for name in [
        "worker;unsafe",
        "worker$ORIGIN",
        "worker$LIB",
        "worker$PLATFORM",
    ] {
        let launch = root.join("vold").join(name);
        for p in [
            launch.clone(),
            launch.join("loader"),
            launch.join("loader/lib"),
            launch.join("cwd"),
        ] {
            std::fs::create_dir(&p).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_vold-asr"))
            .env_clear()
            .env("HOME", &root)
            .env("XDG_RUNTIME_DIR", &root)
            .env("VOLD_ASR_LAUNCH_DIR", &launch)
            .env("LD_LIBRARY_PATH", launch.join("loader/lib"))
            .current_dir(launch.join("cwd"))
            .spawn()
            .unwrap();
        let mut status = None;
        for _ in 0..100 {
            if let Some(done) = child.try_wait().unwrap() {
                status = Some(done);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if status.is_none() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert!(
            status.is_some_and(|s| !s.success()),
            "unsafe launch accepted"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

struct SerialFixture {
    started: std::sync::mpsc::Sender<u8>,
    release: std::sync::mpsc::Receiver<()>,
}
impl Adapter for SerialFixture {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn unload(&mut self) {}
    fn transcribe(&mut self, pcm: &[u8], _: &AtomicBool) -> Result<String, ProviderError> {
        self.started.send(pcm[0]).unwrap();
        if pcm[0] == 1 {
            self.release.recv().unwrap();
        }
        Ok(format!("result-{}", pcm[0]))
    }
}
#[test]
fn cancelled_active_request_allows_one_serial_successor() {
    let root = std::env::temp_dir().join(format!("vold-asr-successor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut a = store.create(11, &[1], Duration::from_millis(1)).unwrap();
    let mut b = store.create(12, &[2], Duration::from_millis(1)).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let (started, observed) = std::sync::mpsc::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let runtime = root.clone();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(SerialFixture {
                started,
                release: blocked,
            })),
        )
    });
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":11,\"pcm_path\":\"{}\"}}",
        a.worker_path().display()
    )
    .unwrap();
    assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    writeln!(client, "{{\"op\":\"cancel\",\"utterance_id\":11}}").unwrap();
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":12,\"pcm_path\":\"{}\"}}",
        b.worker_path().display()
    )
    .unwrap();
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":13,\"pcm_path\":\"unused\"}}"
    )
    .unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("\"utterance_id\":13") && line.contains("\"code\":\"BUSY\""));
    assert!(observed.try_recv().is_err());
    release.send(()).unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"status\":\"cancelled\",\"utterance_id\":11}\n");
    assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
    line.clear();
    reader.read_line(&mut line).unwrap();
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(v["utterance_id"] == 12 && v["status"] == "ok" && v["text"] == "result-2");
    drop(reader);
    drop(client);
    worker.join().unwrap().unwrap();
    a.cleanup().unwrap();
    b.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pending_cancellation_preserves_controls_and_never_starts_inference() {
    let root = std::env::temp_dir().join(format!("vold-asr-pending-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut a = store.create(21, &[1], Duration::from_millis(1)).unwrap();
    let mut b = store.create(22, &[2], Duration::from_millis(1)).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let (started, observed) = std::sync::mpsc::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let runtime = root.clone();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(SerialFixture {
                started,
                release: blocked,
            })),
        )
    });
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":21,\"pcm_path\":\"{}\"}}",
        a.worker_path().display()
    )
    .unwrap();
    assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    writeln!(client, "{{\"op\":\"cancel\",\"utterance_id\":21}}").unwrap();
    writeln!(client, "{{\"op\":\"warmup\"}}").unwrap();
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":22,\"pcm_path\":\"{}\"}}",
        b.worker_path().display()
    )
    .unwrap();
    writeln!(client, "{{\"op\":\"unload\"}}").unwrap();
    writeln!(client, "{{\"op\":\"cancel\",\"utterance_id\":22}}").unwrap();
    // Barrier: a third request is rejected only after B and its cancellation arrived.
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":23,\"pcm_path\":\"unused\"}}"
    )
    .unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("\"utterance_id\":23") && line.contains("\"code\":\"BUSY\""));
    release.send(()).unwrap();
    for expected in [
        "{\"status\":\"cancelled\",\"utterance_id\":21}\n",
        "{\"op\":\"warmup\",\"status\":\"ready\"}\n",
        "{\"status\":\"cancelled\",\"utterance_id\":22}\n",
        "{\"op\":\"unload\",\"status\":\"ok\"}\n",
    ] {
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, expected);
    }
    assert!(observed.try_recv().is_err());
    drop(reader);
    drop(client);
    worker.join().unwrap().unwrap();
    a.cleanup().unwrap();
    b.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn disconnect_discards_queued_successor() {
    let root = std::env::temp_dir().join(format!("vold-asr-pending-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut a = store.create(31, &[1], Duration::from_millis(1)).unwrap();
    let mut b = store.create(32, &[2], Duration::from_millis(1)).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let (started, observed) = std::sync::mpsc::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let runtime = root.clone();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(SerialFixture {
                started,
                release: blocked,
            })),
        )
    });
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":31,\"pcm_path\":\"{}\"}}",
        a.worker_path().display()
    )
    .unwrap();
    observed.recv_timeout(Duration::from_secs(2)).unwrap();
    writeln!(client, "{{\"op\":\"cancel\",\"utterance_id\":31}}").unwrap();
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":32,\"pcm_path\":\"{}\"}}",
        b.worker_path().display()
    )
    .unwrap();
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":33,\"pcm_path\":\"unused\"}}"
    )
    .unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("\"utterance_id\":33"));
    drop(reader);
    drop(client);
    worker.join().unwrap().unwrap();
    release.send(()).unwrap();
    assert!(observed.recv_timeout(Duration::from_millis(100)).is_err());
    a.cleanup().unwrap();
    b.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn duplicate_pending_request_closes_connection_without_starting_it() {
    let root =
        std::env::temp_dir().join(format!("vold-asr-pending-duplicate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut a = store.create(41, &[1], Duration::from_millis(1)).unwrap();
    let mut b = store.create(42, &[2], Duration::from_millis(1)).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    let (started, observed) = std::sync::mpsc::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let runtime = root.clone();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(SerialFixture {
                started,
                release: blocked,
            })),
        )
    });
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":41,\"pcm_path\":\"{}\"}}",
        a.worker_path().display()
    )
    .unwrap();
    observed.recv_timeout(Duration::from_secs(2)).unwrap();
    writeln!(client, "{{\"op\":\"cancel\",\"utterance_id\":41}}").unwrap();
    for _ in 0..2 {
        writeln!(
            client,
            "{{\"op\":\"transcribe\",\"utterance_id\":42,\"pcm_path\":\"{}\"}}",
            b.worker_path().display()
        )
        .unwrap();
    }
    assert_eq!(
        worker.join().unwrap().unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    release.send(()).unwrap();
    assert!(observed.recv_timeout(Duration::from_millis(100)).is_err());
    drop(client);
    a.cleanup().unwrap();
    b.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

struct Lifecycle(std::sync::mpsc::Sender<&'static str>);
impl Adapter for Lifecycle {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        self.0.send("warmup").unwrap();
        Ok(())
    }
    fn unload(&mut self) {
        self.0.send("unload").unwrap();
    }
    fn transcribe(&mut self, _: &[u8], _: &AtomicBool) -> Result<String, ProviderError> {
        Ok("synthetic".into())
    }
}
#[test]
fn lifecycle_operations_return_ordered_control_replies() {
    let root = std::env::temp_dir().join(format!("vold-asr-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for p in [root.clone(), root.join("vold"), root.join("vold/tmp")] {
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let (mut client, server) = UnixStream::pair().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let runtime = root.clone();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(Lifecycle(tx))),
        )
        .unwrap()
    });
    writeln!(client, "{{\"op\":\"warmup\"}}").unwrap();
    writeln!(client, "{{\"op\":\"unload\"}}").unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "warmup");
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "unload");
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"op\":\"warmup\",\"status\":\"ready\"}\n");
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"op\":\"unload\",\"status\":\"ok\"}\n");
    drop(reader);
    drop(client);
    worker.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn transport_rejects_forged_or_tampered_capture_proof() {
    use std::io::Read;
    let root = std::env::temp_dir().join(format!("vold-asr-proof-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut lease = store.create(31, &[1, 2], Duration::from_millis(1)).unwrap();
    let path = lease.worker_path().to_owned();
    let record = root.join("vold/pcm-records/31.rec");
    let proof = std::fs::read(&record).unwrap();
    let mut forged = proof.clone();
    forged[16] ^= 1;
    std::fs::write(&record, &forged).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let runtime = root.clone();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(Lifecycle(tx))),
        )
        .unwrap()
    });
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":31,\"pcm_path\":\"{}\"}}",
        path.display()
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("\"code\":\"PCM_READ_FAILED\""));
    assert!(rx.try_recv().is_err());
    drop(client);
    worker.join().unwrap();
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, [1, 0, 2, 0]);
    std::fs::write(&record, &proof).unwrap();
    lease.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn controls_queued_during_inference_are_acknowledged_in_order() {
    let root = std::env::temp_dir().join(format!("vold-asr-ordered-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut lease = store.create(9, &[1, 2], Duration::from_millis(1)).unwrap();
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let runtime = root.clone();
    let worker = std::thread::spawn(move || {
        serve_connection(
            server,
            &runtime,
            Arc::new(std::sync::Mutex::new(Synthetic(tx))),
        )
        .unwrap()
    });
    writeln!(
        client,
        "{{\"op\":\"transcribe\",\"utterance_id\":9,\"pcm_path\":\"{}\"}}",
        lease.worker_path().display()
    )
    .unwrap();
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    writeln!(client, "{{\"op\":\"warmup\"}}").unwrap();
    writeln!(client, "{{\"op\":\"unload\"}}").unwrap();
    writeln!(client, "{{\"op\":\"warmup\"}}").unwrap();
    writeln!(client, "{{\"op\":\"cancel\",\"utterance_id\":9}}").unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    for expected in [
        "{\"status\":\"cancelled\",\"utterance_id\":9}\n",
        "{\"op\":\"warmup\",\"status\":\"ready\"}\n",
        "{\"op\":\"unload\",\"status\":\"ok\"}\n",
        "{\"op\":\"warmup\",\"status\":\"ready\"}\n",
    ] {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, expected);
    }
    drop(reader);
    drop(client);
    worker.join().unwrap();
    lease.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

// Drain the child's entire stderr without retaining raw backend output. Keep only
// known fixed diagnostic records, with bounded line length and record count.
fn collect_qualification_diagnostics(mut input: impl std::io::Read) -> Vec<String> {
    let stages = [
        "generation_store",
        "generation_verify",
        "artifact_path",
        "artifact_metadata",
        "artifact_duplicate",
        "native_view",
        "native_load",
        "maps_read",
        "maps_pinned",
        "maps_cuda_provider",
        "maps_system",
        "tokens_open",
        "tokens_parse",
        "graph_path",
        "core",
        "environment",
        "session_options",
        "ep_registration",
        "session_commit",
        "placement_finish",
        "signature",
    ];
    let mut result = Vec::new();
    let mut current = Vec::new();
    let mut overflow = false;
    let mut buffer = [0u8; 1024];
    while let Ok(count) = input.read(&mut buffer) {
        if count == 0 {
            break;
        }
        for byte in &buffer[..count] {
            if *byte == b'\n' {
                if !overflow {
                    if let Ok(line) = std::str::from_utf8(&current) {
                        if let Some(rest) = line.strip_prefix("vold-asr-diagnostic stage=") {
                            if let Some((stage, number)) = rest.split_once(" component=") {
                                if stages.contains(&stage)
                                    && number
                                        .parse::<usize>()
                                        .is_ok_and(|n| n <= 21 && n.to_string() == number)
                                    && result.len() < 64
                                {
                                    result.push(line.to_owned());
                                }
                            }
                        }
                    }
                }
                current.clear();
                overflow = false;
            } else if current.len() < 128 {
                current.push(*byte);
            } else {
                overflow = true;
            }
        }
    }
    result
}

/// The trusted test parent launches the actual worker using the #7 exec contract.
/// The caller supplies an already provisioned pinned home and a public PCM WAV.
#[test]
#[ignore = "requires an isolated GPU qualification environment and pinned production generation"]
fn production_worker_qualification() {
    use std::os::unix::fs::PermissionsExt;
    let home =
        std::path::PathBuf::from(std::env::var_os("VOLD_PROD_HOME").expect("VOLD_PROD_HOME"));
    let wav = std::fs::read(std::env::var_os("VOLD_PROD_WAV").expect("VOLD_PROD_WAV"))
        .expect("fixture unavailable");
    use sha2::{Digest, Sha256};
    assert!(
        format!("{:x}", Sha256::digest(&wav))
            == "7c28d5a3bea3240509f8e5f4510d53e04fa30589eb5852b099fdbf4b98e4f567",
        "fixture digest mismatch"
    );
    assert!(
        wav.len() >= 44 && &wav[..4] == b"RIFF" && &wav[8..12] == b"WAVE",
        "invalid fixture"
    );
    let mut offset = 12usize;
    let mut audio = None;
    let mut format_ok = false;
    while offset + 8 <= wav.len() {
        let size = u32::from_le_bytes(wav[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let start = offset + 8;
        let end = start.checked_add(size).expect("fixture size");
        assert!(end <= wav.len(), "fixture size");
        if &wav[offset..offset + 4] == b"fmt " && size >= 16 {
            let f = &wav[start..end];
            format_ok = u16::from_le_bytes([f[0], f[1]]) == 1
                && u16::from_le_bytes([f[2], f[3]]) == 1
                && u32::from_le_bytes(f[4..8].try_into().unwrap()) == 16000
                && u16::from_le_bytes([f[14], f[15]]) == 16;
        }
        if &wav[offset..offset + 4] == b"data" {
            audio = Some(&wav[start..end]);
        }
        offset = end + size % 2;
    }
    let pcm = audio.expect("missing fixture PCM");
    assert!(format_ok && pcm.len() % 2 == 0, "fixture format");
    let samples: Vec<i16> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|v| i16::from_le_bytes(*v))
        .collect();
    let root = std::env::temp_dir().join(format!(
        "vold-production-qualification-{}",
        std::process::id()
    ));
    assert!(!root.exists(), "fixture runtime already exists");
    for p in [
        root.clone(),
        root.join("vold"),
        root.join("vold/tmp"),
        root.join("vold/worker"),
        root.join("vold/worker/loader"),
        root.join("vold/worker/loader/lib"),
        root.join("vold/worker/cwd"),
    ] {
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let store = vold::capture::PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut lease = store
        .create(42, &samples, Duration::from_secs(120))
        .unwrap();
    let launch = root.join("vold/worker");
    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = ChildGuard(
        std::process::Command::new(env!("CARGO_BIN_EXE_vold-asr"))
            .env_clear()
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &root)
            .env("VOLD_ASR_LAUNCH_DIR", &launch)
            .env("LD_LIBRARY_PATH", launch.join("loader/lib"))
            .current_dir(launch.join("cwd"))
            .stderr(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let stderr = child.0.stderr.take().unwrap();
    let diagnostics = std::thread::spawn(move || collect_qualification_diagnostics(stderr));
    let socket = root.join("vold/asr.sock");
    let mut stream = None;
    for _ in 0..400 {
        if let Ok(s) = UnixStream::connect(&socket) {
            stream = Some(s);
            break;
        }
        if child.0.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let Some(mut stream) = stream else {
        let _ = child.0.kill();
        let _ = child.0.wait();
        for record in diagnostics.join().unwrap_or_default() {
            eprintln!("{record}");
        }
        panic!("worker did not start");
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(300)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    writeln!(stream, "{{\"op\":\"warmup\"}}").unwrap();
    reader.read_line(&mut line).unwrap();
    if line != "{\"op\":\"warmup\",\"status\":\"ready\"}\n" {
        let parsed: Option<serde_json::Value> = serde_json::from_str(&line).ok();
        let code = match parsed
            .as_ref()
            .and_then(|v| v.get("code"))
            .and_then(|v| v.as_str())
        {
            Some("CUDA_INIT_FAILED") => "CUDA_INIT_FAILED",
            Some("CUDA_OOM") => "CUDA_OOM",
            _ => "UNKNOWN",
        };
        let status = if parsed
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(|v| v.as_str())
            == Some("error")
        {
            "error"
        } else {
            "unknown"
        };
        let _ = child.0.kill();
        let _ = child.0.wait();
        for record in diagnostics.join().unwrap_or_default() {
            eprintln!("{record}");
        }
        panic!("warmup status={status} code={code}");
    }
    line.clear();
    writeln!(
        stream,
        "{{\"op\":\"transcribe\",\"utterance_id\":42,\"pcm_path\":\"{}\"}}",
        root.join("vold/tmp/42.pcm").display()
    )
    .unwrap();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(
        response["status"] == "ok" && response["utterance_id"] == 42,
        "transcription failed"
    );
    let normalized = response["text"]
        .as_str()
        .unwrap_or("")
        .chars()
        .map(|c| {
            if c.is_ascii_alphabetic() || c == '\'' {
                c.to_ascii_uppercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        normalized == "CONCORD RETURNED TO ITS PLACE AMIDST THE TENTS",
        "public fixture transcription mismatch"
    );
    // End each recording with the known clip, including at lengths where
    // FP16 would otherwise mask its last frame or overrun the tensor.
    for frames in [2049usize, 2303, 2503, 2800, 4097, 8193, 8607] {
        let count = (frames - 1) * 160;
        let mut long = vec![0i16; count - samples.len()];
        long.extend_from_slice(&samples);
        let mut long_lease = store
            .create(
                frames as u64,
                &long,
                Duration::from_millis((count / 16) as u64),
            )
            .unwrap();
        let request = serde_json::json!({"op":"transcribe","utterance_id":frames,"pcm_path":long_lease.worker_path()});
        writeln!(stream, "{request}").unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
        long_lease.cleanup().unwrap();
        assert!(
            reply["status"] == "ok" && reply["utterance_id"] == frames,
            "failed at {frames} frames"
        );
        assert!(
            reply["text"]
                .as_str()
                .unwrap()
                .trim_end_matches(|c: char| !c.is_alphabetic())
                .to_ascii_lowercase()
                .ends_with("tents"),
            "missing final word at {frames} frames"
        );
    }
    for (request, expected) in [
        ("unload", "{\"op\":\"unload\",\"status\":\"ok\"}\n"),
        ("warmup", "{\"op\":\"warmup\",\"status\":\"ready\"}\n"),
    ] {
        line.clear();
        writeln!(stream, "{{\"op\":\"{request}\"}}").unwrap();
        reader.read_line(&mut line).unwrap();
        assert!(line == expected, "lifecycle failed");
    }
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    for record in diagnostics.join().unwrap_or_default() {
        eprintln!("{record}");
    }
    lease.cleanup().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn qualification_diagnostics_filter_untrusted_stderr() {
    let input = b"raw secret /private\nvold-asr-diagnostic stage=maps_system component=0\nvold-asr-diagnostic stage=maps_system component=0 extra\nvold-asr-diagnostic stage=unknown component=1\nvold-asr-diagnostic stage=native_load component=99\n";
    assert_eq!(
        collect_qualification_diagnostics(&input[..]),
        ["vold-asr-diagnostic stage=maps_system component=0"]
    );
}
