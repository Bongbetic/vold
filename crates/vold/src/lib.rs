//! Shared M1 interfaces. Runtime adapters and PCM destruction belong to downstream tickets.
pub mod capture {
    pub mod accounting;
    mod controller;
    pub use controller::{
        CaptureController, CaptureError, CaptureSource, SourceError, SpeechDetector,
    };
    mod pcm;
    #[cfg(feature = "native-capture")]
    pub mod pipewire_input;
    pub mod segmenter;
    mod session;
    #[cfg(feature = "native-capture")]
    pub mod silero;
    pub use pcm::{PcmStore, PcmWriteError};
    pub use segmenter::{Segment, Segmenter, SegmenterConfig, VadProb};
    pub use session::{CaptureEvent, CaptureSession, DeviceEvent};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// Owned by the daemon until it has scrubbed and unlinked the file.
    /// Passing `worker_path` grants only the path; the worker must open it read-only.
    pub struct PcmLease {
        utterance_id: u64,
        path: PathBuf,
        post_vad_duration: Duration,
        guard: Option<pcm::Guard>,
    }
    impl PcmLease {
        pub fn new(utterance_id: u64, path: PathBuf, post_vad_duration: Duration) -> Self {
            Self {
                utterance_id,
                path,
                post_vad_duration,
                guard: None,
            }
        }
        pub fn cleanup(&mut self) -> std::io::Result<()> {
            match self.guard.as_mut() {
                Some(guard) => guard.cleanup(),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "lease is not owned by PCM store",
                )),
            }
        }
        pub(crate) fn is_owned(&self) -> bool {
            self.guard.is_some()
        }
        pub fn utterance_id(&self) -> u64 {
            self.utterance_id
        }
        pub fn worker_path(&self) -> &Path {
            &self.path
        }
        pub fn post_vad_duration(&self) -> Duration {
            self.post_vad_duration
        }
    }
    pub trait Capture {
        type Error;
        fn finish(&mut self, utterance_id: u64) -> Result<PcmLease, Self::Error>;
    }
}
pub mod supervision {
    mod asr;
    mod asr_launch;
    mod breaker;
    mod launch;
    mod llama;
    pub use asr::{AsrControl, AsrOutcome, AsrSession};
    pub use asr_launch::ManagedAsr;
    pub use breaker::{CrashWindow, WorkerRecovery};
    pub use launch::valid_loader_path;
    pub use llama::ManagedLlama;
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
    pub const WARMUP_TIMEOUT: Duration = Duration::from_secs(10);
    pub const CANCEL_GRACE: Duration = Duration::from_millis(500);
    /// A single request's authority expires on cancel, timeout, or its first accepted reply.
    pub struct RequestAuthority {
        utterance_id: u64,
        deadline: Deadline,
        closed: bool,
    }
    impl RequestAuthority {
        pub fn new(utterance_id: u64, deadline: Deadline) -> Self {
            Self {
                utterance_id,
                deadline,
                closed: false,
            }
        }
        pub fn cancel(&mut self, cancel: Cancel) -> bool {
            if self.utterance_id == cancel.utterance_id && !self.closed {
                self.closed = true;
                true
            } else {
                false
            }
        }
        pub fn accept(&mut self, utterance_id: u64, now: Instant) -> bool {
            if self.closed || utterance_id != self.utterance_id {
                return false;
            }
            if now >= self.deadline.0 {
                self.closed = true;
                return false;
            }
            self.closed = true;
            true
        }
    }
    pub trait AsrWorker {
        type Error;
        fn transcribe(
            &mut self,
            pcm: &crate::capture::PcmLease,
            deadline: Deadline,
        ) -> Result<Transcription, Self::Error>;
        fn cancel(&mut self, request: Cancel) -> Result<(), Self::Error>;
    }
    pub struct Transcription {
        pub utterance_id: u64,
        pub text: String,
    }
}
pub mod models {
    mod manifest;
    mod transaction;
    mod validation;
    pub use manifest::{Manifest, ModelError, ModelStatus, ModelStore};
    use std::path::{Path, PathBuf};
    pub use transaction::{VerifiedAssets, VerifiedGeneration};
    pub struct ModelArtifact {
        pub name: String,
        pub revision: String,
        pub path: PathBuf,
        pub sha256: [u8; 32],
        pub runtime_version: String,
    }
    /// Installation consumes local files only; verification must check all pinned metadata.
    pub trait ModelProvisioner {
        type Error;
        fn install_from_dir(
            &mut self,
            source: &Path,
            artifacts: &[ModelArtifact],
        ) -> Result<(), Self::Error>;
        fn verify(&self, artifacts: &[ModelArtifact]) -> Result<(), Self::Error>;
    }
}
pub mod cleanup {
    mod engine;
    pub use engine::{CleanupPipeline, LlmAvailability};
    mod budget;
    pub use budget::{BudgetEntry, BudgetError, BudgetMode, BudgetPlan, BudgetPlanner};
    mod transport;
    pub use transport::{
        CancellationHandle, ChatCompletion, ChatMessage, LlmTransport, TransportError,
    };
    mod rules;
    pub(crate) use rules::learned_pair_eligible;
    pub use rules::{Entry, PreparationError, PreparedText, Profile, RuleCleaner};
    pub mod validation;
    use crate::supervision::Deadline;
    use vold_contract::FallbackReason;
    pub struct ChunkResult {
        pub text: String,
        pub fallback_reason: Option<FallbackReason>,
    }
    /// Whole-utterance fallback avoids a dependency on the LLM tokenizer.
    pub enum UtteranceResult {
        Whole(ChunkResult),
        Chunks(NonEmptyChunks),
    }
    pub struct NonEmptyChunks(Vec<ChunkResult>);
    impl UtteranceResult {
        pub fn chunks(chunks: Vec<ChunkResult>) -> Option<Self> {
            if chunks.is_empty() {
                None
            } else {
                Some(Self::Chunks(NonEmptyChunks(chunks)))
            }
        }
        fn parts(&self) -> &[ChunkResult] {
            match self {
                Self::Whole(chunk) => std::slice::from_ref(chunk),
                Self::Chunks(chunks) => &chunks.0,
            }
        }
        pub fn total_chunks(&self) -> usize {
            self.parts().len()
        }
        pub fn fallback_chunks(&self) -> usize {
            self.parts()
                .iter()
                .filter(|c| c.fallback_reason.is_some())
                .count()
        }
        pub fn first_fallback_reason(&self) -> Option<FallbackReason> {
            self.parts().iter().find_map(|c| c.fallback_reason)
        }
        pub fn text(&self) -> String {
            self.parts()
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CommandFailure {
        Unavailable,
        Timeout,
        Truncated,
        InvalidOutput,
        SelectionTooLarge,
        Cancelled,
    }
    pub enum CleanupResult {
        Dictation(UtteranceResult),
        Command(Result<String, CommandFailure>),
    }
    pub enum CleanupRequest<'a> {
        Dictation {
            utterance_id: u64,
            transcript: &'a str,
        },
        Draft {
            utterance_id: u64,
            instruction: &'a str,
        },
        FromClipboard {
            utterance_id: u64,
            instruction: &'a str,
            source: &'a str,
        },
    }
    impl CleanupResult {
        /// Check a result received across an adapter boundary before it is used.
        pub fn validate_for(
            request: &CleanupRequest<'_>,
            result: Self,
        ) -> Result<Self, &'static str> {
            match (request, &result) {
                (CleanupRequest::Dictation { .. }, Self::Dictation(_)) => Ok(result),
                (
                    CleanupRequest::Draft { .. } | CleanupRequest::FromClipboard { .. },
                    Self::Command(_),
                ) => Ok(result),
                _ => Err("cleanup request and result mode mismatch"),
            }
        }
    }
    pub enum CommandRequest<'a> {
        Draft {
            utterance_id: u64,
            instruction: &'a str,
        },
        FromClipboard {
            utterance_id: u64,
            instruction: &'a str,
            source: &'a str,
        },
    }
    /// Distinct return types prevent command errors from becoming dictation fallback.
    pub trait Cleanup {
        type Error;
        fn clean_dictation(
            &mut self,
            utterance_id: u64,
            transcript: &str,
            deadline: Deadline,
        ) -> Result<UtteranceResult, Self::Error>;
        fn run_command(
            &mut self,
            request: CommandRequest<'_>,
            deadline: Deadline,
        ) -> Result<Result<String, CommandFailure>, Self::Error>;
    }
}
pub mod pipeline {
    mod daemon;
    pub mod partial_queue;
    pub use partial_queue::{EnqueueOutcome, PartialQueue, PartialRequest, PartialText};
    mod fixture;
    mod reference;
    mod result_stream;
    mod stage;
    pub use daemon::{DaemonPipeline, PipelineNotice, StartOutcome};
    pub use fixture::{reference_profile, FixtureCapture};
    pub use reference::{ReferenceResult, ReferenceRunner};
    pub use result_stream::private_result_stream;
    pub use stage::{
        CancellationResult, StageAsr, StageCancellation, StageOutcome, StagePipeline, StageTiming,
    };
    pub trait FinalDestination {
        type Error;
        fn deliver(&mut self, utterance_id: u64, text: String) -> Result<(), Self::Error>;
    }
    #[derive(Default)]
    pub struct MemoryDestination {
        pub completions: Vec<(u64, String)>,
    }
    impl FinalDestination for MemoryDestination {
        type Error = std::convert::Infallible;
        fn deliver(&mut self, utterance_id: u64, text: String) -> Result<(), Self::Error> {
            self.completions.push((utterance_id, text));
            Ok(())
        }
    }
}
pub mod client;
pub mod config;
pub mod daemon;
pub mod delivery;
pub mod ipc;
pub mod policy;
pub mod session;
pub mod store;
