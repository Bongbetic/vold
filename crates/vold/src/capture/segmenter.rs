//! Incremental speech segmentation for live transcript (T4, decision D1).
//!
//! Consumes per-frame Silero probabilities during capture and emits
//! segment-stable ranges (`Segment` sample offsets) when a segment closes
//! after a silence hangover, or is force-closed at `max_segment_sec`.
//! The tap works on a copy of frames; the final `CaptureSource::finish`
//! path is untouched, so with `live_transcript.enabled=false` the tap is
//! simply never installed and behavior is identical to v1.3.4 (D2).

use std::collections::VecDeque;

/// One closed speech segment, referenced by utterance sample offsets
/// (16 kHz mono). Audio itself stays in the existing PCM lease; segments
/// carry metadata only (T4 memory bound).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub id: u32,
    pub start_sample: u64,
    pub end_sample: u64,
}

/// Per-frame speech probability source (the existing `SileroVad` in prod).
pub trait VadProb {
    fn probability(&mut self, frame: &[f32; 512]) -> Result<f32, String>;
    fn reset(&mut self) {}
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmenterConfig {
    pub threshold: f32,
    pub silence_hangover_ms: u64,
    pub min_segment_ms: u64,
    pub max_segment_sec: u64,
}

impl SegmenterConfig {
    pub fn from_live_transcript(
        live: &crate::config::LiveTranscriptConfig,
        vad_threshold: f64,
        max_utterance_sec: u64,
    ) -> Self {
        Self {
            threshold: vad_threshold as f32,
            silence_hangover_ms: live.silence_hangover_ms,
            min_segment_ms: live.min_segment_ms,
            // Effective force-close never exceeds the utterance limit.
            max_segment_sec: live.max_segment_sec.min(max_utterance_sec.max(1)),
        }
    }
    fn hangover_samples(&self) -> u64 {
        self.silence_hangover_ms * 16
    }
    fn min_samples(&self) -> u64 {
        self.min_segment_ms * 16
    }
    fn max_samples(&self) -> u64 {
        self.max_segment_sec * 16000
    }
}

struct OpenSegment {
    start: u64,
    last_speech_end: u64,
}

pub struct Segmenter<V: VadProb> {
    vad: V,
    config: SegmenterConfig,
    next_id: u32,
    total_samples: u64,
    open: Option<OpenSegment>,
    closed: VecDeque<Segment>,
}

impl<V: VadProb> Segmenter<V> {
    pub fn new(vad: V, config: SegmenterConfig) -> Self {
        Self {
            vad,
            config,
            next_id: 0,
            total_samples: 0,
            open: None,
            closed: VecDeque::new(),
        }
    }

    pub fn set_config(&mut self, config: SegmenterConfig) {
        self.config = config;
    }

    pub fn reset(&mut self) {
        self.vad.reset();
        self.next_id = 0;
        self.total_samples = 0;
        self.open = None;
        self.closed.clear();
    }

    /// Drop any open/closed segment state (cancel mid-utterance).
    pub fn cancel(&mut self) {
        self.open = None;
        self.closed.clear();
    }

    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    fn close(&mut self, end: u64) {
        if let Some(open) = self.open.take() {
            if end.saturating_sub(open.start) >= self.config.min_samples() {
                let id = self.next_id;
                self.next_id = self.next_id.saturating_add(1);
                self.closed.push_back(Segment {
                    id,
                    start_sample: open.start,
                    end_sample: end,
                });
            }
        }
    }

    /// Feed newly captured samples (any length; framed at 512 internally,
    /// final partial frame zero-padded for the model only).
    pub fn push_samples(&mut self, samples: &[i16]) -> Result<(), String> {
        for chunk in samples.chunks(512) {
            let frame_start = self.total_samples;
            let frame_end = frame_start + chunk.len() as u64;
            let mut frame = [0.0f32; 512];
            for (out, input) in frame.iter_mut().zip(chunk.iter()) {
                *out = f32::from(*input) / 32768.0;
            }
            let prob = self.vad.probability(&frame)?;
            self.total_samples = frame_end;
            if prob >= self.config.threshold {
                match &mut self.open {
                    Some(open) => open.last_speech_end = frame_end,
                    None => {
                        self.open = Some(OpenSegment {
                            start: frame_start,
                            last_speech_end: frame_end,
                        });
                    }
                }
                if let Some(open) = &self.open {
                    if frame_end.saturating_sub(open.start) >= self.config.max_samples() {
                        let end = frame_end;
                        self.close(end);
                    }
                }
            } else if let Some(open) = &self.open {
                let silence = frame_end.saturating_sub(open.last_speech_end);
                if silence >= self.config.hangover_samples() {
                    let end = open.last_speech_end;
                    self.close(end);
                }
            }
        }
        Ok(())
    }

    pub fn poll_closed_segment(&mut self) -> Option<Segment> {
        self.closed.pop_front()
    }

    /// End of utterance: close any open segment at its last speech sample.
    pub fn finish(&mut self) {
        if let Some(open) = &self.open {
            let end = open.last_speech_end;
            self.close(end);
        }
    }
}

#[cfg(feature = "native-capture")]
impl VadProb for super::silero::SileroVad {
    fn probability(&mut self, frame: &[f32; 512]) -> Result<f32, String> {
        // Same per-frame call (and state handling) as the batch
        // `speech_samples` path, which stays untouched for final filtering.
        self.probability(frame).map_err(|e| e.to_string())
    }
    fn reset(&mut self) {
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeVad {
        probs: Vec<f32>,
        index: usize,
    }
    impl FakeVad {
        fn new(probs: Vec<f32>) -> Self {
            Self { probs, index: 0 }
        }
    }
    impl VadProb for FakeVad {
        fn probability(&mut self, _frame: &[f32; 512]) -> Result<f32, String> {
            let p = self.probs.get(self.index).copied().unwrap_or(0.0);
            self.index += 1;
            Ok(p)
        }
        fn reset(&mut self) {
            self.index = 0;
        }
    }

    fn config() -> SegmenterConfig {
        SegmenterConfig {
            threshold: 0.5,
            silence_hangover_ms: 32, // 2 frames of 512 @16k = 32ms each frame
            min_segment_ms: 31,
            max_segment_sec: 1,
        }
    }

    fn frames(n: usize) -> Vec<i16> {
        vec![100i16; n * 512]
    }

    #[test]
    fn segmenter_closes_on_hangover_and_force_closes_long_speech() {
        // speech, speech, silence x2 (hangover=1024 samples) -> close [0,1024)
        let mut seg = Segmenter::new(FakeVad::new(vec![0.9, 0.9, 0.1, 0.1]), config());
        seg.push_samples(&frames(4)).unwrap();
        assert_eq!(
            seg.poll_closed_segment(),
            Some(Segment {
                id: 0,
                start_sample: 0,
                end_sample: 1024
            })
        );
        assert_eq!(seg.poll_closed_segment(), None);

        // Force-close at max_segment_sec=1s = 16000 samples (31.25 frames):
        // 40 speech frames close at >=16000, remainder closes on finish().
        let mut seg = Segmenter::new(FakeVad::new(vec![0.9; 40]), config());
        seg.push_samples(&frames(40)).unwrap();
        seg.finish();
        let first = seg.poll_closed_segment().expect("force-closed segment");
        assert!(first.end_sample >= 16000, "{first:?}");
        assert_eq!(first.start_sample, 0);
        if let Some(second) = seg.poll_closed_segment() {
            assert_eq!(second.id, 1);
            assert_eq!(second.start_sample, first.end_sample);
            assert!(second.end_sample <= seg.total_samples());
        }
    }

    #[test]
    fn segmenter_with_default_live_config_closes_at_phrase_pause_and_force_close() {
        // Production defaults (350ms hangover, 5s force-close) must close a
        // segment during ordinary dictation: a ~400ms phrase pause suffices,
        // and continuous speech force-closes at 5s instead of running to
        // key-release (the old 700ms/15s defaults made live text invisible).
        let live = crate::config::LiveTranscriptConfig::default();
        let cfg = SegmenterConfig::from_live_transcript(&live, 0.5, 120);

        // 10 speech frames, then silence: hangover is 5600 samples, so the
        // 11th silent frame (5632 samples of silence) closes [0, 5120).
        let mut probs = vec![0.9; 10];
        probs.extend(vec![0.1; 11]);
        let mut seg = Segmenter::new(FakeVad::new(probs), cfg);
        seg.push_samples(&frames(20)).unwrap();
        assert_eq!(seg.poll_closed_segment(), None);
        seg.push_samples(&frames(1)).unwrap();
        assert_eq!(
            seg.poll_closed_segment(),
            Some(Segment {
                id: 0,
                start_sample: 0,
                end_sample: 5120
            })
        );

        // Continuous speech force-closes at max_segment_sec=5s (80000 samples).
        let mut seg = Segmenter::new(FakeVad::new(vec![0.9; 200]), cfg);
        seg.push_samples(&frames(200)).unwrap();
        let first = seg.poll_closed_segment().expect("force-closed segment");
        assert_eq!(first.start_sample, 0);
        assert!(first.end_sample >= 80000, "{first:?}");
    }

    #[test]
    fn segmenter_offsets_are_monotonic_and_within_utterance_incl_cancel() {
        let mut seg = Segmenter::new(
            FakeVad::new(vec![0.9, 0.1, 0.1, 0.9, 0.9, 0.1, 0.1]),
            config(),
        );
        seg.push_samples(&frames(3)).unwrap(); // 1 speech frame = 512 < min? min=496 -> kept
        seg.push_samples(&frames(4)).unwrap();
        seg.finish();
        let a = seg.poll_closed_segment().expect("first");
        let b = seg.poll_closed_segment().expect("second");
        assert!(a.start_sample < a.end_sample && a.end_sample <= b.start_sample);
        assert!(b.end_sample <= seg.total_samples());
        assert_eq!((a.id, b.id), (0, 1));

        // Cancel mid-segment drops everything pending.
        let mut seg = Segmenter::new(FakeVad::new(vec![0.9, 0.9]), config());
        seg.push_samples(&frames(2)).unwrap();
        seg.cancel();
        seg.finish();
        assert_eq!(seg.poll_closed_segment(), None);
    }

    #[test]
    fn segmenter_discards_sub_minimum_segments() {
        let mut cfg = config();
        cfg.min_segment_ms = 100; // 1600 samples; one speech frame is too short
        let mut seg = Segmenter::new(FakeVad::new(vec![0.9, 0.1, 0.1]), cfg);
        seg.push_samples(&frames(3)).unwrap();
        seg.finish();
        assert_eq!(seg.poll_closed_segment(), None);
    }
}
