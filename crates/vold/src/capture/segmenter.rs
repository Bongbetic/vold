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

/// Samples per VAD frame (Silero v5 at 16 kHz).
const FRAME: usize = 512;

pub struct Segmenter<V: VadProb> {
    vad: V,
    config: SegmenterConfig,
    next_id: u32,
    /// Samples pushed since `reset()`, including the unframed `pending` tail.
    /// Frame positions are `total_samples - pending.len()`, so offsets stay
    /// absolute even after `cancel()` drops pending samples.
    total_samples: u64,
    /// Unframed tail (< FRAME samples), kept until a full frame or `finish()`.
    pending: Vec<i16>,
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
            pending: Vec::with_capacity(FRAME),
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
        self.clear_pending();
        self.open = None;
        self.closed.clear();
    }

    /// Drop the unframed tail and any open/closed segment state (cancel
    /// mid-utterance). Offsets keep counting the dropped samples.
    pub fn cancel(&mut self) {
        self.clear_pending();
        self.open = None;
        self.closed.clear();
    }

    fn clear_pending(&mut self) {
        self.pending.fill(0);
        self.pending.clear();
    }

    /// Samples pushed since `reset()`, including any unframed tail.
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

    /// Feed newly captured samples (any length). The VAD only ever sees full
    /// 512-sample frames: a short tail waits in `pending` for the next push,
    /// so poll sizes do not change framing. A VAD error skips that frame but
    /// input keeps being consumed, so offsets stay aligned with the caller's
    /// stream; the first error is returned after the whole input is consumed.
    pub fn push_samples(&mut self, samples: &[i16]) -> Result<(), String> {
        let mut first_err = None;
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (FRAME - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            self.total_samples += take as u64;
            rest = &rest[take..];
            if self.pending.len() == FRAME {
                if let Err(e) = self.process_pending() {
                    first_err.get_or_insert(e);
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Frame and classify `pending` (1..=FRAME real samples; a short frame is
    /// zero-padded for the model only). The frame is consumed even when the
    /// VAD fails, so later positions stay correct.
    fn process_pending(&mut self) -> Result<(), String> {
        let frame_end = self.total_samples;
        let frame_start = frame_end - self.pending.len() as u64;
        let mut frame = [0.0f32; FRAME];
        for (out, input) in frame.iter_mut().zip(self.pending.iter()) {
            *out = f32::from(*input) / 32768.0;
        }
        self.clear_pending();
        let prob = self.vad.probability(&frame);
        frame.fill(0.0);
        let prob = prob?;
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
        Ok(())
    }

    pub fn poll_closed_segment(&mut self) -> Option<Segment> {
        self.closed.pop_front()
    }

    /// End of utterance: frame any unframed tail as one final zero-padded
    /// frame (a VAD error skips it), then close the open segment at its last
    /// speech sample.
    pub fn finish(&mut self) {
        if !self.pending.is_empty() {
            let _ = self.process_pending();
        }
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
    use std::cell::Cell;
    use std::rc::Rc;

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

    /// Speech only when the whole 512-sample frame is non-zero, so a
    /// zero-padded short frame reads as silence. Calls are counted through
    /// a shared cell that `reset()` does not clear.
    struct ContentVad {
        calls: Rc<Cell<usize>>,
    }
    impl VadProb for ContentVad {
        fn probability(&mut self, frame: &[f32; 512]) -> Result<f32, String> {
            self.calls.set(self.calls.get() + 1);
            Ok(if frame.iter().all(|s| *s != 0.0) {
                0.9
            } else {
                0.1
            })
        }
    }

    /// Speech (amplitude 100) and silence alternate in 4000-sample blocks,
    /// giving three speech segments.
    fn alternating_signal() -> Vec<i16> {
        (0..6)
            .flat_map(|block| vec![if block % 2 == 0 { 100i16 } else { 0 }; 4000])
            .collect()
    }

    #[test]
    fn segmenter_framing_is_independent_of_push_sizes() {
        let signal = alternating_signal();
        let run = |piece: usize| {
            let calls = Rc::new(Cell::new(0));
            let mut seg = Segmenter::new(
                ContentVad {
                    calls: calls.clone(),
                },
                config(),
            );
            for part in signal.chunks(piece) {
                seg.push_samples(part).unwrap();
            }
            seg.finish();
            let mut out = Vec::new();
            while let Some(s) = seg.poll_closed_segment() {
                out.push(s);
            }
            (out, calls.get())
        };
        let expected = vec![
            Segment {
                id: 0,
                start_sample: 0,
                end_sample: 3584,
            },
            Segment {
                id: 1,
                start_sample: 8192,
                end_sample: 11776,
            },
            Segment {
                id: 2,
                start_sample: 16384,
                end_sample: 19968,
            },
        ];
        let (big, big_calls) = run(signal.len());
        assert_eq!(big, expected);
        assert_eq!(big_calls, 47); // 46 full frames + one padded final frame
        for piece in [160, 320, 341] {
            assert_eq!(run(piece), (expected.clone(), 47), "push size {piece}");
        }
    }

    #[test]
    fn segmenter_reset_and_cancel_drop_pending_samples() {
        let calls = Rc::new(Cell::new(0));
        let mut seg = Segmenter::new(
            ContentVad {
                calls: calls.clone(),
            },
            config(),
        );
        seg.push_samples(&[100i16; 300]).unwrap();
        seg.reset();
        seg.push_samples(&[100i16; 212]).unwrap();
        assert_eq!(calls.get(), 0, "reset must drop the 300 pending samples");

        let mut seg = Segmenter::new(
            ContentVad {
                calls: calls.clone(),
            },
            config(),
        );
        seg.push_samples(&[100i16; 300]).unwrap();
        seg.cancel();
        seg.push_samples(&[100i16; 212]).unwrap();
        assert_eq!(calls.get(), 0, "cancel must drop the pending samples");
    }

    #[test]
    fn segmenter_finish_closes_sub_frame_remainder_as_final_padded_frame() {
        let mut cfg = config();
        cfg.min_segment_ms = 10; // 160 samples; the 300-sample tail is long enough
        let mut seg = Segmenter::new(FakeVad::new(vec![0.9]), cfg);
        seg.push_samples(&[100i16; 300]).unwrap();
        assert_eq!(seg.vad.index, 0, "a sub-frame tail is held until finish()");
        seg.finish();
        assert_eq!(seg.vad.index, 1, "finish() frames the remainder once");
        assert_eq!(
            seg.poll_closed_segment(),
            Some(Segment {
                id: 0,
                start_sample: 0,
                end_sample: 300
            })
        );
    }

    /// Fails the first frame only, then reports speech.
    struct FlakyVad {
        failed: bool,
    }
    impl VadProb for FlakyVad {
        fn probability(&mut self, _frame: &[f32; 512]) -> Result<f32, String> {
            if self.failed {
                return Ok(0.9);
            }
            self.failed = true;
            Err("vad unavailable".into())
        }
    }

    #[test]
    fn segmenter_vad_error_keeps_offsets_and_later_pushes_aligned() {
        let mut seg = Segmenter::new(FlakyVad { failed: false }, config());
        assert!(seg.push_samples(&[100i16; 512]).is_err());
        // The failed frame still occupies [0, 512), so speech starts at 512.
        seg.push_samples(&[100i16; 512]).unwrap();
        seg.finish();
        assert_eq!(
            seg.poll_closed_segment(),
            Some(Segment {
                id: 0,
                start_sample: 512,
                end_sample: 1024
            })
        );
    }
}
