//! Scorer boundary for the real coordinator and a public PCM capture source.
use super::{DaemonPipeline, FixtureCapture, StageCancellation, StageOutcome, StartOutcome};
use crate::{capture::SpeechDetector, supervision::Deadline};
use std::{io, time::Instant};
use vold_contract::FallbackReason;

#[derive(serde::Serialize)]
pub struct ReferenceResult {
    pub utterance_id: u64,
    pub status: &'static str,
    pub raw_asr: Option<String>,
    pub text: Option<String>,
    pub fallback_reason: Option<FallbackReason>,
    pub total_chunks: usize,
    pub fallback_chunks: usize,
    pub post_vad_ms: u128,
    pub asr_ms: u128,
    pub cleanup_ms: u128,
    pub stop_to_stage2_done_us: Option<u128>,
    pub chunk_durations_us: Option<Vec<u128>>,
    pub stop_to_terminal_ms: u128,
    pub trigger_to_terminal_ms: u128,
}
pub struct ReferenceRunner<V> {
    pipeline: DaemonPipeline<FixtureCapture, V>,
    last_id: Option<u64>,
}
impl<V: SpeechDetector> ReferenceRunner<V> {
    pub fn new(pipeline: DaemonPipeline<FixtureCapture, V>) -> Self {
        Self {
            pipeline,
            last_id: None,
        }
    }
    pub fn process(
        &mut self,
        id: u64,
        samples: Vec<i16>,
        deadline: Deadline,
    ) -> io::Result<ReferenceResult> {
        if self.last_id.is_some_and(|last| id <= last) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid request order",
            ));
        }
        self.last_id = Some(id);
        self.pipeline
            .source_mut()
            .set_samples(samples)
            .map_err(|_| io::Error::other("invalid fixture"))?;
        let trigger = Instant::now();
        if self.pipeline.start(id, deadline)? != StartOutcome::Recording {
            return Err(io::Error::other("pipeline unavailable"));
        }
        let stopped = Instant::now();
        let outcome = self
            .pipeline
            .finish_dictation(id, &StageCancellation::default())?;
        let terminal = Instant::now();
        let timing = self.pipeline.stage_timing().unwrap_or_default();
        let (status, fallback_reason, raw_asr, text) = match outcome {
            StageOutcome::Delivered {
                utterance_id,
                fallback_reason,
            } if utterance_id == id => {
                let (raw_id, raw) = self
                    .pipeline
                    .take_raw_asr()
                    .ok_or_else(|| io::Error::other("missing ASR result"))?;
                let (text_id, text) = self
                    .pipeline
                    .take_completion()
                    .ok_or_else(|| io::Error::other("missing result"))?;
                if raw_id != id || text_id != id {
                    return Err(io::Error::other("result mismatch"));
                }
                ("delivered", fallback_reason, Some(raw), Some(text))
            }
            StageOutcome::Cancelled => ("cancelled", None, None, None),
            StageOutcome::NoSpeech => ("no_speech", None, None, None),
            StageOutcome::DeviceDisconnected => ("device_disconnected", None, None, None),
            StageOutcome::AsrTimeout => ("asr_timeout", None, None, None),
            StageOutcome::CudaUnavailable => ("cuda_unavailable", None, None, None),
            StageOutcome::AsrCrashed => ("asr_crashed", None, None, None),
            _ => ("failed", None, None, None),
        };
        let stage2_done = timing
            .stage2_done
            .and_then(|end| end.checked_duration_since(stopped));
        let chunk_durations_us = self
            .pipeline
            .stage_chunk_durations()
            .map(|chunks| chunks.iter().map(|duration| duration.as_micros()).collect());
        Ok(ReferenceResult {
            utterance_id: id,
            status,
            raw_asr,
            text,
            fallback_reason,
            total_chunks: timing.total_chunks,
            fallback_chunks: timing.fallback_chunks,
            post_vad_ms: timing.post_vad.as_millis(),
            asr_ms: timing.asr.as_millis(),
            cleanup_ms: timing.cleanup.as_millis(),
            stop_to_stage2_done_us: stage2_done.map(|duration| duration.as_micros()),
            chunk_durations_us,
            stop_to_terminal_ms: terminal.duration_since(stopped).as_millis(),
            trigger_to_terminal_ms: terminal.duration_since(trigger).as_millis(),
        })
    }
    pub fn tick(&mut self, now: Instant, deadline: Deadline) -> io::Result<()> {
        self.pipeline.tick(now, deadline)
    }
    pub fn shutdown(&mut self) -> io::Result<()> {
        self.pipeline.shutdown()
    }
}
