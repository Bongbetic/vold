use std::time::Duration;
use vold::{
    cleanup::{ChunkResult, UtteranceResult},
    pipeline::MemoryDestination,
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
    let result = UtteranceResult {
        chunks: vec![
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
        ],
    };
    assert_eq!(result.text(), "first second third");
    assert_eq!(result.fallback_chunks(), 2);
    assert_eq!(result.first_fallback_reason(), Some("truncated"));
    let mut output = MemoryDestination::default();
    output.deliver(42, result.text());
    assert_eq!(output.completions, vec![(42, "first second third".into())]);
}
