use crate::{
    capture::PcmLease,
    cleanup::{CleanupPipeline, CommandFailure, CommandRequest, Entry, LlmAvailability, Profile},
    pipeline::FinalDestination,
    supervision::{AsrControl, AsrOutcome, AsrSession, Deadline, ManagedAsr},
};
use std::{
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use vold_contract::FallbackReason;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancellationResult {
    Cancelled,
    AlreadyCommitted,
}

/// Per-utterance cancellation and delivery gate. Once cancel returns, no
/// destination call for this utterance can begin.
#[derive(Default)]
pub struct StageCancellation {
    cancelled: AtomicBool,
    gate: Mutex<bool>,
}
impl StageCancellation {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub fn cancel(&self) -> io::Result<CancellationResult> {
        let guard = self
            .gate
            .lock()
            .map_err(|_| io::Error::other("cancellation gate poisoned"))?;
        if *guard {
            return Ok(CancellationResult::AlreadyCommitted);
        }
        self.cancelled.store(true, Ordering::Release);
        Ok(CancellationResult::Cancelled)
    }
}

pub enum StageOutcome {
    Delivered {
        utterance_id: u64,
        fallback_reason: Option<FallbackReason>,
    },
    Cancelled,
    NoSpeech,
    EmptyTranscript,
    DeviceDisconnected,
    AsrTimeout,
    CudaUnavailable,
    AsrCrashed,
    AsrFailed(&'static str),
    CaptureFailed(&'static str),
    CleanupFailed,
    CommandFailed(CommandFailure),
}
/// Worker owner used by the stage. Production keeps the managed launch tree;
/// a session can be supplied by controlled local child fixtures.
pub trait StageAsr {
    fn exited(&mut self) -> io::Result<bool>;
    fn warmup(&mut self, deadline: Deadline, utterance_id: u64) -> io::Result<AsrControl>;
    fn warmup_cancellable(
        &mut self,
        deadline: Deadline,
        id: u64,
        _cancel: &AtomicBool,
    ) -> io::Result<AsrControl> {
        self.warmup(deadline, id)
    }
    fn unload(&mut self, deadline: Deadline) -> io::Result<AsrControl>;
    fn transcribe(
        &mut self,
        lease: PcmLease,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> io::Result<AsrOutcome>;
    fn terminate(&mut self) -> io::Result<()>;
}
impl StageAsr for AsrSession {
    fn exited(&mut self) -> io::Result<bool> {
        AsrSession::exited(self)
    }
    fn warmup(&mut self, deadline: Deadline, utterance_id: u64) -> io::Result<AsrControl> {
        AsrSession::warmup(self, deadline, utterance_id)
    }
    fn unload(&mut self, deadline: Deadline) -> io::Result<AsrControl> {
        AsrSession::unload(self, deadline)
    }
    fn transcribe(
        &mut self,
        lease: PcmLease,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> io::Result<AsrOutcome> {
        AsrSession::transcribe(self, lease, deadline, cancel)
    }
    fn terminate(&mut self) -> io::Result<()> {
        AsrSession::terminate(self)
    }
}
impl StageAsr for ManagedAsr {
    fn exited(&mut self) -> io::Result<bool> {
        self.session()
            .ok_or_else(|| io::Error::other("ASR worker unavailable"))?
            .exited()
    }
    fn warmup(&mut self, deadline: Deadline, utterance_id: u64) -> io::Result<AsrControl> {
        self.session()
            .ok_or_else(|| io::Error::other("ASR worker unavailable"))?
            .warmup(deadline, utterance_id)
    }
    fn warmup_cancellable(
        &mut self,
        deadline: Deadline,
        id: u64,
        cancel: &AtomicBool,
    ) -> io::Result<AsrControl> {
        self.session()
            .ok_or_else(|| io::Error::other("ASR worker unavailable"))?
            .warmup_cancellable(deadline, id, cancel)
    }
    fn unload(&mut self, deadline: Deadline) -> io::Result<AsrControl> {
        self.session()
            .ok_or_else(|| io::Error::other("ASR worker unavailable"))?
            .unload(deadline)
    }
    fn transcribe(
        &mut self,
        lease: PcmLease,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> io::Result<AsrOutcome> {
        self.session()
            .ok_or_else(|| io::Error::other("ASR worker unavailable"))?
            .transcribe(lease, deadline, cancel)
    }
    fn terminate(&mut self) -> io::Result<()> {
        ManagedAsr::terminate(self)
    }
}
// A panicking formatter must also release its scoped cancellation watcher.
struct MarkDone<'a>(&'a AtomicBool);
impl Drop for MarkDone<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
pub(super) type Progress = std::sync::Arc<dyn Fn(usize, usize) + Send + Sync>;

/// A persistent stage owner; the caller supplies the already authenticated ASR
/// child and the current supervisor's LLM availability for each utterance.
pub struct StagePipeline<D, A> {
    asr: A,
    destination: D,
    profile: Profile,
    entries: Vec<Entry>,
    llm_socket: PathBuf,
    pub(super) progress: Option<Progress>,
    raw_asr: Option<(u64, String)>,
    timing: StageTiming,
    chunk_durations: Option<Vec<Duration>>,
    skip_stage2_max_tokens: usize,
}

#[derive(Default, Clone, Copy)]
pub struct StageTiming {
    pub post_vad: Duration,
    pub asr: Duration,
    pub cleanup: Duration,
    pub total_chunks: usize,
    pub fallback_chunks: usize,
    /// Validated result-ready instant, before watcher join or destination.
    pub stage2_done: Option<Instant>,
}
impl<D: FinalDestination, A: StageAsr> StagePipeline<D, A> {
    pub fn new(
        asr: A,
        destination: D,
        profile: Profile,
        entries: Vec<Entry>,
        llm_socket: PathBuf,
    ) -> Self {
        Self {
            asr,
            destination,
            profile,
            entries,
            llm_socket,
            progress: None,
            raw_asr: None,
            timing: StageTiming::default(),
            chunk_durations: None,
            skip_stage2_max_tokens: 0,
        }
    }
    pub fn set_skip_stage2_max_tokens(&mut self, max_tokens: usize) {
        self.skip_stage2_max_tokens = max_tokens;
    }
    pub fn asr_exited(&mut self) -> io::Result<bool> {
        self.asr.exited()
    }
    /// T5: transcribe a display-only segment lease on the same serial
    /// worker. The lease is consumed and scrubbed by the ASR trait
    /// impl on every outcome; the result never enters cleanup/delivery.
    pub fn transcribe_lease(
        &mut self,
        lease: PcmLease,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> AsrOutcome {
        match self.asr.transcribe(lease, deadline, cancel) {
            Ok(outcome) => outcome,
            Err(_) => AsrOutcome::Failed("transcription"),
        }
    }
    pub fn destination(&self) -> &D {
        &self.destination
    }
    pub fn destination_mut(&mut self) -> &mut D {
        &mut self.destination
    }
    pub fn reset_scorer(&mut self) {
        self.raw_asr = None;
        self.timing = StageTiming::default();
        self.chunk_durations = None;
    }
    pub fn set_context(&mut self, profile: Profile, entries: Vec<Entry>) {
        self.profile = profile;
        self.entries = entries;
    }
    /// Complete ordered long-chunk observations, or None when unavailable.
    pub fn chunk_durations(&self) -> Option<&[Duration]> {
        self.chunk_durations.as_deref()
    }
    pub fn take_raw_asr(&mut self) -> Option<(u64, String)> {
        self.raw_asr.take()
    }
    pub fn timing(&self) -> StageTiming {
        self.timing
    }
    pub fn warmup(&mut self, deadline: Deadline, utterance_id: u64) -> io::Result<AsrControl> {
        self.asr.warmup(deadline, utterance_id)
    }
    pub fn warmup_cancellable(
        &mut self,
        deadline: Deadline,
        id: u64,
        cancel: &AtomicBool,
    ) -> io::Result<AsrControl> {
        self.asr.warmup_cancellable(deadline, id, cancel)
    }
    pub fn unload(&mut self, deadline: Deadline) -> io::Result<AsrControl> {
        self.asr.unload(deadline)
    }
    pub fn terminate(&mut self) -> io::Result<()> {
        self.asr.terminate()
    }
    /// Retire the old worker before invoking the replacement factory.
    pub fn restart_asr(&mut self, spawn: impl FnOnce() -> io::Result<A>) -> io::Result<()> {
        self.asr.terminate()?;
        self.asr = spawn()?;
        Ok(())
    }
    pub fn dictate(
        &mut self,
        lease: PcmLease,
        availability: LlmAvailability,
        deadline: Deadline,
        cancel: &StageCancellation,
    ) -> io::Result<StageOutcome> {
        self.dictate_with(lease, deadline, cancel, || availability)
    }
    pub fn dictate_with(
        &mut self,
        lease: PcmLease,
        deadline: Deadline,
        cancel: &StageCancellation,
        availability: impl FnOnce() -> LlmAvailability,
    ) -> io::Result<StageOutcome> {
        self.raw_asr = None;
        self.timing = StageTiming::default();
        self.chunk_durations = None;
        let duration = lease.post_vad_duration();
        self.timing.post_vad = duration;
        let started = Instant::now();
        let result = self.asr.transcribe(lease, deadline, &cancel.cancelled);
        self.timing.asr = started.elapsed();
        let result = match result {
            Ok(value) => value,
            Err(_) => return Ok(StageOutcome::AsrFailed("asr_io")),
        };
        let (id, text) = match result {
            AsrOutcome::Text { utterance_id, text } => (utterance_id, text),
            AsrOutcome::Cancelled => return Ok(StageOutcome::Cancelled),
            AsrOutcome::Timeout => return Ok(StageOutcome::AsrTimeout),
            AsrOutcome::CudaUnavailable => return Ok(StageOutcome::CudaUnavailable),
            AsrOutcome::Crashed => return Ok(StageOutcome::AsrCrashed),
            AsrOutcome::Failed(reason) => return Ok(StageOutcome::AsrFailed(reason)),
        };
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        if text.trim().is_empty() {
            return Ok(StageOutcome::EmptyTranscript);
        }
        let cleanup_started = Instant::now();
        let mut cleanup = CleanupPipeline::new(
            self.profile,
            self.entries.clone(),
            &self.llm_socket,
            availability(),
            duration,
        );
        cleanup.set_skip_stage2_max_tokens(self.skip_stage2_max_tokens);
        if let Some(on_chunk) = self.progress.clone() {
            cleanup.set_progress_handler(move |k, n| on_chunk(k, n));
        }
        let handle = cleanup.cancellation_handle();
        let done = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            let _done = MarkDone(&done);
            scope.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if cancel.cancelled.load(Ordering::Acquire) {
                        handle.cancel();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            let result = cleanup.clean_dictation_managed(id, &text);
            // Assembly is part of Stage 2: capture the endpoint only after the
            // ordered final text exists, before joining the cancellation watcher.
            let assembled = result.as_ref().ok().map(|value| value.text());
            let stage2_done = assembled.as_ref().map(|_| Instant::now());

            (result, assembled, stage2_done)
        });
        let (result, assembled, stage2_done) = result;
        self.timing.cleanup = cleanup_started.elapsed();
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        let result = match result {
            Ok(value) => value,
            Err(_) => return Ok(StageOutcome::CleanupFailed),
        };
        self.timing.total_chunks = result.total_chunks();
        self.timing.fallback_chunks = result.fallback_chunks();
        let fallback_reason = result.first_fallback_reason();
        let mut gate = cancel
            .gate
            .lock()
            .map_err(|_| io::Error::other("cancellation gate poisoned"))?;
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        self.timing.stage2_done = stage2_done;
        if duration > Duration::from_secs(15)
            && cleanup.chunk_durations().len() == result.total_chunks()
        {
            self.chunk_durations = Some(cleanup.chunk_durations().to_vec());
        }
        self.destination
            .deliver(
                id,
                assembled.expect("successful cleanup has assembled text"),
            )
            .map_err(|_| io::Error::other("destination failed"))?;
        *gate = true;
        self.raw_asr = Some((id, text));
        Ok(StageOutcome::Delivered {
            utterance_id: id,
            fallback_reason,
        })
    }
    pub fn command(
        &mut self,
        lease: PcmLease,
        source: Option<&str>,
        availability: LlmAvailability,
        deadline: Deadline,
        cancel: &StageCancellation,
    ) -> io::Result<StageOutcome> {
        self.command_with(lease, source, deadline, cancel, || availability)
    }
    pub fn command_with(
        &mut self,
        lease: PcmLease,
        source: Option<&str>,
        deadline: Deadline,
        cancel: &StageCancellation,
        availability: impl FnOnce() -> LlmAvailability,
    ) -> io::Result<StageOutcome> {
        self.raw_asr = None;
        self.timing = StageTiming::default();
        self.chunk_durations = None;
        let duration = lease.post_vad_duration();
        self.timing.post_vad = duration;
        let started = Instant::now();
        let result = self.asr.transcribe(lease, deadline, &cancel.cancelled);
        self.timing.asr = started.elapsed();
        let result = match result {
            Ok(value) => value,
            Err(_) => return Ok(StageOutcome::AsrFailed("asr_io")),
        };
        let (id, instruction) = match result {
            AsrOutcome::Text { utterance_id, text } => (utterance_id, text),
            AsrOutcome::Cancelled => return Ok(StageOutcome::Cancelled),
            AsrOutcome::Timeout => return Ok(StageOutcome::AsrTimeout),
            AsrOutcome::CudaUnavailable => return Ok(StageOutcome::CudaUnavailable),
            AsrOutcome::Crashed => return Ok(StageOutcome::AsrCrashed),
            AsrOutcome::Failed(reason) => return Ok(StageOutcome::AsrFailed(reason)),
        };
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        if instruction.trim().is_empty() {
            return Ok(StageOutcome::CommandFailed(CommandFailure::InvalidOutput));
        }
        let cleanup_started = Instant::now();
        let mut cleanup = CleanupPipeline::new(
            self.profile,
            self.entries.clone(),
            &self.llm_socket,
            availability(),
            duration,
        );
        let handle = cleanup.cancellation_handle();
        let done = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            let _done = MarkDone(&done);
            scope.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if cancel.cancelled.load(Ordering::Acquire) {
                        handle.cancel();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            let request = match source {
                Some(source) => CommandRequest::FromClipboard {
                    utterance_id: id,
                    instruction: &instruction,
                    source,
                },
                None => CommandRequest::Draft {
                    utterance_id: id,
                    instruction: &instruction,
                },
            };
            let result = cleanup.run_command_managed(request);
            let stage2_done = match &result {
                Ok(Ok(_)) => Some(Instant::now()),
                _ => None,
            };

            (result, stage2_done)
        });
        let (result, stage2_done) = result;
        self.timing.cleanup = cleanup_started.elapsed();
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        let text = match result {
            Ok(Ok(text)) => text,
            Ok(Err(error)) => return Ok(StageOutcome::CommandFailed(error)),
            Err(_) => return Ok(StageOutcome::CleanupFailed),
        };
        let mut gate = cancel
            .gate
            .lock()
            .map_err(|_| io::Error::other("cancellation gate poisoned"))?;
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        self.timing.stage2_done = stage2_done;
        self.destination
            .deliver(id, text)
            .map_err(|_| io::Error::other("destination failed"))?;
        *gate = true;
        self.raw_asr = Some((id, instruction));
        Ok(StageOutcome::Delivered {
            utterance_id: id,
            fallback_reason: None,
        })
    }
}
