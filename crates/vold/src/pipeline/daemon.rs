//! Persistent in-process coordinator for capture, workers, and the stage seam.
use super::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline};
use crate::{
    capture::{Capture, CaptureController, CaptureSource, PcmStore, SpeechDetector},
    cleanup::{Entry, LlmAvailability, Profile},
    supervision::{
        AsrControl, AsrOutcome, CrashWindow, Deadline, ManagedAsr, ManagedLlama, WorkerRecovery,
    },
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineNotice {
    ColdWarmup(u64),
    Cleared(u64),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    Recording,
    Busy,
    MicUnavailable,
    CudaUnavailable,
    AsrTimeout,
    AsrCrashed,
    AsrFailed,
}

type ChildRegistry = std::sync::Arc<
    std::sync::Mutex<(
        bool,
        Vec<std::sync::Arc<std::sync::Mutex<std::process::Child>>>,
        Vec<(u64, std::fs::File, Option<std::fs::File>)>,
    )>,
>;

type AsrWarmupResult = (
    StagePipeline<MemoryDestination, ManagedAsr>,
    io::Result<AsrControl>,
    bool,
);

/// T5 in-flight segment transcription: (stage, utterance, segment, outcome).
type LivePartialResult = (
    StagePipeline<MemoryDestination, ManagedAsr>,
    u64,
    u32,
    AsrOutcome,
);

fn wait_for_retry(at: Instant, deadline: Instant, cancel: &AtomicBool) -> bool {
    if at >= deadline {
        return false;
    }
    while Instant::now() < at {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        std::thread::sleep(
            at.saturating_duration_since(Instant::now())
                .min(Duration::from_millis(10)),
        );
    }
    !cancel.load(Ordering::Acquire)
}

/// Recovery history survives replacement of a pipeline owner.
#[derive(Clone)]
pub struct PipelineRecovery {
    asr_breaker: CrashWindow,
    asr_failures: u32,
    asr_retry: Option<Instant>,
    llama_recovery: WorkerRecovery,
}

impl PipelineRecovery {
    pub fn recovery_health(&self, now: Instant) -> (&'static str, u64) {
        if self.asr_breaker.is_open() {
            ("paused", 0)
        } else if let Some(at) = self.asr_retry {
            (
                "retrying",
                at.saturating_duration_since(now).as_millis() as u64,
            )
        } else {
            ("unavailable", 0)
        }
    }
    pub fn may_reconstruct(&self, now: Instant) -> bool {
        !self.asr_breaker.is_open() && self.asr_retry.is_none_or(|at| now >= at)
    }
    pub fn reset(&mut self) {
        self.asr_breaker.reset();
        self.asr_failures = 0;
        self.asr_retry = None;
        self.llama_recovery.reset();
    }
    pub fn record_lost_worker(&mut self, now: Instant) {
        if !self.asr_breaker.record_exit(now) {
            let seconds = (1u64 << self.asr_failures.min(5)).min(30);
            self.asr_failures = self.asr_failures.saturating_add(1);
            self.asr_retry = Some(now + Duration::from_secs(seconds));
        }
    }
}

/// One daemon owns the capture controller (and its PcmStore lock), worker
/// lifecycles, output and notice state for all utterances.
pub struct DaemonPipeline<S, V> {
    capture: Option<CaptureController<S, V>>,
    stage: Option<StagePipeline<MemoryDestination, ManagedAsr>>,
    asr_task: Option<mpsc::Receiver<AsrWarmupResult>>,
    pending_context: Option<(Profile, Vec<Entry>)>,
    asr_cancel: Arc<AtomicBool>,
    child_registry: Option<ChildRegistry>,
    llama_task: Option<mpsc::Receiver<io::Result<ManagedLlama>>>,
    llama_cancel: Arc<AtomicBool>,
    asr_fault: Option<AsrControl>,
    terminal: Option<(u64, StageOutcome)>,
    home: PathBuf,
    runtime: PathBuf,
    asr_executable: PathBuf,
    llama: Option<ManagedLlama>,
    llama_recovery: WorkerRecovery,
    llama_desired: bool,
    llama_enabled: bool,
    progress: Option<super::stage::Progress>,
    warmup_limit: Duration,
    asr_base: Duration,
    asr_per_second: Duration,
    #[cfg(test)]
    llama_test_launches: Option<usize>,
    asr_warm: bool,
    active: Option<u64>,
    cold_notice: Option<u64>,
    notices: Vec<PipelineNotice>,
    asr_breaker: CrashWindow,
    asr_failures: u32,
    asr_retry: Option<Instant>,
    last_activity: Instant,
    idle_unload: Option<Duration>,
    // T5 display-only segment queue/pump (daemon-side; worker stays dumb).
    live_queue: super::partial_queue::PartialQueue,
    live_partial_task: Option<mpsc::Receiver<LivePartialResult>>,
    live_partial_cancel: Arc<AtomicBool>,
    live_enabled: bool,
    live_tap: Vec<i16>,
    live_tap_start: u64,
    #[cfg(feature = "native-capture")]
    live_segmenter: Option<crate::capture::segmenter::Segmenter<crate::capture::silero::SileroVad>>,
    #[cfg(feature = "native-capture")]
    _vad_generation: Option<crate::models::VerifiedAssets>,
}
impl<S: CaptureSource, V: SpeechDetector> DaemonPipeline<S, V> {
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        source: S,
        vad: V,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
    ) -> io::Result<Self> {
        if !home.is_absolute() || !runtime.is_absolute() || !asr_executable.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pipeline path",
            ));
        }
        let store = PcmStore::open(runtime)?;
        store.sweep()?;
        Self::open_with_store(
            home,
            runtime,
            asr_executable,
            source,
            vad,
            profile,
            entries,
            deadline,
            store,
            None,
            None,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn open_with_store(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        source: S,
        vad: V,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
        store: PcmStore,
        cancel: Option<&AtomicBool>,
        authority: Option<&AtomicBool>,
        registry: Option<&ChildRegistry>,
    ) -> io::Result<Self> {
        let asr = match (cancel, authority, registry) {
            (Some(cancel), Some(authority), Some(registry)) => {
                ManagedAsr::spawn_cancellable_guarded(
                    home,
                    runtime,
                    asr_executable,
                    deadline,
                    cancel,
                    authority,
                    registry,
                )?
            }
            (Some(cancel), _, _) => {
                ManagedAsr::spawn_cancellable(home, runtime, asr_executable, deadline, cancel)?
            }
            (None, _, _) => ManagedAsr::spawn(home, runtime, asr_executable, deadline)?,
        };
        let capture = CaptureController::new(source, vad, store);
        let stage = StagePipeline::new(
            asr,
            MemoryDestination::default(),
            profile,
            entries,
            runtime.join("vold/llm.sock"),
        );
        Ok(Self {
            capture: Some(capture),
            stage: Some(stage),
            asr_task: None,
            pending_context: None,
            asr_cancel: Arc::new(AtomicBool::new(false)),
            child_registry: registry.cloned(),
            llama_task: None,
            llama_cancel: Arc::new(AtomicBool::new(false)),
            asr_fault: None,
            terminal: None,
            home: home.into(),
            runtime: runtime.into(),
            asr_executable: asr_executable.into(),
            llama: None,
            llama_recovery: WorkerRecovery::default(),
            llama_desired: false,
            llama_enabled: true,
            progress: None,
            warmup_limit: crate::supervision::WARMUP_TIMEOUT,
            asr_base: Duration::from_secs(3),
            asr_per_second: Duration::from_millis(100),
            #[cfg(test)]
            llama_test_launches: None,
            asr_warm: false,
            active: None,
            cold_notice: None,
            notices: Vec::new(),
            asr_breaker: CrashWindow::default(),
            asr_failures: 0,
            asr_retry: None,
            last_activity: Instant::now(),
            idle_unload: Some(Duration::from_secs(600)),
            live_queue: super::partial_queue::PartialQueue::new(false),
            live_partial_task: None,
            live_partial_cancel: Arc::new(AtomicBool::new(false)),
            live_enabled: false,
            live_tap: Vec::new(),
            live_tap_start: 0,
            #[cfg(feature = "native-capture")]
            live_segmenter: None,
            #[cfg(feature = "native-capture")]
            _vad_generation: None,
        })
    }
    pub fn with_asr_timeouts(
        mut self,
        warmup: Duration,
        base: Duration,
        per_second: Duration,
    ) -> Self {
        self.warmup_limit = warmup;
        self.asr_base = base;
        self.asr_per_second = per_second;
        self
    }
    pub fn with_skip_stage2_max_tokens(mut self, max_tokens: u64) -> Self {
        if let Some(stage) = self.stage.as_mut() {
            stage.set_skip_stage2_max_tokens(max_tokens as usize);
        }
        self
    }
    /// T7.1: warm on PTT press so warmup overlaps speaking time.
    /// No-op unless enabled; `prewarm` already refuses to spawn while the
    /// ASR breaker is open or an utterance/terminal is active.
    pub fn warm_on_press(
        &mut self,
        deadline: Deadline,
        enable_llm: bool,
        enabled: bool,
    ) -> io::Result<()> {
        if !enabled {
            return Ok(());
        }
        self.prewarm(deadline, enable_llm)
    }
    /// T5: enable the daemon-side segment queue pump. Segment PCM is
    /// transcribed on the existing serial ASR worker via the stage
    /// handoff; results are display-only `PartialText` upstream.
    pub fn with_live_transcript_enabled(mut self, enabled: bool) -> Self {
        self.live_enabled = enabled;
        self
    }
    pub fn live_partial_dropped(&self) -> u64 {
        self.live_queue.dropped()
    }
    pub fn live_partial_skipped_cold(&self) -> u64 {
        self.live_queue.skipped_cold()
    }
    /// Enqueue one closed segment's PCM (LE s16 bytes) for display-only
    /// transcription. Cold/busy/stale segments are dropped per queue
    /// contract; a warm idle worker starts immediately.
    pub fn submit_live_segment_pcm(
        &mut self,
        utterance_id: u64,
        segment_id: u32,
        pcm: Vec<u8>,
    ) -> super::partial_queue::EnqueueOutcome {
        if !self.live_enabled {
            return super::partial_queue::EnqueueOutcome::Stale;
        }
        // Queue warmth tracks worker readiness, not idleness: segments
        // buffer (cap 2, drop-oldest) while one is in flight.
        self.live_queue.set_worker_warm(self.asr_warm);
        let outcome = self
            .live_queue
            .enqueue(super::partial_queue::PartialRequest {
                utterance_id,
                segment_id,
                pcm,
            });
        self.pump_live_partial();
        outcome
    }
    fn pump_live_partial(&mut self) {
        if !self.live_enabled || self.live_partial_task.is_some() || !self.asr_warm {
            return;
        }
        let Some(mut stage) = self.stage.take() else {
            return;
        };
        let Some(mut request) = self.live_queue.take_next() else {
            self.stage = Some(stage);
            return;
        };
        let mut samples: Vec<i16> = request
            .pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        request.pcm.fill(0);
        let lease = self.capture.as_ref().and_then(|capture| {
            capture
                .lease_for_samples(request.utterance_id, &samples)
                .ok()
        });
        samples.fill(0);
        let Some(lease) = lease else {
            self.stage = Some(stage);
            return;
        };
        let seconds = (request.pcm.len() / 32000) as f64 + 0.032;
        let deadline =
            Deadline(Instant::now() + self.asr_base + self.asr_per_second.mul_f64(seconds));
        let cancel = Arc::new(AtomicBool::new(false));
        self.live_partial_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        self.live_partial_task = Some(rx);
        let (uid, segment_id) = (request.utterance_id, request.segment_id);
        std::thread::spawn(move || {
            let outcome = stage.transcribe_lease(lease, deadline, &cancel);
            let _ = tx.send((stage, uid, segment_id, outcome));
        });
    }
    fn reclaim_live_partial(&mut self, finishing: bool) -> Option<(u64, u32, String)> {
        let receiver = self.live_partial_task.as_ref()?;
        match receiver.try_recv() {
            Ok((mut stage, uid, segment_id, outcome)) => {
                self.live_partial_task = None;
                if let Some((profile, entries)) = self.pending_context.take() {
                    stage.set_context(profile, entries);
                }
                self.stage = Some(stage);
                if !finishing
                    && matches!(
                        outcome,
                        AsrOutcome::Crashed | AsrOutcome::Timeout | AsrOutcome::CudaUnavailable
                    )
                {
                    self.crash();
                }
                self.pump_live_partial();
                match outcome {
                    AsrOutcome::Text { text, .. } => Some((uid, segment_id, text)),
                    _ => None,
                }
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                // Stage was lost with the panicking thread; its session
                // drop terminates the worker. Account like a lost warmup.
                self.live_partial_task = None;
                if !finishing {
                    self.crash();
                }
                None
            }
        }
    }
    /// Poll for a finished segment result and reclaim the stage.
    /// Returns `(utterance_id, segment_id, display_text)` on success.
    pub fn poll_live_partial(&mut self) -> Option<(u64, u32, String)> {
        self.reclaim_live_partial(false)
    }
    /// D5 preemption: cancel the in-flight segment and drop queued
    /// partials so the final request never waits behind them. Runs on
    /// the finishing thread, not the event loop.
    fn reclaim_live_partial_blocking(&mut self) {
        self.live_partial_cancel.store(true, Ordering::Release);
        self.live_queue.invalidate(None);
        while self.live_partial_task.is_some() {
            let _ = self.reclaim_live_partial(true);
            if self.live_partial_task.is_some() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.scrub_live_tap();
    }
    /// Zero and drop the live tap and the live segmenter's pending tail.
    /// Call only once the utterance is over (finish, shutdown, cancel or
    /// fault). The event loop drains the tap only for the active capture,
    /// and every caller holds `&mut self`, so no drain interleaves.
    fn scrub_live_tap(&mut self) {
        self.live_tap.fill(0);
        self.live_tap.clear();
        self.live_tap.shrink_to(0);
        self.live_tap_start = 0;
        #[cfg(feature = "native-capture")]
        if let Some(segmenter) = self.live_segmenter.as_mut() {
            segmenter.cancel();
        }
    }
    pub fn set_progress_handler(&mut self, handler: impl Fn(usize, usize) + Send + Sync + 'static) {
        self.progress = Some(Arc::new(handler));
    }
    pub fn worker_health(&self, now: Instant) -> (&'static str, &'static str, u64) {
        let (asr, ms) = if self.asr_breaker.is_open() || self.asr_retry.is_some() {
            self.recovery_snapshot().recovery_health(now)
        } else if self.asr_task.is_some() {
            ("warming", 0)
        } else if self.asr_warm {
            ("ready", 0)
        } else {
            ("cold", 0)
        };
        let cleanup = if !self.llama_enabled {
            "disabled"
        } else if self.llama_recovery.is_open() {
            "paused"
        } else if self.llama.is_some() {
            "ready"
        } else if self.llama_task.is_some() {
            "warming"
        } else if self.llama_desired {
            "retrying"
        } else {
            "cold"
        };
        (asr, cleanup, ms)
    }
    pub fn recovery_snapshot(&self) -> PipelineRecovery {
        PipelineRecovery {
            asr_breaker: self.asr_breaker.clone(),
            asr_failures: self.asr_failures,
            asr_retry: self.asr_retry,
            llama_recovery: self.llama_recovery.clone(),
        }
    }
    pub fn restore_opening_recovery(&mut self, recovery: WorkerRecovery) {
        let (breaker, failures, _) = recovery.into_parts();
        self.asr_breaker = breaker;
        self.asr_failures = failures;
        self.asr_retry = None;
    }
    pub fn restore_recovery(&mut self, recovery: PipelineRecovery) {
        self.asr_breaker = recovery.asr_breaker;
        self.asr_failures = recovery.asr_failures;
        self.asr_retry = None; // The replacement worker has already started.
        self.llama_recovery = recovery.llama_recovery;
    }
    pub fn with_idle_unload(mut self, idle_unload: Option<Duration>) -> Self {
        self.idle_unload = idle_unload;
        self
    }
    pub fn llama_desired(&self) -> bool {
        self.llama_desired
    }
    pub fn source_mut(&mut self) -> &mut S {
        self.capture.as_mut().expect("capture owner").source_mut()
    }
    pub fn take_completion(&mut self) -> Option<(u64, String)> {
        self.stage.as_mut()?.destination_mut().completions.pop()
    }
    pub fn take_raw_asr(&mut self) -> Option<(u64, String)> {
        self.stage.as_mut()?.take_raw_asr()
    }
    pub fn stage_timing(&self) -> Option<super::StageTiming> {
        Some(self.stage.as_ref()?.timing())
    }
    /// Private scorer observations for the last completed long dictation.
    pub fn stage_chunk_durations(&self) -> Option<&[Duration]> {
        self.stage.as_ref()?.chunk_durations()
    }
    pub fn destination(&self) -> Option<&MemoryDestination> {
        self.stage.as_ref().map(StagePipeline::destination)
    }
    pub fn take_terminal(&mut self) -> Option<(u64, StageOutcome)> {
        self.terminal.take()
    }
    pub fn notices(&self) -> &[PipelineNotice] {
        &self.notices
    }
    pub fn take_notices(&mut self) -> Vec<PipelineNotice> {
        std::mem::take(&mut self.notices)
    }
    pub fn poll_audio_level(&mut self) -> Option<f64> {
        self.capture.as_mut()?.poll_level()
    }
    fn clear_notice(&mut self, id: u64) {
        if self.cold_notice == Some(id) {
            self.notices.push(PipelineNotice::Cleared(id));
            self.cold_notice = None;
        }
    }
    fn retry_cuda(&mut self) {
        // A failed native initialization may be cached for the child's
        // lifetime. Recreate it without charging the crash window.
        self.asr_warm = false;
        self.asr_retry = Some(Instant::now() + Duration::from_secs(1));
    }
    fn crash(&mut self) {
        let now = Instant::now();
        self.asr_warm = false;
        if !self.asr_breaker.record_exit(now) {
            let seconds = (1u64 << self.asr_failures.min(5)).min(30);
            self.asr_failures = self.asr_failures.saturating_add(1);
            self.asr_retry = Some(now + Duration::from_secs(seconds));
        } else {
            self.asr_retry = None;
        }
    }
    fn poll_workers(&mut self) {
        if let Some(receiver) = self.asr_task.as_ref() {
            match receiver.try_recv() {
                Ok((stage, result, attempted)) => {
                    let mut stage = stage;
                    if let Some((profile, entries)) = self.pending_context.take() {
                        stage.set_context(profile, entries);
                    }
                    self.stage = Some(stage);
                    self.asr_task = None;
                    let status = result.unwrap_or(AsrControl::Crashed);
                    if status == AsrControl::Ready {
                        self.asr_warm = true;
                        self.asr_retry = None;
                        self.asr_fault = None;
                        if self.active.is_none() {
                            self.last_activity = Instant::now();
                        }
                    } else {
                        if self.active.is_some() {
                            self.asr_fault = Some(status);
                        } else {
                            self.asr_fault = None;
                        }
                        if status == AsrControl::CudaUnavailable {
                            self.retry_cuda();
                        } else if attempted
                            && matches!(status, AsrControl::Timeout | AsrControl::Crashed)
                        {
                            self.crash();
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.asr_task = None;
                    if self.active.is_some() {
                        self.asr_fault = Some(AsrControl::Crashed);
                    } else {
                        self.asr_fault = None;
                    }
                    // The owner will retire this pipeline and count the loss once.
                    self.asr_warm = false;
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        if let Some(receiver) = self.llama_task.as_ref() {
            match receiver.try_recv() {
                Ok(result) => {
                    match result {
                        Ok(worker) => {
                            self.llama = Some(worker);
                            if self.active.is_none() {
                                self.last_activity = Instant::now();
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {
                            self.llama_recovery.record_crash(Instant::now())
                        }
                        Err(_) => self.llama_recovery.defer(Instant::now()),
                    }
                    self.llama_task = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.llama_task = None;
                    self.llama_recovery.record_crash(Instant::now());
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        if self
            .llama
            .as_mut()
            .is_some_and(|worker| worker.exited().unwrap_or(false))
            && self
                .llama
                .as_mut()
                .is_some_and(|worker| worker.terminate().is_ok())
        {
            self.llama = None;
            self.llama_recovery.record_crash(Instant::now());
        }
        if self.asr_retry.is_none()
            && !self.asr_breaker.is_open()
            && self
                .stage
                .as_mut()
                .is_some_and(|stage| stage.asr_exited().unwrap_or(false))
        {
            self.crash();
        }
        if self.asr_warm && (!self.llama_enabled || self.llama.is_some()) {
            if let Some(id) = self.cold_notice {
                self.clear_notice(id);
            }
        }
    }
    fn schedule_llama(&mut self, deadline: Deadline) {
        if !self.llama_desired
            || self.llama.is_some()
            || self.llama_task.is_some()
            || !self.llama_recovery.may_start(Instant::now())
        {
            return;
        }
        #[cfg(test)]
        if let Some(count) = self.llama_test_launches.as_mut() {
            *count += 1;
            let (tx, rx) = mpsc::sync_channel(1);
            tx.send(Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "test worker exit",
            )))
            .unwrap();
            self.llama_task = Some(rx);
            return;
        }
        let home = self.home.clone();
        let runtime = self.runtime.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.llama_task = Some(rx);
        self.llama_cancel.store(false, Ordering::Release);
        let cancel = Arc::clone(&self.llama_cancel);
        let registry = self.child_registry.clone();
        std::thread::spawn(move || {
            let result = match registry.as_ref() {
                Some(registry) => ManagedLlama::spawn_cancellable_registered(
                    &home, &runtime, deadline, &cancel, registry,
                ),
                None => ManagedLlama::spawn_cancellable(&home, &runtime, deadline, &cancel),
            };
            let _ = tx.send(result);
        });
    }
    fn schedule_asr(&mut self, id: u64, deadline: Deadline) -> io::Result<()> {
        let deadline = Deadline(deadline.0.min(Instant::now() + self.warmup_limit));
        if !self.asr_warm && self.asr_task.is_none() {
            let mut stage = self
                .stage
                .take()
                .ok_or_else(|| io::Error::other("ASR stage unavailable"))?;
            let retry = self.asr_retry;
            let home = self.home.clone();
            let runtime = self.runtime.clone();
            let executable = self.asr_executable.clone();
            let registry = self.child_registry.clone();
            let (tx, rx) = mpsc::sync_channel(1);
            self.asr_task = Some(rx);
            self.asr_fault = None;
            self.asr_cancel.store(false, Ordering::Release);
            let cancel = Arc::clone(&self.asr_cancel);
            std::thread::spawn(move || {
                let mut attempted = false;
                let result = (|| -> io::Result<AsrControl> {
                    if let Some(at) = retry {
                        if !wait_for_retry(at, deadline.0, &cancel) {
                            return Ok(AsrControl::Timeout);
                        }
                        attempted = true;
                        stage.restart_asr(|| match registry.as_ref() {
                            Some(registry) => ManagedAsr::spawn_cancellable_registered(
                                &home,
                                &runtime,
                                &executable,
                                deadline,
                                &cancel,
                                registry,
                            ),
                            None => ManagedAsr::spawn_cancellable(
                                &home,
                                &runtime,
                                &executable,
                                deadline,
                                &cancel,
                            ),
                        })?;
                    }
                    attempted = true;
                    stage.warmup_cancellable(deadline, id, &cancel)
                })();
                let _ = tx.send((stage, result, attempted));
            });
        }
        Ok(())
    }
    pub fn reset_llama_breaker(&mut self) {
        self.llama_recovery.reset();
    }
    pub fn prewarm(&mut self, deadline: Deadline, enable_llm: bool) -> io::Result<()> {
        self.poll_workers();
        if self.active.is_some() || self.terminal.is_some() || self.asr_breaker.is_open() {
            return Ok(());
        }
        self.last_activity = Instant::now();
        self.llama_enabled = enable_llm;
        if enable_llm {
            self.llama_desired = true;
            self.schedule_llama(deadline);
        }
        self.schedule_asr(0, deadline)
    }
    pub fn start(&mut self, id: u64, deadline: Deadline) -> io::Result<StartOutcome> {
        self.poll_workers();
        if self.active.is_some() || self.terminal.is_some() {
            return Ok(StartOutcome::Busy);
        }
        if self.asr_breaker.is_open() {
            return Ok(StartOutcome::AsrCrashed);
        }
        self.last_activity = Instant::now();
        self.pending_context = None;
        if let Some(stage) = self.stage.as_mut() {
            stage.reset_scorer();
        }
        if !self.asr_warm || (self.llama_enabled && self.llama.is_none()) {
            self.cold_notice = Some(id);
            self.notices.push(PipelineNotice::ColdWarmup(id));
        }
        self.llama_desired = self.llama_enabled;
        self.schedule_llama(deadline);
        self.schedule_asr(id, deadline)?;
        if let Err(error) = self.capture.as_mut().expect("capture owner").start(id) {
            self.clear_notice(id);
            return match error {
                crate::capture::CaptureError::Source(crate::capture::SourceError::Unavailable) => {
                    Ok(StartOutcome::MicUnavailable)
                }
                _ => Err(io::Error::other("capture start failed")),
            };
        }
        self.active = Some(id);
        self.live_queue.begin_utterance(id);
        self.scrub_live_tap();
        #[cfg(feature = "native-capture")]
        if let Some(segmenter) = self.live_segmenter.as_mut() {
            segmenter.reset();
        }
        Ok(StartOutcome::Recording)
    }
    fn settle_warmup_fault(&mut self) -> io::Result<()> {
        if let (Some(id), Some(fault)) = (self.active, self.asr_fault) {
            // CaptureController revokes its active state before asking the
            // source to stop; a source error must not suppress the terminal.
            let _ = self.capture.as_mut().expect("capture owner").cancel(id);
            self.active = None;
            self.asr_fault = None;
            self.clear_notice(id);
            self.scrub_live_tap();
            self.terminal = Some((
                id,
                match fault {
                    AsrControl::CudaUnavailable => StageOutcome::CudaUnavailable,
                    AsrControl::Timeout => StageOutcome::AsrTimeout,
                    AsrControl::Crashed => StageOutcome::AsrCrashed,
                    _ => StageOutcome::AsrFailed("warmup"),
                },
            ));
        }
        Ok(())
    }
    /// Reap completed warmup tasks without delaying capture or control input.
    pub fn poll(&mut self) -> io::Result<()> {
        self.poll_workers();
        self.settle_warmup_fault()
    }
    pub fn cancel_capture(
        &mut self,
        id: u64,
        cancel: &StageCancellation,
    ) -> io::Result<super::CancellationResult> {
        let outcome = cancel.cancel()?;
        self.live_partial_cancel.store(true, Ordering::Release);
        self.live_queue.invalidate(None);
        if self.active == Some(id) {
            self.active = None;
            self.clear_notice(id);
            self.scrub_live_tap();
            self.capture
                .as_mut()
                .expect("capture owner")
                .cancel(id)
                .map_err(|_| io::Error::other("capture cancel failed"))?;
        }
        Ok(outcome)
    }
    pub fn finish_dictation(
        &mut self,
        id: u64,
        cancel: &StageCancellation,
    ) -> io::Result<StageOutcome> {
        self.finish_stage(id, cancel, None)
    }
    pub fn finish_command(
        &mut self,
        id: u64,
        source: Option<&str>,
        cancel: &StageCancellation,
    ) -> io::Result<StageOutcome> {
        self.finish_stage(id, cancel, Some(source))
    }
    fn finish_stage(
        &mut self,
        id: u64,
        cancel: &StageCancellation,
        command: Option<Option<&str>>,
    ) -> io::Result<StageOutcome> {
        if self.active != Some(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no active capture",
            ));
        }
        // D5: the final request preempts display-only partials.
        self.reclaim_live_partial_blocking();
        self.last_activity = Instant::now();
        let mut lease = match self.capture.as_mut().expect("capture owner").finish(id) {
            Ok(lease) => lease,
            Err(crate::capture::CaptureError::NoSpeech) => {
                self.active = None;
                self.clear_notice(id);
                return Ok(StageOutcome::NoSpeech);
            }
            Err(crate::capture::CaptureError::Source(
                crate::capture::SourceError::Disconnected,
            )) => {
                self.active = None;
                self.clear_notice(id);
                return Ok(StageOutcome::DeviceDisconnected);
            }
            Err(error) => {
                use crate::capture::{CaptureError, SourceError};
                self.active = None;
                self.clear_notice(id);
                return Ok(match error {
                    CaptureError::Source(SourceError::Cancelled) => StageOutcome::Cancelled,
                    CaptureError::Source(SourceError::InvalidBuffer) => {
                        StageOutcome::CaptureFailed("invalid_buffer")
                    }
                    CaptureError::Source(_) => StageOutcome::CaptureFailed("capture"),
                    CaptureError::Storage(_) => StageOutcome::CaptureFailed("pcm_storage"),
                    CaptureError::Vad(_) => StageOutcome::CaptureFailed("vad"),
                    CaptureError::InvalidState => StageOutcome::CaptureFailed("capture_state"),
                    CaptureError::NoSpeech => StageOutcome::NoSpeech,
                });
            }
        };
        while self.asr_task.is_some() {
            if cancel.is_cancelled() {
                lease.cleanup()?;
                self.active = None;
                self.clear_notice(id);
                return Ok(StageOutcome::Cancelled);
            }
            self.poll_workers();
            if self.asr_task.is_some() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.active = None;
        if let Some(fault) = self.asr_fault.take() {
            lease.cleanup()?;
            self.clear_notice(id);
            return Ok(match fault {
                AsrControl::CudaUnavailable => StageOutcome::CudaUnavailable,
                AsrControl::Timeout => StageOutcome::AsrTimeout,
                AsrControl::Crashed => StageOutcome::AsrCrashed,
                _ => StageOutcome::AsrFailed("warmup"),
            });
        }
        let deadline = Deadline(
            Instant::now()
                + self.asr_base
                + self
                    .asr_per_second
                    .mul_f64(lease.post_vad_duration().as_secs_f64()),
        );
        let stage = self
            .stage
            .as_mut()
            .ok_or_else(|| io::Error::other("ASR stage unavailable"))?;
        stage.progress = self.progress.take();
        let llama = &mut self.llama;
        let llama_task = &mut self.llama_task;
        let llama_recovery = &mut self.llama_recovery;
        let availability = || {
            if !self.llama_enabled && command.is_none() {
                return LlmAvailability::Disabled;
            }
            if let Some(receiver) = llama_task.as_ref() {
                match receiver.try_recv() {
                    Ok(value) => {
                        match value {
                            Ok(worker) => *llama = Some(worker),
                            Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {
                                llama_recovery.record_crash(Instant::now())
                            }
                            Err(_) => llama_recovery.defer(Instant::now()),
                        }
                        *llama_task = None;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        *llama_task = None;
                        llama_recovery.record_crash(Instant::now());
                    }
                    Err(mpsc::TryRecvError::Empty) => (),
                }
            }
            if llama.as_mut().is_some_and(|worker| {
                worker.healthy(Deadline(Instant::now() + Duration::from_millis(250)))
            }) {
                LlmAvailability::Ready
            } else {
                LlmAvailability::Unavailable
            }
        };
        let result = match command {
            Some(source) => stage.command_with(lease, source, deadline, cancel, availability),
            None => stage.dictate_with(lease, deadline, cancel, availability),
        };
        if matches!(
            result,
            Ok(StageOutcome::AsrTimeout | StageOutcome::AsrCrashed)
        ) {
            self.crash();
        } else if matches!(result, Ok(StageOutcome::CudaUnavailable)) {
            self.retry_cuda();
        }
        self.poll_workers();
        self.clear_notice(id);
        result
    }
    /// Run periodic lifecycle work with the daemon's monotonic clock.
    pub fn tick(&mut self, now: Instant, deadline: Deadline) -> io::Result<()> {
        self.poll_workers();
        self.settle_warmup_fault()?;
        if self.stage.is_none() && self.asr_task.is_none() && self.live_partial_task.is_none() {
            return Err(io::Error::other("ASR warmup owner lost"));
        }
        self.schedule_llama(deadline);
        if self.asr_retry.is_some_and(|retry| now >= retry) && !self.asr_breaker.is_open() {
            self.schedule_asr(0, deadline)?;
        }
        if self.active.is_none()
            && self.asr_task.is_none()
            && self.live_partial_task.is_none()
            && (self.asr_warm || self.llama.is_some())
            && self
                .idle_unload
                .is_some_and(|timeout| now.saturating_duration_since(self.last_activity) >= timeout)
        {
            self.idle_unload(deadline)?;
            self.last_activity = now;
        }
        Ok(())
    }
    pub fn reset_asr_breaker(&mut self) {
        self.asr_breaker.reset();
        self.asr_failures = 0;
        if !self.asr_warm {
            self.asr_retry = Some(Instant::now());
        }
    }
    pub fn set_context(&mut self, profile: Profile, entries: Vec<Entry>) {
        if let Some(stage) = self.stage.as_mut() {
            stage.set_context(profile, entries);
        } else {
            // The warm-up thread temporarily owns the stage. Install this
            // recording's context as soon as it returns, before cleanup.
            self.pending_context = Some((profile, entries));
        }
    }
    pub fn idle_unload(&mut self, deadline: Deadline) -> io::Result<()> {
        if self.active.is_some() {
            return Err(io::Error::other("capture active"));
        }
        self.llama_desired = false;
        if self.asr_warm {
            match self
                .stage
                .as_mut()
                .ok_or_else(|| io::Error::other("ASR stage unavailable"))?
                .unload(deadline)?
            {
                AsrControl::Ready => self.asr_warm = false,
                _ => self.crash(),
            }
        }
        if let Some(llama) = self.llama.as_mut() {
            llama.terminate()?;
            self.llama = None;
        }
        Ok(())
    }
    pub fn shutdown(&mut self) -> io::Result<()> {
        if let Some(id) = self.active.take() {
            let _ = self.capture.as_mut().expect("capture owner").cancel(id);
            self.clear_notice(id);
        }
        self.asr_cancel.store(true, Ordering::Release);
        self.llama_cancel.store(true, Ordering::Release);
        self.reclaim_live_partial_blocking();
        if let Some(receiver) = self.asr_task.take() {
            let (stage, _, _) = receiver
                .recv()
                .map_err(|_| io::Error::other("ASR warmup lost"))?;
            self.stage = Some(stage);
        }
        if let Some(stage) = self.stage.as_mut() {
            stage.terminate()?;
        }
        // Retain runtime authority until the launcher has returned and any
        // child it created has been reaped.
        if let Some(receiver) = self.llama_task.take() {
            if let Ok(Ok(worker)) = receiver.recv() {
                self.llama = Some(worker);
            }
        }
        if let Some(llama) = self.llama.as_mut() {
            llama.terminate()?;
            self.llama = None;
        }
        Ok(())
    }
}

// Background launchers own children. Join their results before fields (in
// particular the capture controller's exclusive runtime lock) are dropped.
impl<S, V> Drop for DaemonPipeline<S, V> {
    fn drop(&mut self) {
        self.asr_cancel.store(true, Ordering::Release);
        self.llama_cancel.store(true, Ordering::Release);
        // Inline reclaim (bounded impl methods are unavailable in Drop):
        // cancel the segment, then take the stage back if it returns.
        self.live_partial_cancel.store(true, Ordering::Release);
        self.live_queue.invalidate(None);
        if let Some(receiver) = self.live_partial_task.take() {
            loop {
                match receiver.try_recv() {
                    Ok((stage, _, _, _)) => {
                        self.stage = Some(stage);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            }
        }
        if let Some(receiver) = self.asr_task.take() {
            if let Ok((stage, _, _)) = receiver.recv() {
                self.stage = Some(stage);
            }
        }
        if let Some(receiver) = self.llama_task.take() {
            if let Ok(Ok(worker)) = receiver.recv() {
                self.llama = Some(worker);
            }
        }
        let asr_reaped = self
            .stage
            .as_mut()
            .is_none_or(|stage| stage.terminate().is_ok());
        let llama_reaped = self
            .llama
            .as_mut()
            .is_none_or(|worker| worker.terminate().is_ok());
        if !asr_reaped || !llama_reaped {
            // An uncertain child must never outlive the exclusive runtime lock.
            if let Some(capture) = self.capture.take() {
                std::mem::forget(capture);
            }
            if let Some(stage) = self.stage.take() {
                std::mem::forget(stage);
            }
            if let Some(worker) = self.llama.take() {
                std::mem::forget(worker);
            }
        }
    }
}

#[cfg(feature = "native-capture")]
impl<S: CaptureSource> DaemonPipeline<S, crate::capture::silero::SileroVad> {
    /// Use the pinned production VAD with a real or public fixture capture source.
    #[allow(clippy::too_many_arguments)]
    pub fn open_reference(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        source: S,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
    ) -> io::Result<Self> {
        Self::open_reference_inner(
            home,
            runtime,
            asr_executable,
            source,
            profile,
            entries,
            deadline,
            None,
            None,
            None,
        )
    }
    fn open_reference_inner(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        source: S,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
        cancel: Option<&AtomicBool>,
        authority: Option<&AtomicBool>,
        registry: Option<&ChildRegistry>,
    ) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        if !home.is_absolute() || !runtime.is_absolute() || !asr_executable.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pipeline path",
            ));
        }
        // Lock and sweep before loading native code or starting either child.
        let store = PcmStore::open(runtime)?;
        store.sweep()?;
        let generation = crate::models::ModelStore::production(home)
            .and_then(|store| store.verified_vad())
            .map_err(|_| io::Error::other("model verification failed"))?;
        let core = generation
            .artifact_fd(std::ffi::OsStr::new("libonnxruntime.so.1.22.0"))
            .ok_or_else(|| io::Error::other("VAD runtime unavailable"))?;
        let model = generation
            .artifact_fd(std::ffi::OsStr::new("silero_vad-v5.1.2.onnx"))
            .ok_or_else(|| io::Error::other("VAD model unavailable"))?;
        let core = format!("/proc/self/fd/{}", core.as_raw_fd());
        let model = format!("/proc/self/fd/{}", model.as_raw_fd());
        let vad = crate::capture::silero::SileroVad::open(&core, &model)
            .map_err(|_| io::Error::other("VAD initialization failed"))?;
        // T4 tap VAD: a second instance so incremental probabilities
        // never disturb the final batch `speech_samples` state (which
        // resets first anyway). Display-only; failure degrades to no
        // live transcript, never to a failed final path.
        let live_segmenter = crate::capture::silero::SileroVad::open(&core, &model)
            .ok()
            .map(|tap_vad| {
                crate::capture::segmenter::Segmenter::new(
                    tap_vad,
                    crate::capture::segmenter::SegmenterConfig {
                        threshold: 0.5,
                        silence_hangover_ms: 350,
                        min_segment_ms: 300,
                        max_segment_sec: 5,
                    },
                )
            });
        let mut daemon = Self::open_with_store(
            home,
            runtime,
            asr_executable,
            source,
            vad,
            profile,
            entries,
            deadline,
            store,
            cancel,
            authority,
            registry,
        )?;
        daemon.live_segmenter = live_segmenter;
        daemon._vad_generation = Some(generation);
        Ok(daemon)
    }
}

#[cfg(feature = "native-capture")]
impl
    DaemonPipeline<
        crate::capture::pipewire_input::PipeWireSource,
        crate::capture::silero::SileroVad,
    >
{
    pub fn open_native(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        capture_helper: &Path,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
    ) -> io::Result<Self> {
        Self::open_native_inner(
            home,
            runtime,
            asr_executable,
            capture_helper,
            profile,
            entries,
            deadline,
            None,
            None,
            None,
        )
    }
    pub fn open_native_cancellable(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        capture_helper: &Path,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        Self::open_native_inner(
            home,
            runtime,
            asr_executable,
            capture_helper,
            profile,
            entries,
            deadline,
            Some(cancel),
            None,
            None,
        )
    }
    pub fn open_native_guarded(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        capture_helper: &Path,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
        cancel: &AtomicBool,
        authority: &AtomicBool,
        registry: &ChildRegistry,
    ) -> io::Result<Self> {
        Self::open_native_inner(
            home,
            runtime,
            asr_executable,
            capture_helper,
            profile,
            entries,
            deadline,
            Some(cancel),
            Some(authority),
            Some(registry),
        )
    }
    fn open_native_inner(
        home: &Path,
        runtime: &Path,
        asr_executable: &Path,
        capture_helper: &Path,
        profile: Profile,
        entries: Vec<Entry>,
        deadline: Deadline,
        cancel: Option<&AtomicBool>,
        authority: Option<&AtomicBool>,
        registry: Option<&ChildRegistry>,
    ) -> io::Result<Self> {
        if !capture_helper.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid capture helper",
            ));
        }
        let source =
            crate::capture::pipewire_input::PipeWireSource::with_helper(120, capture_helper);
        Self::open_reference_inner(
            home,
            runtime,
            asr_executable,
            source,
            profile,
            entries,
            deadline,
            cancel,
            authority,
            registry,
        )
    }
    /// T4/T5 production wiring: install live-transcript config on the
    /// tap segmenter and enable the segment queue pump.
    pub fn with_live_transcript(
        mut self,
        live: &crate::config::LiveTranscriptConfig,
        vad_threshold: f64,
        max_utterance_sec: u64,
    ) -> Self {
        self.live_enabled = live.enabled;
        if let Some(segmenter) = self.live_segmenter.as_mut() {
            segmenter.set_config(
                crate::capture::segmenter::SegmenterConfig::from_live_transcript(
                    live,
                    vad_threshold,
                    max_utterance_sec,
                ),
            );
        }
        self
    }
    /// T4 tap poll: copy newly captured frames, feed the segmenter,
    /// and return every segment closed since the last poll with its
    /// PCM slice (a copy; the tap window is scrubbed as it drains).
    pub fn poll_closed_live_segments(
        &mut self,
    ) -> Vec<(crate::capture::segmenter::Segment, Vec<i16>)> {
        if !self.live_enabled {
            return Vec::new();
        }
        let Some(segmenter) = self.live_segmenter.as_mut() else {
            return Vec::new();
        };
        let mut fresh: Vec<i16> = Vec::new();
        if let Some(capture) = self.capture.as_mut() {
            capture.poll_frames(&mut fresh);
        }
        if !fresh.is_empty() {
            let _ = segmenter.push_samples(&fresh);
            self.live_tap.extend_from_slice(&fresh);
            fresh.fill(0);
        }
        let mut closed = Vec::new();
        while let Some(segment) = segmenter.poll_closed_segment() {
            let start = segment.start_sample.saturating_sub(self.live_tap_start) as usize;
            let end = segment.end_sample.saturating_sub(self.live_tap_start) as usize;
            if start <= end && end <= self.live_tap.len() {
                closed.push((segment, self.live_tap[start..end].to_vec()));
            }
        }
        if let Some((last, _)) = closed.last() {
            let drain = (last.end_sample.saturating_sub(self.live_tap_start)) as usize;
            let drain = drain.min(self.live_tap.len());
            for sample in &mut self.live_tap[..drain] {
                *sample = 0;
            }
            self.live_tap.drain(..drain);
            self.live_tap_start = last.end_sample;
        }
        closed
    }
}

#[cfg(test)]
mod recovery_snapshot_tests {
    use super::*;

    #[test]
    fn cancelled_retry_wait_returns_without_starting_worker() {
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&cancel);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            signal.store(true, Ordering::Release);
        });
        let now = Instant::now();
        assert!(!wait_for_retry(
            now + Duration::from_millis(300),
            now + Duration::from_secs(1),
            &cancel
        ));
        assert!(now.elapsed() < Duration::from_millis(200));
        thread.join().unwrap();
    }

    #[test]
    fn lost_workers_preserve_backoff_and_breaker_until_reset() {
        let now = Instant::now();
        let mut snapshot = PipelineRecovery {
            asr_breaker: CrashWindow::default(),
            asr_failures: 0,
            asr_retry: None,
            llama_recovery: WorkerRecovery::default(),
        };
        for count in 1..=5 {
            snapshot.record_lost_worker(now);
            assert!(!snapshot.may_reconstruct(now), "failure {count}");
        }
        let copy = snapshot.clone();
        assert!(!copy.may_reconstruct(now + Duration::from_secs(31)));
        snapshot.reset();
        assert!(snapshot.may_reconstruct(now));
    }
    #[test]
    fn cleanup_exits_open_breaker_and_preserve_fallback_until_reset() {
        use crate::capture::{CaptureSource, SourceError, SpeechDetector};
        use std::os::unix::fs::PermissionsExt;
        struct Source;
        impl CaptureSource for Source {
            fn start(&mut self) -> Result<(), SourceError> {
                Ok(())
            }
            fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
                Ok(vec![1; 2400])
            }
            fn cancel(&mut self) -> Result<(), SourceError> {
                Ok(())
            }
        }
        struct Vad;
        impl SpeechDetector for Vad {
            fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
                Ok(samples.to_vec())
            }
        }
        let root =
            std::env::temp_dir().join(format!("vold-cleanup-recovery-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = root.join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("asr");
        std::fs::write(&script, r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
while True:
 line=f.readline()
 if not line: break
 q=json.loads(line)
 if q['op']=='warmup': f.write(b'{"op":"warmup","status":"ready"}\n')
 elif q['op']=='transcribe': f.write(json.dumps({'status':'ok','utterance_id':q['utterance_id'],'text':'hello','latency_ms':1}).encode()+b'\n')
 else: break
"##).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let deadline = || Deadline(Instant::now() + Duration::from_secs(3));
        let mut daemon = DaemonPipeline::open(
            &root,
            &runtime,
            &script,
            Source,
            Vad,
            Profile::Default,
            vec![],
            deadline(),
        )
        .unwrap();
        daemon.llama_test_launches = Some(0);
        daemon.llama_desired = true;
        for attempt in 1..=5 {
            let until = Instant::now() + Duration::from_secs(20);
            while daemon.llama_test_launches != Some(attempt) {
                daemon.tick(Instant::now(), deadline()).unwrap();
                assert!(Instant::now() < until, "launch {attempt} did not occur");
                std::thread::sleep(Duration::from_millis(10));
            }
            daemon.poll_workers();
            let id = attempt as u64;
            assert_eq!(
                daemon.start(id, deadline()).unwrap(),
                StartOutcome::Recording
            );
            let result = daemon
                .finish_dictation(id, &StageCancellation::default())
                .unwrap();
            assert!(matches!(
                result,
                StageOutcome::Delivered {
                    fallback_reason: Some(_),
                    ..
                }
            ));
            assert_eq!(daemon.take_completion(), Some((id, "hello ".into())));
            assert_eq!(daemon.take_completion(), None);
            let command_id = id + 100;
            assert_eq!(
                daemon.start(command_id, deadline()).unwrap(),
                StartOutcome::Recording
            );
            assert!(matches!(
                daemon
                    .finish_command(command_id, None, &StageCancellation::default())
                    .unwrap(),
                StageOutcome::CommandFailed(crate::cleanup::CommandFailure::Unavailable)
            ));
            assert_eq!(daemon.take_completion(), None);
            assert!(daemon.take_terminal().is_none());
        }
        assert!(daemon.llama_recovery.is_open());
        daemon.tick(Instant::now(), deadline()).unwrap();
        assert_eq!(daemon.llama_test_launches, Some(5));
        daemon.reset_llama_breaker();
        daemon.tick(Instant::now(), deadline()).unwrap();
        assert_eq!(daemon.llama_test_launches, Some(6));
        daemon.poll_workers();
        assert_eq!(
            daemon.start(200, deadline()).unwrap(),
            StartOutcome::Recording
        );
        assert!(matches!(
            daemon
                .finish_dictation(200, &StageCancellation::default())
                .unwrap(),
            StageOutcome::Delivered {
                fallback_reason: Some(_),
                ..
            }
        ));
        assert_eq!(daemon.take_completion(), Some((200, "hello ".into())));
        assert_eq!(daemon.take_completion(), None);
        daemon.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// T5 pump: a closed segment is transcribed on the serial worker
    /// during recording, cold submits are skipped, and the final
    /// request preempts any partial without losing delivery.
    #[test]
    fn live_segment_pump_transcribes_during_recording_and_final_preempts() {
        use super::super::partial_queue::EnqueueOutcome;
        use crate::capture::{CaptureSource, SourceError, SpeechDetector};
        use std::os::unix::fs::PermissionsExt;
        struct Source;
        impl CaptureSource for Source {
            fn start(&mut self) -> Result<(), SourceError> {
                Ok(())
            }
            fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
                Ok(vec![1; 2400])
            }
            fn cancel(&mut self) -> Result<(), SourceError> {
                Ok(())
            }
        }
        struct Vad;
        impl SpeechDetector for Vad {
            fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
                Ok(samples.to_vec())
            }
        }
        let root = std::env::temp_dir().join(format!("vold-live-pump-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = root.join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("asr");
        std::fs::write(
            &script,
            r##"#!/usr/sbin/python3
import json,os,socket
p=os.environ['XDG_RUNTIME_DIR']+'/vold/asr.sock'
s=socket.socket(socket.AF_UNIX);s.bind(p);os.chmod(p,0o600);s.listen(1)
c,_=s.accept();f=c.makefile('rwb',buffering=0)
while True:
 line=f.readline()
 if not line: break
 q=json.loads(line)
 if q['op']=='warmup': f.write(b'{"op":"warmup","status":"ready"}\n')
 elif q['op']=='transcribe': f.write(json.dumps({'status':'ok','utterance_id':q['utterance_id'],'text':'hello','latency_ms':1}).encode()+b'\n')
 elif q['op']=='cancel': f.write(json.dumps({'status':'cancelled','utterance_id':q['utterance_id']}).encode()+b'\n')
 else: break
"##,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let deadline = || Deadline(Instant::now() + Duration::from_secs(3));
        let mut daemon = DaemonPipeline::open(
            &root,
            &runtime,
            &script,
            Source,
            Vad,
            Profile::Default,
            vec![],
            deadline(),
        )
        .unwrap()
        .with_live_transcript_enabled(true);
        daemon.llama_test_launches = Some(0);
        assert_eq!(
            daemon.start(7, deadline()).unwrap(),
            StartOutcome::Recording
        );
        // Cold worker: display-only segments are skipped, never warmed.
        let pcm: Vec<u8> = vec![1i16; 1600]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        assert_eq!(
            daemon.submit_live_segment_pcm(7, 0, pcm.clone()),
            EnqueueOutcome::SkippedCold
        );
        // Wait for warmup to land.
        let until = Instant::now() + Duration::from_secs(10);
        while daemon.worker_health(Instant::now()).0 != "ready" {
            daemon.poll().unwrap();
            assert!(Instant::now() < until, "asr never became ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            daemon.submit_live_segment_pcm(7, 0, pcm),
            EnqueueOutcome::Queued
        );
        let mut got = None;
        let until = Instant::now() + Duration::from_secs(10);
        while got.is_none() {
            daemon.poll().unwrap();
            got = daemon.poll_live_partial();
            assert!(Instant::now() < until, "partial never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got, Some((7, 0, "hello".to_string())));
        // Final preempts a fresh partial; delivery still succeeds.
        let pcm: Vec<u8> = vec![1i16; 1600]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        daemon.submit_live_segment_pcm(7, 1, pcm);
        let result = daemon
            .finish_dictation(7, &StageCancellation::default())
            .unwrap();
        assert!(matches!(result, StageOutcome::Delivered { .. }));
        assert_eq!(daemon.take_completion(), Some((7, "hello ".into())));
        daemon.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
