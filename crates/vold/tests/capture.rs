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
    let mut lease = store.create(8, &[4], Duration::from_secs(1)).unwrap();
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
    let mut lease = store.create(12, &[1234], Duration::from_secs(1)).unwrap();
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
    let mut lease = controller.finish(2).unwrap();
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

/// T4 parity: incremental per-frame `probability()` segmentation (the
/// live tap) must retain exactly the same speech frames as the batch
/// `speech_samples()` final path on the same audio, same model state.
#[cfg(feature = "native-capture")]
#[test]
fn silero_incremental_segmenter_matches_batch_speech_frames() {
    use std::process::Command;
    use vold::capture::segmenter::{Segmenter, SegmenterConfig};
    use vold::capture::silero::SileroVad;
    let root = std::env::temp_dir().join(format!("vold-parity-fixture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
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
    let mut samples: Vec<i16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| i16::from_le_bytes(*x))
        .collect();
    // Frame-align so incremental and batch see identical 512-sample frames.
    samples.truncate(samples.len() / 512 * 512);
    assert!(samples.len() >= 2400);

    let runtime = std::env::var("VOLD_TEST_ORT_LIBRARY").unwrap();
    let model = std::env::var("VOLD_TEST_SILERO_MODEL").unwrap();
    let mut batch_vad = SileroVad::open(&runtime, &model).unwrap();
    let batch_speech = batch_vad.speech_samples(&samples).unwrap();
    assert!(
        batch_speech.len() >= 2400,
        "batch retained {}",
        batch_speech.len()
    );

    let tap_vad = SileroVad::open(&runtime, &model).unwrap();
    let mut segmenter = Segmenter::new(
        tap_vad,
        SegmenterConfig {
            threshold: 0.5,
            silence_hangover_ms: 1,
            min_segment_ms: 1,
            max_segment_sec: 120,
        },
    );
    segmenter.push_samples(&samples).unwrap();
    segmenter.finish();
    let mut incremental_speech: Vec<i16> = Vec::new();
    while let Some(seg) = segmenter.poll_closed_segment() {
        incremental_speech
            .extend_from_slice(&samples[seg.start_sample as usize..seg.end_sample as usize]);
    }
    assert_eq!(incremental_speech, batch_speech);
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
        fn is_finished(&mut self) -> bool {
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
        assert!(now.elapsed() >= Duration::from_millis(500));
        assert!(now.elapsed() < Duration::from_millis(750));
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

#[test]
fn cleanup_retry_retains_authority_after_pcm_unlink() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use vold::capture::PcmStore;
    let root = std::env::temp_dir().join(format!("vold-retry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut lease = store.create(71, &[123], Duration::from_secs(1)).unwrap();
    let record = root.join("vold/pcm-records/71.rec");
    let parked = root.join("vold/pcm-records/parked");
    std::fs::rename(&record, &parked).unwrap();
    assert!(lease.cleanup().is_err());
    assert!(!lease.worker_path().exists());
    std::fs::rename(&parked, &record).unwrap();
    lease.cleanup().unwrap();
    assert!(!record.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn partial_record_write_does_not_block_restart() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use vold::capture::PcmStore;
    if let Ok(root) = std::env::var("VOLD_PARTIAL_RECORD_CHILD") {
        let store = PcmStore::open(std::path::Path::new(&root)).unwrap();
        store.sweep().unwrap();
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let limit = libc::rlimit {
                rlim_cur: 8,
                rlim_max: 8,
            };
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
        }
        assert!(store.create(88, &[7; 100], Duration::from_secs(1)).is_err());
        std::process::exit(0);
    }
    let root = std::env::temp_dir().join(format!("vold-partial-record-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "partial_record_write_does_not_block_restart"])
        .env("VOLD_PARTIAL_RECORD_CHILD", &root)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!root.join("vold/pcm-records/88.rec").exists());
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    assert_eq!(
        std::fs::metadata(root.join("vold/tmp/88.pcm"))
            .unwrap()
            .len(),
        0
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn store_rejects_wrong_owner_and_mode() {
    use std::{
        ffi::CString,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };
    use vold::capture::PcmStore;
    if let Ok(path) = std::env::var("VOLD_OWNER_TEST_CHILD") {
        let root = std::path::Path::new(&path);
        let runtime = root.join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(runtime.join("sentinel"), b"keep").unwrap();
        let cpath = CString::new(runtime.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::chown(cpath.as_ptr(), 1, 0) }, 0);
        assert_eq!(std::fs::metadata(&runtime).unwrap().uid(), 1);
        assert!(PcmStore::open(&runtime).is_err());
        assert_eq!(std::fs::read(runtime.join("sentinel")).unwrap(), b"keep");
        assert_eq!(unsafe { libc::chown(cpath.as_ptr(), 0, 0) }, 0);
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(PcmStore::open(&runtime).is_err());
        assert_eq!(std::fs::read(runtime.join("sentinel")).unwrap(), b"keep");
        return;
    }
    let root = std::env::temp_dir().join(format!("vold-owner-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new("unshare")
        .args(["--user", "--map-root-user", "--map-auto"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "store_rejects_wrong_owner_and_mode"])
        .env("VOLD_OWNER_TEST_CHILD", &root)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn private_pipewire_virtual_source_capture_disconnect_and_retry() {
    use std::{
        os::unix::fs::PermissionsExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    use vold::capture::{
        pipewire_input::PipeWireSource, Capture, CaptureController, CaptureError, PcmStore,
        SourceError, SpeechDetector,
    };
    const NODE: &str = "{ factory.name = audiotestsrc node.name = vold-test-source media.class = Audio/Source object.linger = true audio.position = [ MONO ] audio.rate = 16000 }";
    if let Ok(root) = std::env::var("VOLD_VIRTUAL_CHILD") {
        struct Vad;
        impl SpeechDetector for Vad {
            fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
                Ok(samples.to_vec())
            }
        }
        fn create() {
            let output = Command::new("pw-cli")
                .args(["-r", "vold-fixture", "create-node", "adapter", NODE])
                .output()
                .unwrap();
            assert!(
                output.status.success() && output.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            std::thread::sleep(Duration::from_millis(300));
        }
        fn node_id() -> String {
            let output = Command::new("pw-cli")
                .args(["-r", "vold-fixture", "ls", "Node"])
                .output()
                .unwrap();
            let text = String::from_utf8(output.stdout).unwrap();
            for block in text.split("\tid ").skip(1) {
                if block.contains("node.name = \"vold-test-source\"") {
                    return block.split(',').next().unwrap().trim().to_owned();
                }
            }
            panic!("virtual source missing: {text}")
        }
        create();
        let runtime = std::path::Path::new(&root).join("pcm-runtime");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = PcmStore::open(&runtime).unwrap();
        store.sweep().unwrap();
        let mut capture = CaptureController::new(
            PipeWireSource::with_helper(2, env!("CARGO_BIN_EXE_vold-capture-helper")),
            Vad,
            store,
        );
        capture.start(501).unwrap();
        std::thread::sleep(Duration::from_millis(800));
        let mut lease = capture.finish(501).unwrap();
        assert!(lease.post_vad_duration() >= Duration::from_millis(150));
        assert_eq!(
            std::fs::metadata(lease.worker_path()).unwrap().len() as u128,
            lease.post_vad_duration().as_nanos() * 32000 / 1_000_000_000
        );
        lease.cleanup().unwrap();
        capture.start(502).unwrap();
        let readiness = Instant::now();
        while !capture.source_mut().has_started() {
            assert!(
                readiness.elapsed() < Duration::from_millis(750),
                "virtual source did not start"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let id = node_id();
        let output = Command::new("pw-cli")
            .args(["-r", "vold-fixture", "destroy", &id])
            .output()
            .unwrap();
        assert!(output.status.success());
        let start = Instant::now();
        let result = loop {
            if let Some(result) = capture.poll() {
                break result;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            matches!(result, Err(CaptureError::Source(SourceError::Disconnected))),
            "expected source disconnect"
        );
        create();
        let (release_warmup, held_warmup) = std::sync::mpsc::channel::<()>();
        let warm = std::thread::spawn(move || held_warmup.recv().unwrap());
        capture.start(503).unwrap();
        let started = Instant::now();
        let mut warnings = 0;
        let mut lease = loop {
            while capture.source_mut().try_notice().is_some() {
                warnings += 1;
            }
            if let Some(result) = capture.poll() {
                break result.unwrap();
            }
            assert!(started.elapsed() < Duration::from_secs(4));
            std::thread::sleep(Duration::from_millis(10));
        };
        while capture.source_mut().try_notice().is_some() {
            warnings += 1;
        }
        assert_eq!(warnings, 1);
        assert!(lease.post_vad_duration() >= Duration::from_millis(150));
        assert_eq!(
            std::fs::metadata(lease.worker_path()).unwrap().len() as u128,
            lease.post_vad_duration().as_nanos() * 32000 / 1_000_000_000
        );
        assert!(!warm.is_finished());
        release_warmup.send(()).unwrap();
        warm.join().unwrap();
        lease.cleanup().unwrap();
        return;
    }
    let root = std::env::temp_dir().join(format!("vold-virtual-pw-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let config = std::fs::read_to_string("/usr/share/pipewire/pipewire.conf")
        .unwrap()
        .replace("core.name   = pipewire-0", "core.name   = vold-fixture")
        .replace(
            "#audiotestsrc   = audiotestsrc/libspa-audiotestsrc",
            "audiotestsrc   = audiotestsrc/libspa-audiotestsrc",
        );
    std::fs::write(root.join("vold-fixture.conf"), config).unwrap();
    let envs = [
        ("PIPEWIRE_RUNTIME_DIR", root.as_os_str()),
        ("XDG_RUNTIME_DIR", root.as_os_str()),
        ("XDG_STATE_HOME", root.as_os_str()),
    ];
    let mut server = Command::new("pipewire")
        .args(["-c", "vold-fixture.conf"])
        .envs(envs)
        .env("PIPEWIRE_CONFIG_DIR", &root)
        .env("PIPEWIRE_REMOTE", "vold-fixture")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !root.join("vold-fixture").exists() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut policy = Command::new("wireplumber")
        .args(["-p", "policy"])
        .envs(envs)
        .env("PIPEWIRE_REMOTE", "vold-fixture")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "private_pipewire_virtual_source_capture_disconnect_and_retry",
            "--nocapture",
        ])
        .envs(envs)
        .env("PIPEWIRE_REMOTE", "vold-fixture")
        .env("VOLD_VIRTUAL_CHILD", &root)
        .status();
    let _ = policy.kill();
    let _ = policy.wait();
    let _ = server.kill();
    let _ = server.wait();
    std::fs::remove_dir_all(root).unwrap();
    assert!(result.unwrap().success());
}

#[test]
fn partial_pcm_write_is_scrubbed_and_unlinked() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use vold::capture::PcmStore;
    if let Ok(root) = std::env::var("VOLD_PARTIAL_PCM_CHILD") {
        let store = PcmStore::open(std::path::Path::new(&root)).unwrap();
        store.sweep().unwrap();
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let limit = libc::rlimit {
                rlim_cur: 40,
                rlim_max: 40,
            };
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
        }
        assert!(store.create(89, &[7; 100], Duration::from_secs(1)).is_err());
        assert!(!store.directory().join("89.pcm").exists());
        std::process::exit(0);
    }
    let root = std::env::temp_dir().join(format!("vold-partial-pcm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "partial_pcm_write_is_scrubbed_and_unlinked"])
        .env("VOLD_PARTIAL_PCM_CHILD", &root)
        .status()
        .unwrap();
    assert!(status.success());
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    assert!(!root.join("vold/pcm-records/89.rec").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cleanup_preserves_replaced_recovery_record_and_retries() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use vold::capture::PcmStore;
    let root = std::env::temp_dir().join(format!("vold-record-replaced-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = PcmStore::open(&root).unwrap();
    store.sweep().unwrap();
    let mut lease = store.create(42, &[5, 6], Duration::from_secs(1)).unwrap();
    let record = root.join("vold/pcm-records/42.rec");
    let original = root.join("vold/pcm-records/held");
    std::fs::rename(&record, &original).unwrap();
    std::fs::write(&record, [0u8; 32]).unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(lease.cleanup().is_err());
    assert_eq!(std::fs::read(&record).unwrap(), [0u8; 32]);
    std::fs::remove_file(&record).unwrap();
    std::fs::rename(&original, &record).unwrap();
    lease.cleanup().unwrap();
    assert!(!record.exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn stalled_capture_setup_reaches_owner_deadline_and_can_retry() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::capture::{pipewire_input::PipeWireSource, CaptureSource, SourceError};

    let root = std::env::temp_dir().join(format!("vold-stalled-helper-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let helper = root.join("helper");
    std::fs::write(&helper, "#!/bin/sh\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();

    let mut source = PipeWireSource::with_helper(5, helper);
    for _ in 0..2 {
        let started = Instant::now();
        loop {
            if source.start().is_ok() {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(1));
            std::thread::sleep(Duration::from_millis(5));
        }
        while !source.is_finished() {
            assert!(started.elapsed() < Duration::from_millis(750));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(source.finish(), Err(SourceError::Unavailable));
        assert!(started.elapsed() >= Duration::from_millis(500));
        assert!(started.elapsed() < Duration::from_millis(750));
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn stalled_capture_teardown_cannot_block_release_or_cancel_indefinitely() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::capture::{pipewire_input::PipeWireSource, CaptureSource, SourceError};

    let root = std::env::temp_dir().join(format!("vold-stalled-release-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let helper = root.join("helper");
    std::fs::write(&helper, "#!/usr/bin/env python3\nimport sys, time\nsys.stdout.buffer.write(bytes([1]) + int(sys.argv[2]).to_bytes(8, 'little') + bytes([2]))\nsys.stdout.buffer.flush()\ntime.sleep(30)\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut source = PipeWireSource::with_helper(5, helper);

    fn start_and_wait_for_ready(source: &mut PipeWireSource) {
        let started = Instant::now();
        while source.start().is_err() {
            assert!(started.elapsed() < Duration::from_secs(1));
            std::thread::sleep(Duration::from_millis(5));
        }
        while source.try_notice().is_none() {
            assert!(started.elapsed() < Duration::from_millis(500));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    start_and_wait_for_ready(&mut source);
    assert_eq!(source.start(), Err(SourceError::Unavailable));
    let release = Instant::now();
    assert_eq!(source.finish(), Err(SourceError::Disconnected));
    assert!(release.elapsed() < Duration::from_millis(750));

    start_and_wait_for_ready(&mut source);
    let cancel = Instant::now();
    source.cancel().unwrap();
    assert!(cancel.elapsed() < Duration::from_millis(250));

    start_and_wait_for_ready(&mut source);
    source.cancel().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn helper_rejects_late_readiness_and_incomplete_audio() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::capture::{pipewire_input::PipeWireSource, CaptureSource, SourceError};

    let root = std::env::temp_dir().join(format!("vold-helper-frames-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    for (name, stamp, declared, payload, expected) in [
        ("on_time", 499, 2, "b'\\x01\\x00'", Ok(vec![1])),
        (
            "late",
            500,
            2,
            "b'\\x01\\x00'",
            Err(SourceError::Unavailable),
        ),
        (
            "truncated",
            0,
            4,
            "b'\\x01\\x00'",
            Err(SourceError::InvalidBuffer),
        ),
        (
            "over_limit",
            0,
            32002,
            "b''",
            Err(SourceError::InvalidBuffer),
        ),
        ("malformed", 0, 3, "b''", Err(SourceError::InvalidBuffer)),
    ] {
        let helper = root.join(name);
        let script = format!(
            "#!/usr/bin/env python3\nimport sys\ntrigger = int(sys.argv[2])\nsys.stdout.buffer.write(bytes([1]) + (trigger + {stamp} * 1000000).to_bytes(8, 'little') + bytes([3]) + ({declared}).to_bytes(8, 'little') + {payload})\n"
        );
        std::fs::write(&helper, script).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut source = PipeWireSource::with_helper(1, helper);
        source.start().unwrap();
        let start = Instant::now();
        while !source.is_finished() {
            assert!(start.elapsed() < Duration::from_millis(750));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(source.finish(), expected, "{name}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// T4 tap regression: audio streamed as CHUNKs during recording must be
/// visible via `poll_frames` BEFORE `finish()` (previously the helper only
/// sent one AUDIO blob at the end, so the live segmenter always starved
/// and no live transcript could ever appear in production).
#[cfg(feature = "native-capture")]
#[test]
fn pipewire_tap_streams_chunks_before_finish() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::capture::{pipewire_input::PipeWireSource, CaptureSource};

    let root = std::env::temp_dir().join(format!("vold-helper-tap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir(&root).unwrap();
    let helper = root.join("helper");
    std::fs::write(
        &helper,
        "#!/usr/bin/env python3\n\
import sys, time\n\
trigger = int(sys.argv[2])\n\
out = sys.stdout.buffer\n\
out.write(bytes([1]) + (trigger + 1000000).to_bytes(8, 'little'))\n\
chunk = b''.join((1000 + i).to_bytes(2, 'little', signed=True) for i in range(1600))\n\
out.write(bytes([9]) + len(chunk).to_bytes(4, 'little') + chunk)\n\
out.flush()\n\
time.sleep(0.4)\n\
cmd = sys.stdin.buffer.read(1)\n\
out.write(bytes([3]) + len(chunk).to_bytes(8, 'little'))\n\
out.flush()\n",
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let mut source = PipeWireSource::with_helper(120, helper);
    source.start().unwrap();
    let started = Instant::now();
    while !source.has_started() {
        assert!(started.elapsed() < Duration::from_millis(500));
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut tapped: Vec<i16> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while tapped.len() < 1600 {
        source.poll_frames(&mut tapped);
        assert!(
            Instant::now() < deadline,
            "tap received only {} samples before finish",
            tapped.len()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!source.is_finished(), "samples arrived only after finish");
    let finished = source.finish().unwrap();
    assert_eq!(finished.len(), 1600);
    assert_eq!(tapped, finished);
    assert_eq!(finished[0], 1000);
    assert_eq!(finished[1599], 2599);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn automatic_cap_retires_a_stalled_helper_without_another_trigger() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::capture::{pipewire_input::PipeWireSource, CaptureSource, SourceError};

    let root = std::env::temp_dir().join(format!("vold-helper-cap-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let helper = root.join("helper");
    std::fs::write(
        &helper,
        "#!/usr/bin/env python3\nimport os, pathlib, sys, time\npathlib.Path(__file__).with_name('pid').write_text(str(os.getpid()))\nsys.stdout.buffer.write(bytes([1]) + int(sys.argv[2]).to_bytes(8, 'little'))\nsys.stdout.buffer.flush()\ntime.sleep(30)\n",
    ).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut source = PipeWireSource::with_helper(1, helper);
    let start = Instant::now();
    source.start().unwrap();
    while !source.has_started() {
        assert!(start.elapsed() < Duration::from_millis(500));
        std::thread::sleep(Duration::from_millis(5));
    }
    let pid = std::fs::read_to_string(root.join("pid")).unwrap();
    let proc_entry = std::path::Path::new("/proc").join(pid);
    assert!(proc_entry.exists());
    while !source.is_finished() {
        assert!(start.elapsed() < Duration::from_millis(1750));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(start.elapsed() >= Duration::from_millis(1500));
    assert_eq!(source.finish(), Err(SourceError::Disconnected));
    let reaping = Instant::now();
    while proc_entry.exists() {
        assert!(reaping.elapsed() < Duration::from_millis(500));
        std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "native-capture")]
#[test]
fn complete_helper_audio_requires_timely_successful_exit_before_a_lease() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    use vold::capture::{
        pipewire_input::PipeWireSource, CaptureController, CaptureError, PcmStore, SourceError,
        SpeechDetector,
    };

    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }

    let root = std::env::temp_dir().join(format!("vold-terminal-proof-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    for (index, delay, exit, passes) in
        [(0, "0", 0, true), (1, "1.6", 0, false), (2, "0", 7, false)]
    {
        let scratch = root.join(index.to_string());
        std::fs::create_dir(&scratch).unwrap();
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700)).unwrap();
        let helper = scratch.join("helper");
        let script = format!(
            r#"#!/usr/bin/env python3
import pathlib, sys, time
out = sys.stdout.buffer
out.write(bytes([1]) + int(sys.argv[2]).to_bytes(8, 'little'))
out.flush()
time.sleep({delay})
audio = bytes([1, 0]) * 2400
out.write(bytes([3]) + len(audio).to_bytes(8, 'little') + audio)
out.flush()
pathlib.Path(__file__).with_name('sent').touch()
sys.exit({exit})
"#
        );
        std::fs::write(&helper, script).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();

        let store = PcmStore::open(&scratch).unwrap();
        store.sweep().unwrap();
        let mut controller =
            CaptureController::new(PipeWireSource::with_helper(1, helper), Vad, store);
        let start = Instant::now();
        controller.start(1).unwrap();
        if index == 1 {
            // Deliberately leave valid audio and successful exit pending at the late poll.
            while !scratch.join("sent").exists() {
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(50));
            assert!(start.elapsed() > Duration::from_millis(1500));
        }
        let outcome = loop {
            if let Some(outcome) = controller.poll() {
                break outcome;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        };
        if passes {
            let mut lease = outcome.unwrap();
            assert_eq!(lease.post_vad_duration(), Duration::from_millis(150));
            lease.cleanup().unwrap();
        } else {
            assert!(
                matches!(
                    outcome,
                    Err(CaptureError::Source(SourceError::Disconnected))
                ),
                "case {index}"
            );
        }
        assert_eq!(
            std::fs::read_dir(scratch.join("vold/tmp")).unwrap().count(),
            0
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn segmenter_disabled_is_byte_identical_final_path() {
    use std::time::Duration;
    use vold::capture::{
        Capture, CaptureController, CaptureSource, PcmStore, Segmenter, SegmenterConfig,
        SourceError, SpeechDetector, VadProb,
    };
    struct Source {
        tapped: bool,
    }
    impl CaptureSource for Source {
        fn start(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
            Ok(vec![7i16; 2400])
        }
        fn cancel(&mut self) -> Result<(), SourceError> {
            Ok(())
        }
        fn poll_frames(&mut self, out: &mut Vec<i16>) -> usize {
            if self.tapped {
                out.extend_from_slice(&[7i16; 512]);
                512
            } else {
                0
            }
        }
    }
    struct Vad;
    impl SpeechDetector for Vad {
        fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
            Ok(samples.to_vec())
        }
    }
    struct FakeProb;
    impl VadProb for FakeProb {
        fn probability(&mut self, _frame: &[f32; 512]) -> Result<f32, String> {
            Ok(0.9)
        }
    }
    let root = std::env::temp_dir().join(format!("vold-tap-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let run = |tapped: bool, root: &std::path::Path| -> Vec<u8> {
        std::fs::create_dir_all(root).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let store = PcmStore::open(root).unwrap();
        store.sweep().unwrap();
        let mut controller = CaptureController::new(Source { tapped }, Vad, store);
        controller.start(1).unwrap();
        if tapped {
            let mut segmenter = Segmenter::new(
                FakeProb,
                SegmenterConfig {
                    threshold: 0.5,
                    silence_hangover_ms: 700,
                    min_segment_ms: 300,
                    max_segment_sec: 15,
                },
            );
            let _ = controller.poll_closed_segment(&mut segmenter);
        }
        let mut lease = controller.finish(1).unwrap();
        let bytes = std::fs::read(lease.worker_path()).unwrap();
        lease.cleanup().unwrap();
        bytes
    };
    let off = run(false, &root.join("off"));
    let on = run(true, &root.join("on"));
    assert_eq!(off, on);
    assert!(!off.is_empty());
    let _ = std::fs::remove_dir_all(&root);
    let _ = Duration::from_millis(1);
}
