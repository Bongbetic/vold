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
    assert!(line.contains("\"code\":\"ASR_FAILED\""));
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
