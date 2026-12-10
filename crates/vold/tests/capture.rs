// This tests the isolated capture core. Production wiring requires a module-root change.
#[path = "../src/capture/accounting.rs"]
mod accounting;

use accounting::{CaptureBuffer, PushResult, Submission};

#[test]
fn limits_audio_and_warns_once_at_the_elapsed_threshold() {
    let mut capture = CaptureBuffer::new(10, 20).unwrap();
    assert_eq!(
        capture.push(&[1; 49]),
        PushResult {
            warning: false,
            full: false
        }
    );
    assert_eq!(
        capture.push(&[2]),
        PushResult {
            warning: true,
            full: false
        }
    );
    assert_eq!(
        capture.push(&[3; 200]),
        PushResult {
            warning: false,
            full: true
        }
    );
    assert_eq!(capture.samples().len(), 200);
    assert_eq!(
        capture.push(&[4]),
        PushResult {
            warning: false,
            full: true
        }
    );
}

#[test]
fn post_vad_threshold_uses_speech_samples_not_recording_length() {
    let mut capture = CaptureBuffer::new(1000, 2).unwrap();
    capture.push(&[0; 200]);
    assert_eq!(capture.submission(149), Submission::NoSpeech);
    assert_eq!(capture.submission(150), Submission::Speech);
}

#[test]
fn short_limits_warn_at_one_second_and_invalid_limits_fail() {
    assert!(CaptureBuffer::new(0, 1).is_none());
    assert!(CaptureBuffer::new(10, 0).is_none());
    let mut capture = CaptureBuffer::new(10, 2).unwrap();
    assert!(!capture.push(&[0; 9]).warning);
    assert!(capture.push(&[0]).warning);
}
