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

#[test]
fn controller_submits_only_post_vad_speech_and_recovers_from_source_failure() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use vold::capture::{
        Capture, CaptureController, CaptureError, CaptureSource, PcmStore, SourceError,
        SpeechDetector,
    };
    struct Source {
        calls: usize,
    }
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            self.calls += 1;
            if self.calls == 1 {
                Err(SourceError::Unavailable)
            } else {
                Ok(())
            }
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![7; 3000])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
    }
    struct Detector;
    impl SpeechDetector for Detector {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples[..2400].to_vec())
        }
    }
    let root = std::env::temp_dir().join(format!("vold-controller-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut controller = CaptureController::new(Source { calls: 0 }, Detector, store);
    assert!(matches!(
        controller.start(1),
        Err(CaptureError::Source(SourceError::Unavailable))
    ));
    controller.start(2).unwrap();
    let lease = controller.finish(2).unwrap();
    assert_eq!(lease.post_vad_duration(), Duration::from_millis(150));
    assert_eq!(std::fs::read(lease.worker_path()).unwrap().len(), 4800);
    let path = lease.worker_path().to_owned();
    lease.cleanup().unwrap();
    assert!(!path.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn store_rejects_symlink_in_runtime_ancestry() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let root = std::env::temp_dir().join(format!("vold-ancestor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::set_permissions(root.join("real"), std::fs::Permissions::from_mode(0o700)).unwrap();
    symlink(root.join("real"), root.join("link")).unwrap();
    std::fs::create_dir(root.join("real/runtime")).unwrap();
    std::fs::set_permissions(
        root.join("real/runtime"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert!(vold::capture::PcmStore::open(&root.join("link/runtime")).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn silero_detects_locally_synthesized_speech() {
    use std::process::Command;
    use vold::capture::silero::SileroVad;
    let root = std::env::temp_dir().join(format!("vold-speech-fixture-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let wav = root.join("speech.wav");
    let raw = root.join("speech.raw");
    assert!(Command::new("flite")
        .args([
            "-t",
            "The quick brown fox jumps over the lazy dog. This is a test of voice capture.",
            "-o"
        ])
        .arg(&wav)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-ar", "16000", "-ac", "1", "-f", "s16le"])
        .arg(&raw)
        .status()
        .unwrap()
        .success());
    let bytes = std::fs::read(&raw).unwrap();
    let samples: Vec<i16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| i16::from_le_bytes(*x))
        .collect();
    let mut vad = SileroVad::open(
        &std::env::var("VOLD_TEST_ORT_LIBRARY").unwrap(),
        &std::env::var("VOLD_TEST_SILERO_MODEL").unwrap(),
    )
    .unwrap();
    let speech = vad.speech_samples(&samples).unwrap();
    assert!(
        speech.len() >= 2400,
        "synthetic speech retained {} samples",
        speech.len()
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn controller_discards_short_speech_cancel_and_disconnect_without_files() {
    use std::os::unix::fs::PermissionsExt;
    use vold::capture::{
        Capture, CaptureController, CaptureError, CaptureSource, PcmStore, SourceError,
        SpeechDetector,
    };
    struct Source {
        cancelled: bool,
        disconnect: bool,
    }
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            if self.disconnect {
                Err(SourceError::Disconnected)
            } else {
                Ok(vec![9; 2399])
            }
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            self.cancelled = true;
            Ok(())
        }
        fn is_finished(&self) -> bool {
            self.disconnect
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    let root = std::env::temp_dir().join(format!("vold-controller-errors-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut capture = CaptureController::new(
        Source {
            cancelled: false,
            disconnect: false,
        },
        Vad,
        store,
    );
    capture.start(1).unwrap();
    assert!(matches!(capture.finish(1), Err(CaptureError::NoSpeech)));
    capture.start(2).unwrap();
    capture.cancel(2).unwrap();
    assert!(capture.source_mut().cancelled);
    capture.source_mut().disconnect = true;
    capture.start(3).unwrap();
    assert!(matches!(
        capture.poll(),
        Some(Err(CaptureError::Source(SourceError::Disconnected)))
    ));
    assert_eq!(std::fs::read_dir(root.join("vold/tmp")).unwrap().count(), 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn isolated_pipewire_missing_source_times_out() {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    use vold::capture::pipewire_input::{record, CaptureFailure};
    if std::env::var_os("VOLD_TEST_ISOLATED_PIPEWIRE").is_some() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let (notice, _rx) = std::sync::mpsc::channel();
        let now = Instant::now();
        assert_eq!(record(5, rx, notice), Err(CaptureFailure::Unavailable));
        assert!(now.elapsed() < Duration::from_secs(2));
        return;
    }
    let root = std::env::temp_dir().join(format!("vold-pw-isolated-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut server = Command::new("pipewire")
        .env("XDG_RUNTIME_DIR", &root)
        .env("PIPEWIRE_RUNTIME_DIR", &root)
        .env_remove("PIPEWIRE_REMOTE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !root.join("pipewire-0").exists() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "isolated_pipewire_missing_source_times_out"])
        .env("XDG_RUNTIME_DIR", &root)
        .env("PIPEWIRE_RUNTIME_DIR", &root)
        .env("PIPEWIRE_REMOTE", "pipewire-0")
        .env("VOLD_TEST_ISOLATED_PIPEWIRE", "1")
        .status();
    let _ = server.kill();
    let _ = server.wait();
    std::fs::remove_dir_all(root).unwrap();
    assert!(status.unwrap().success());
}
