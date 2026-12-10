use crate::{
    capture::PcmLease,
    cleanup::{
        Cleanup, CleanupPipeline, CommandFailure, CommandRequest, Entry, LlmAvailability, Profile,
    },
    pipeline::FinalDestination,
    supervision::{AsrOutcome, AsrSession, Deadline},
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

/// Per-utterance cancellation and delivery gate. Once cancel returns, no
/// destination call for this utterance can begin.
#[derive(Default)]
pub struct StageCancellation {
    cancelled: AtomicBool,
    gate: Mutex<()>,
}
impl StageCancellation {
    pub fn cancel(&self) -> io::Result<()> {
        let _guard = self
            .gate
            .lock()
            .map_err(|_| io::Error::other("cancellation gate poisoned"))?;
        self.cancelled.store(true, Ordering::Release);
        Ok(())
    }
}

pub enum StageOutcome {
    Delivered {
        utterance_id: u64,
        fallback_reason: Option<FallbackReason>,
    },
    Cancelled,
    AsrTimeout,
    CudaUnavailable,
    AsrCrashed,
    AsrFailed,
    CleanupFailed,
    CommandFailed(CommandFailure),
}
/// A persistent stage owner; the caller supplies the already authenticated ASR
/// child and the current supervisor's LLM availability for each utterance.
pub struct StagePipeline<D> {
    asr: AsrSession,
    destination: D,
    profile: Profile,
    entries: Vec<Entry>,
    llm_socket: PathBuf,
}
impl<D: FinalDestination> StagePipeline<D> {
    pub fn new(
        asr: AsrSession,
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
        }
    }
    pub fn destination(&self) -> &D {
        &self.destination
    }
    pub fn terminate(&mut self) -> io::Result<()> {
        self.asr.terminate()
    }
    pub fn dictate(
        &mut self,
        lease: PcmLease,
        availability: LlmAvailability,
        deadline: Deadline,
        cancel: &StageCancellation,
    ) -> io::Result<StageOutcome> {
        let duration = lease.post_vad_duration();
        let result = self.asr.transcribe(lease, deadline, &cancel.cancelled)?;
        let (id, text) = match result {
            AsrOutcome::Text { utterance_id, text } => (utterance_id, text),
            AsrOutcome::Cancelled => return Ok(StageOutcome::Cancelled),
            AsrOutcome::Timeout => return Ok(StageOutcome::AsrTimeout),
            AsrOutcome::CudaUnavailable => return Ok(StageOutcome::CudaUnavailable),
            AsrOutcome::Crashed => return Ok(StageOutcome::AsrCrashed),
            AsrOutcome::Failed => return Ok(StageOutcome::AsrFailed),
        };
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        let mut cleanup = CleanupPipeline::new(
            self.profile,
            self.entries.clone(),
            &self.llm_socket,
            availability,
            duration,
        );
        let handle = cleanup.cancellation_handle();
        let done = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if cancel.cancelled.load(Ordering::Acquire) {
                        handle.cancel();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            let result = cleanup.clean_dictation(
                id,
                &text,
                Deadline(Instant::now() + Duration::from_secs(6)),
            );
            done.store(true, Ordering::Release);
            result
        });
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        let result = match result {
            Ok(value) => value,
            Err(_) => return Ok(StageOutcome::CleanupFailed),
        };
        let fallback_reason = result.first_fallback_reason();
        let _gate = cancel
            .gate
            .lock()
            .map_err(|_| io::Error::other("cancellation gate poisoned"))?;
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        self.destination
            .deliver(id, result.text())
            .map_err(|_| io::Error::other("destination failed"))?;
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
        let duration = lease.post_vad_duration();
        let result = self.asr.transcribe(lease, deadline, &cancel.cancelled)?;
        let (id, instruction) = match result {
            AsrOutcome::Text { utterance_id, text } => (utterance_id, text),
            AsrOutcome::Cancelled => return Ok(StageOutcome::Cancelled),
            AsrOutcome::Timeout => return Ok(StageOutcome::AsrTimeout),
            AsrOutcome::CudaUnavailable => return Ok(StageOutcome::CudaUnavailable),
            AsrOutcome::Crashed => return Ok(StageOutcome::AsrCrashed),
            AsrOutcome::Failed => return Ok(StageOutcome::AsrFailed),
        };
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        let mut cleanup = CleanupPipeline::new(
            self.profile,
            self.entries.clone(),
            &self.llm_socket,
            availability,
            duration,
        );
        let handle = cleanup.cancellation_handle();
        let done = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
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
            let result =
                cleanup.run_command(request, Deadline(Instant::now() + Duration::from_secs(6)));
            done.store(true, Ordering::Release);
            result
        });
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        let text = match result {
            Ok(Ok(text)) => text,
            Ok(Err(error)) => return Ok(StageOutcome::CommandFailed(error)),
            Err(_) => return Ok(StageOutcome::CleanupFailed),
        };
        let _gate = cancel
            .gate
            .lock()
            .map_err(|_| io::Error::other("cancellation gate poisoned"))?;
        if cancel.cancelled.load(Ordering::Acquire) {
            return Ok(StageOutcome::Cancelled);
        }
        self.destination
            .deliver(id, text)
            .map_err(|_| io::Error::other("destination failed"))?;
        Ok(StageOutcome::Delivered {
            utterance_id: id,
            fallback_reason: None,
        })
    }
}
