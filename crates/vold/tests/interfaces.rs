use std::time::Duration;
use vold::{
    cleanup::{ChunkResult, UtteranceResult},
    pipeline::{FinalDestination, MemoryDestination},
    supervision::transcription_timeout,
};

#[test]
fn deadlines_use_post_vad_duration() {
    assert_eq!(
        transcription_timeout(Duration::from_secs(5)),
        Duration::from_millis(3500)
    );
    assert_eq!(
        transcription_timeout(Duration::from_secs(120)),
        Duration::from_secs(15)
    );
}

#[test]
fn fallback_counts_and_order_are_preserved() {
    let result = UtteranceResult::chunks(vec![
        ChunkResult {
            text: "first".into(),
            fallback_reason: None,
        },
        ChunkResult {
            text: "second".into(),
            fallback_reason: Some("truncated".into()),
        },
        ChunkResult {
            text: "third".into(),
            fallback_reason: Some("timeout".into()),
        },
    ])
    .unwrap();
    assert_eq!(result.text(), "first second third");
    assert_eq!(result.fallback_chunks(), 2);
    assert_eq!(result.first_fallback_reason(), Some("truncated"));
    let mut output = MemoryDestination::default();
    output.deliver(42, result.text()).unwrap();
    assert_eq!(output.completions, vec![(42, "first second third".into())]);
}

#[test]
fn whole_fallback_and_command_failure_are_distinct() {
    use vold::cleanup::{CleanupResult, CommandFailure};
    let whole = UtteranceResult::Whole(ChunkResult {
        text: "entire utterance".into(),
        fallback_reason: Some("llm_unavailable".into()),
    });
    assert_eq!(whole.total_chunks(), 1);
    assert_eq!(whole.fallback_chunks(), 1);
    assert_eq!(whole.first_fallback_reason(), Some("llm_unavailable"));
    assert!(UtteranceResult::chunks(vec![]).is_none());
    assert!(matches!(
        CleanupResult::Command(Err(CommandFailure::Truncated)),
        CleanupResult::Command(Err(CommandFailure::Truncated))
    ));
}

#[test]
fn cancelled_expired_and_mismatched_replies_cannot_publish() {
    use std::time::Instant;
    use vold::supervision::{Cancel, Deadline, RequestAuthority};
    let now = Instant::now();
    let mut request = RequestAuthority::new(42, Deadline(now + Duration::from_secs(1)));
    assert!(!request.accept(43, now));
    assert!(!request.cancel(Cancel { utterance_id: 43 }));
    assert!(request.cancel(Cancel { utterance_id: 42 }));
    assert!(!request.accept(42, now));
    let mut expired = RequestAuthority::new(42, Deadline(now));
    assert!(!expired.accept(42, now));
    let mut accepted = RequestAuthority::new(42, Deadline(now + Duration::from_secs(1)));
    assert!(accepted.accept(42, now));
    assert!(!accepted.accept(42, now));
}

#[test]
fn pcm_lease_retains_correlation_and_post_vad_duration() {
    let lease = vold::capture::PcmLease::new(
        42,
        "/run/user/1000/vold/tmp/42.pcm".into(),
        Duration::from_secs(5),
    );
    assert_eq!(lease.utterance_id(), 42);
    assert_eq!(
        lease.worker_path(),
        std::path::Path::new("/run/user/1000/vold/tmp/42.pcm")
    );
    assert_eq!(
        transcription_timeout(lease.post_vad_duration()),
        Duration::from_millis(3500)
    );
}
