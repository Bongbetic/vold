//! Process boundaries for the offline pipeline; implementations land in later tickets.
pub mod capture {
    use std::path::PathBuf;
    use std::time::Duration;
    /// The daemon owns cleanup; the worker may only read this path.
    pub struct PcmLease {
        pub utterance_id: u64,
        pub path: PathBuf,
        pub post_vad_duration: Duration,
    }
}
pub mod supervision {
    use std::time::{Duration, Instant};
    #[derive(Clone, Copy, Debug)]
    pub struct Deadline(pub Instant);
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Cancel {
        pub utterance_id: u64,
    }
    pub fn transcription_timeout(audio: Duration) -> Duration {
        Duration::from_secs(3) + audio / 10
    }
}
pub mod models {
    use std::path::PathBuf;
    pub struct ModelArtifact {
        pub name: String,
        pub revision: String,
        pub path: PathBuf,
        pub sha256: [u8; 32],
    }
}
pub mod cleanup {
    pub struct ChunkResult {
        pub text: String,
        pub fallback_reason: Option<String>,
    }
    pub struct UtteranceResult {
        pub chunks: Vec<ChunkResult>,
    }
    impl UtteranceResult {
        pub fn fallback_chunks(&self) -> usize {
            self.chunks
                .iter()
                .filter(|c| c.fallback_reason.is_some())
                .count()
        }
        pub fn first_fallback_reason(&self) -> Option<&str> {
            self.chunks
                .iter()
                .find_map(|c| c.fallback_reason.as_deref())
        }
        pub fn text(&self) -> String {
            self.chunks
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}
pub mod pipeline {
    #[derive(Default)]
    pub struct MemoryDestination {
        pub completions: Vec<(u64, String)>,
    }
    impl MemoryDestination {
        pub fn deliver(&mut self, utterance_id: u64, text: String) {
            self.completions.push((utterance_id, text));
        }
    }
}
