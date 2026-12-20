//! Persistent in-process coordinator for capture, workers, and the stage seam.
use super::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline};
use crate::{
    capture::{Capture, CaptureController, CaptureSource, PcmStore, SpeechDetector},
    cleanup::{Entry, LlmAvailability, Profile},
    supervision::{
        transcription_timeout, AsrControl, CrashWindow, Deadline, ManagedAsr, ManagedLlama,
        WorkerRecovery,
    },
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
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

type AsrWarmupResult = (
    StagePipeline<MemoryDestination, ManagedAsr>,
    io::Result<AsrControl>,
);

/// One daemon owns the capture controller (and its PcmStore lock), worker
/// lifecycles, output and notice state for all utterances.
pub struct DaemonPipeline<S, V> {
    capture: Option<CaptureController<S, V>>,
    stage: Option<StagePipeline<MemoryDestination, ManagedAsr>>,
    asr_task: Option<mpsc::Receiver<AsrWarmupResult>>,
    llama_task: Option<mpsc::Receiver<io::Result<ManagedLlama>>>,
    asr_fault: Option<AsrControl>,
    terminal: Option<(u64, StageOutcome)>,
    home: PathBuf,
    runtime: PathBuf,
    asr_executable: PathBuf,
    llama: Option<ManagedLlama>,
    llama_recovery: WorkerRecovery,
    llama_desired: bool,
    asr_warm: bool,
    active: Option<u64>,
    cold_notice: Option<u64>,
    notices: Vec<PipelineNotice>,
    asr_breaker: CrashWindow,
    asr_failures: u32,
    asr_retry: Option<Instant>,
    last_activity: Instant,
    idle_unload: Option<Duration>,
    _vad_generation: Option<crate::models::VerifiedGeneration>,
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
    ) -> io::Result<Self> {
        let asr = ManagedAsr::spawn(home, runtime, asr_executable, deadline)?;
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
            llama_task: None,
            asr_fault: None,
            terminal: None,
            home: home.into(),
            runtime: runtime.into(),
            asr_executable: asr_executable.into(),
            llama: None,
            llama_recovery: WorkerRecovery::default(),
            llama_desired: false,
            asr_warm: false,
            active: None,
            cold_notice: None,
            notices: Vec::new(),
            asr_breaker: CrashWindow::default(),
            asr_failures: 0,
            asr_retry: None,
            last_activity: Instant::now(),
            idle_unload: Some(Duration::from_secs(600)),
            _vad_generation: None,
        })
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
                Ok((stage, result)) => {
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
                        if matches!(status, AsrControl::Timeout | AsrControl::Crashed) {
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
                    self.crash();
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
                Err(mpsc::TryRecvError::Disconnected) => self.llama_task = None,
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
        if self.asr_warm && self.llama.is_some() {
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
        let home = self.home.clone();
        let runtime = self.runtime.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.llama_task = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(ManagedLlama::spawn(&home, &runtime, deadline));
        });
    }
    fn schedule_asr(&mut self, id: u64, deadline: Deadline) -> io::Result<()> {
        if !self.asr_warm && self.asr_task.is_none() {
            let mut stage = self
                .stage
                .take()
                .ok_or_else(|| io::Error::other("ASR stage unavailable"))?;
            let retry = self.asr_retry;
            let home = self.home.clone();
            let runtime = self.runtime.clone();
            let executable = self.asr_executable.clone();
            let (tx, rx) = mpsc::sync_channel(1);
            self.asr_task = Some(rx);
            self.asr_fault = None;
            std::thread::spawn(move || {
                let result = (|| -> io::Result<AsrControl> {
                    if let Some(at) = retry {
                        let wait = at.saturating_duration_since(Instant::now());
                        if !wait.is_zero() {
                            if Instant::now() + wait >= deadline.0 {
                                return Ok(AsrControl::Timeout);
                            }
                            std::thread::sleep(wait);
                        }
                        stage.restart_asr(|| {
                            ManagedAsr::spawn(&home, &runtime, &executable, deadline)
                        })?;
                    }
                    stage.warmup(deadline, id)
                })();
                let _ = tx.send((stage, result));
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
        if let Some(stage) = self.stage.as_mut() {
            stage.reset_scorer();
        }
        if !self.asr_warm || self.llama.is_none() {
            self.cold_notice = Some(id);
            self.notices.push(PipelineNotice::ColdWarmup(id));
        }
        self.llama_desired = true;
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
            self.terminal = Some((
                id,
                match fault {
                    AsrControl::CudaUnavailable => StageOutcome::CudaUnavailable,
                    AsrControl::Timeout => StageOutcome::AsrTimeout,
                    AsrControl::Crashed => StageOutcome::AsrCrashed,
                    _ => StageOutcome::AsrFailed,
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
        if self.active == Some(id) {
            self.capture
                .as_mut()
                .expect("capture owner")
                .cancel(id)
                .map_err(|_| io::Error::other("capture cancel failed"))?;
            self.active = None;
            self.clear_notice(id);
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
        self.active = None;
        self.last_activity = Instant::now();
        let mut lease = match self.capture.as_mut().expect("capture owner").finish(id) {
            Ok(lease) => lease,
            Err(crate::capture::CaptureError::NoSpeech) => {
                self.clear_notice(id);
                return Ok(StageOutcome::NoSpeech);
            }
            Err(crate::capture::CaptureError::Source(
                crate::capture::SourceError::Disconnected,
            )) => {
                self.clear_notice(id);
                return Ok(StageOutcome::DeviceDisconnected);
            }
            Err(_) => {
                self.clear_notice(id);
                return Err(io::Error::other("capture failed"));
            }
        };
        while self.asr_task.is_some() {
            if cancel.is_cancelled() {
                lease.cleanup()?;
                self.clear_notice(id);
                return Ok(StageOutcome::Cancelled);
            }
            self.poll_workers();
            if self.asr_task.is_some() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if let Some(fault) = self.asr_fault.take() {
            lease.cleanup()?;
            self.clear_notice(id);
            return Ok(match fault {
                AsrControl::CudaUnavailable => StageOutcome::CudaUnavailable,
                AsrControl::Timeout => StageOutcome::AsrTimeout,
                AsrControl::Crashed => StageOutcome::AsrCrashed,
                _ => StageOutcome::AsrFailed,
            });
        }
        let deadline = Deadline(Instant::now() + transcription_timeout(lease.post_vad_duration()));
        let stage = self
            .stage
            .as_mut()
            .ok_or_else(|| io::Error::other("ASR stage unavailable"))?;
        let llama = &mut self.llama;
        let llama_task = &mut self.llama_task;
        let llama_recovery = &mut self.llama_recovery;
        let availability = || {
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
                    Err(mpsc::TryRecvError::Disconnected) => *llama_task = None,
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
        }
        self.poll_workers();
        self.clear_notice(id);
        result
    }
    /// Run periodic lifecycle work with the daemon's monotonic clock.
    pub fn tick(&mut self, now: Instant, deadline: Deadline) -> io::Result<()> {
        self.poll_workers();
        self.settle_warmup_fault()?;
        self.schedule_llama(deadline);
        if self.asr_retry.is_some_and(|retry| now >= retry) && !self.asr_breaker.is_open() {
            self.schedule_asr(0, deadline)?;
        }
        if self.active.is_none()
            && self.asr_task.is_none()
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
        if let Some(receiver) = self.asr_task.take() {
            let (stage, _) = receiver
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
        if let Some(receiver) = self.asr_task.take() {
            if let Ok((stage, _)) = receiver.recv() {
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
            .and_then(|store| store.verified_generation())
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
        )?;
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
        if !capture_helper.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid capture helper",
            ));
        }
        let source =
            crate::capture::pipewire_input::PipeWireSource::with_helper(120, capture_helper);
        Self::open_reference(
            home,
            runtime,
            asr_executable,
            source,
            profile,
            entries,
            deadline,
        )
    }
}
