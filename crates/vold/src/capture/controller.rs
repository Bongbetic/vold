use super::{Capture, PcmLease, PcmStore};
use std::{io, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceError {
    Unavailable,
    Disconnected,
    Cancelled,
    InvalidBuffer,
}
pub trait CaptureSource {
    fn start(&mut self) -> Result<(), SourceError>;
    fn finish(&mut self) -> Result<Vec<i16>, SourceError>;
    fn cancel(&mut self) -> Result<(), SourceError>;
    fn is_finished(&mut self) -> bool {
        false
    }
    fn poll_level(&mut self) -> Option<f64> {
        None
    }
    /// T4 additive tap: newly captured samples since last poll. Default
    /// no-op so existing sources compile unchanged; the tap is a copy and
    /// never affects `finish()`.
    fn poll_frames(&mut self, _out: &mut Vec<i16>) -> usize {
        0
    }
}
pub trait SpeechDetector {
    fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String>;
}
#[derive(Debug)]
pub enum CaptureError {
    Source(SourceError),
    NoSpeech,
    InvalidState,
    Vad(String),
    Storage(io::Error),
}
pub struct CaptureController<S, V> {
    source: S,
    vad: V,
    store: PcmStore,
    active: Option<u64>,
}
impl<S: CaptureSource, V: SpeechDetector> CaptureController<S, V> {
    pub fn new(source: S, vad: V, store: PcmStore) -> Self {
        Self {
            source,
            vad,
            store,
            active: None,
        }
    }
    pub fn start(&mut self, id: u64) -> Result<(), CaptureError> {
        if self.active.is_some() {
            return Err(CaptureError::InvalidState);
        }
        self.store
            .retry_pending_cleanup()
            .map_err(CaptureError::Storage)?;
        self.source.start().map_err(CaptureError::Source)?;
        self.active = Some(id);
        Ok(())
    }
    /// Poll after the source reaches its limit or terminates unexpectedly.
    pub fn poll(&mut self) -> Option<Result<PcmLease, CaptureError>> {
        let id = self.active?;
        if self.source.is_finished() {
            Some(self.finish(id))
        } else {
            None
        }
    }
    pub fn has_pending_cleanup(&self) -> bool {
        self.store.has_pending_cleanup()
    }
    pub fn retry_pending_cleanup(&self) -> Result<(), CaptureError> {
        self.store
            .retry_pending_cleanup()
            .map_err(CaptureError::Storage)
    }
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }
    pub fn poll_level(&mut self) -> Option<f64> {
        if self.active.is_some() {
            self.source.poll_level()
        } else {
            None
        }
    }
    /// T4: copy newly captured frames into `out` (tap copy; `finish()`
    /// still returns the full utterance). Returns samples copied.
    pub fn poll_frames(&mut self, out: &mut Vec<i16>) -> usize {
        if self.active.is_some() {
            self.source.poll_frames(out)
        } else {
            0
        }
    }
    /// T4: feed tapped frames through `segmenter` and pop one closed
    /// segment, if any. Callers gate this on `live_transcript.enabled`;
    /// when disabled the tap is never polled.
    pub fn poll_closed_segment<P: super::segmenter::VadProb>(
        &mut self,
        segmenter: &mut super::segmenter::Segmenter<P>,
    ) -> Option<super::segmenter::Segment> {
        let mut frames = Vec::new();
        self.poll_frames(&mut frames);
        if !frames.is_empty() {
            let _ = segmenter.push_samples(&frames);
            frames.fill(0);
        }
        segmenter.poll_closed_segment()
    }
    /// T5: create a scrub-on-completion lease for a display-only
    /// segment copy. The final utterance lease is a separate store
    /// entry; `AsrSession::transcribe` scrubs this one on every outcome.
    pub fn lease_for_samples(&self, id: u64, samples: &[i16]) -> Result<PcmLease, CaptureError> {
        let duration =
            Duration::from_nanos((samples.len() as u64).saturating_mul(1_000_000_000) / 16000);
        self.store
            .create(id, samples, duration)
            .map_err(CaptureError::Storage)
    }
    pub fn cancel(&mut self, id: u64) -> Result<(), CaptureError> {
        if self.active != Some(id) {
            return Err(CaptureError::InvalidState);
        }
        self.active = None;
        self.source.cancel().map_err(CaptureError::Source)
    }
}
impl<S: CaptureSource, V: SpeechDetector> Capture for CaptureController<S, V> {
    type Error = CaptureError;
    fn finish(&mut self, id: u64) -> Result<PcmLease, Self::Error> {
        if self.active != Some(id) {
            return Err(CaptureError::InvalidState);
        }
        self.active = None;
        let mut samples = self.source.finish().map_err(CaptureError::Source)?;
        let result = self.vad.speech(&samples);
        samples.fill(0);
        let mut speech = result.map_err(CaptureError::Vad)?;
        if speech.len() < 2400 {
            speech.fill(0);
            return Err(CaptureError::NoSpeech);
        }
        let duration =
            Duration::from_nanos((speech.len() as u64).saturating_mul(1_000_000_000) / 16000);
        let result = self
            .store
            .create(id, &speech, duration)
            .map_err(CaptureError::Storage);
        speech.fill(0);
        result
    }
}
#[cfg(feature = "native-capture")]
impl SpeechDetector for super::silero::SileroVad {
    fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
        self.speech_samples(samples).map_err(|e| e.to_string())
    }
}
