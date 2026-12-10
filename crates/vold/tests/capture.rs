use vold::capture::accounting::{CaptureBuffer, PushResult, Submission};

#[test]
fn limits_audio_to_the_configured_sample_cap() {
    let mut capture = CaptureBuffer::new(10, 20).unwrap();
    assert_eq!(capture.push(&[1; 49]), PushResult { full: false });
    assert_eq!(capture.push(&[2]), PushResult { full: false });
    assert_eq!(capture.push(&[3; 200]), PushResult { full: true });
    assert_eq!(capture.samples().len(), 200);
    assert_eq!(capture.push(&[4]), PushResult { full: true });
}

#[test]
fn post_vad_threshold_uses_speech_samples_not_recording_length() {
    let mut capture = CaptureBuffer::new(1000, 2).unwrap();
    capture.push(&[0; 200]);
    assert_eq!(capture.submission(149), Submission::NoSpeech);
    assert_eq!(capture.submission(150), Submission::Speech);
}

#[test]
fn invalid_limits_fail() {
    assert!(CaptureBuffer::new(0, 1).is_none());
    assert!(CaptureBuffer::new(10, 0).is_none());
}

#[test]
fn device_deadline_disconnect_and_recovery() {
    use std::time::{Duration, Instant};
    use vold::capture::{CaptureEvent, CaptureSession, DeviceEvent};
    let start = Instant::now();
    let mut session = CaptureSession::new(Duration::from_secs(20));
    assert_eq!(
        session.begin(start, false),
        Err(CaptureEvent::MicUnavailable)
    );
    session.begin(start, true).unwrap();
    assert_eq!(
        session.tick(start + Duration::from_millis(500)),
        Some(CaptureEvent::MicUnavailable)
    );
    session.begin(start, true).unwrap();
    assert_eq!(
        session.device(DeviceEvent::Started, start + Duration::from_millis(499)),
        None
    );
    assert_eq!(
        session.device(
            DeviceEvent::Disconnected,
            start + Duration::from_millis(500)
        ),
        Some(CaptureEvent::DeviceDisconnected)
    );
    session.begin(start, true).unwrap();
    assert_eq!(session.device(DeviceEvent::Started, start), None);
    assert_eq!(
        session.tick(start + Duration::from_secs(5)),
        Some(CaptureEvent::Warning)
    );
    assert_eq!(session.tick(start + Duration::from_secs(6)), None);
    assert_eq!(
        session.tick(start + Duration::from_secs(20)),
        Some(CaptureEvent::AutoSubmit)
    );
}

#[test]
fn owned_pcm_is_private_and_cleans_up_without_touching_other_files() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use vold::capture::PcmStore;
    let root = std::env::temp_dir().join(format!("vold-pcm-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let other = store.directory().join("notes.txt");
    std::fs::write(&other, b"keep").unwrap();
    let lease = store
        .create(42, &[1, 2, 3], Duration::from_millis(150))
        .unwrap();
    let path = lease.worker_path().to_owned();
    assert_eq!(
        std::fs::metadata(store.directory())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(lease);
    assert!(!path.exists());
    assert_eq!(std::fs::read(&other).unwrap(), b"keep");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn sweep_preserves_unregistered_files_and_symlinks() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    use vold::capture::PcmStore;
    let root = std::env::temp_dir().join(format!("vold-sweep-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    let owned = store.directory().join("9.pcm");
    let mut opts = std::fs::OpenOptions::new();
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    opts.write(true)
        .create_new(true)
        .mode(0o600)
        .open(&owned)
        .unwrap()
        .write_all(b"audio")
        .unwrap();
    let unrelated = root.join("outside");
    std::fs::write(&unrelated, b"preserve").unwrap();
    symlink(&unrelated, store.directory().join("10.pcm")).unwrap();
    store.sweep().unwrap();
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"preserve");
    std::fs::remove_file(store.directory().join("10.pcm")).unwrap();
    assert_eq!(std::fs::read(&owned).unwrap(), b"audio");
    assert_eq!(std::fs::read(&unrelated).unwrap(), b"preserve");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn lease_cleanup_refuses_replaced_path() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use vold::capture::PcmStore;
    let root = std::env::temp_dir().join(format!("vold-replace-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(8, &[4], Duration::from_secs(1)).unwrap();
    let path = lease.worker_path().to_owned();
    let mut original = std::fs::File::open(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, b"other").unwrap();
    assert!(lease.cleanup().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"other");
    let mut original_bytes = Vec::new();
    std::io::Read::read_to_end(&mut original, &mut original_bytes).unwrap();
    assert_eq!(original_bytes, 4i16.to_le_bytes());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn silero_local_runtime_runs_synthetic_silence() {
    use vold::capture::silero::SileroVad;
    let runtime = std::env::var("VOLD_TEST_ORT_LIBRARY").expect("local ORT library required");
    let model = std::env::var("VOLD_TEST_SILERO_MODEL").expect("local model required");
    let mut vad = SileroVad::open(&runtime, &model).unwrap();
    let probability = vad.probability(&[0.0; 512]).unwrap();
    assert!(probability.is_finite() && (0.0..=1.0).contains(&probability));
    assert!(probability < 0.5);
    let next = vad.probability(&[0.0; 512]).unwrap();
    assert!(next.is_finite() && next < 0.5);
    assert!(vad.speech_samples(&[0; 1025]).unwrap().is_empty());
}

#[cfg(feature = "native-capture")]
#[test]
fn pipewire_chunk_decoding_respects_offset_and_bounds() {
    use vold::capture::pipewire_input::decode_chunk;
    assert_eq!(
        decode_chunk(&[9, 9, 1, 0, 255, 255, 9], 2, 4).unwrap(),
        vec![1, -1]
    );
    assert!(decode_chunk(&[0; 4], 3, 2).is_err());
    assert!(decode_chunk(&[0; 4], 0, 3).is_err());
}

#[test]
fn hard_linked_lease_is_not_overwritten() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use vold::capture::PcmStore;
    let root = std::env::temp_dir().join(format!("vold-links-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let lease = store.create(12, &[1234], Duration::from_secs(1)).unwrap();
    let alias = root.join("alias");
    std::fs::hard_link(lease.worker_path(), &alias).unwrap();
    assert!(lease.cleanup().is_err());
    assert_eq!(std::fs::read(alias).unwrap(), 1234i16.to_le_bytes());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_registered_lease_is_recovered_after_process_exit() {
    use std::{io::Read, os::unix::fs::PermissionsExt, time::Duration};
    use vold::capture::PcmStore;
    if let Ok(root) = std::env::var("VOLD_PCM_CHILD") {
        let store = PcmStore::open(std::path::Path::new(&root)).unwrap();
        store.sweep().unwrap();
        let lease = store
            .create(25, &[0x1234, 0x4567], Duration::from_secs(1))
            .unwrap();
        std::mem::forget(lease);
        std::process::exit(0);
    }
    let root = std::env::temp_dir().join(format!("vold-recover-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "stale_registered_lease_is_recovered_after_process_exit",
        ])
        .env("VOLD_PCM_CHILD", &root)
        .status()
        .unwrap();
    assert!(status.success());
    let path = root.join("vold/tmp/25.pcm");
    let mut observer = std::fs::File::open(&path).unwrap();
    let store = PcmStore::open(&root).unwrap();
    assert!(PcmStore::open(&root).is_err());
    store.sweep().unwrap();
    assert!(!path.exists());
    let mut bytes = Vec::new();
    observer.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, [0; 4]);
    std::fs::remove_dir_all(root).unwrap();
}
