//! Bounded mono sample accounting. Wiring and VAD are separate integration work.

#[derive(Debug, PartialEq, Eq)]
pub struct PushResult {
    pub warning: bool,
    pub full: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Submission {
    NoSpeech,
    Speech,
}

pub struct CaptureBuffer {
    samples: Vec<i16>,
    sample_rate: usize,
    limit: usize,
    warning_at: usize,
    warned: bool,
}

impl CaptureBuffer {
    pub fn new(sample_rate: usize, max_seconds: usize) -> Option<Self> {
        if sample_rate == 0 || max_seconds == 0 {
            return None;
        }
        let limit = sample_rate.checked_mul(max_seconds)?;
        let warning_at = sample_rate.checked_mul(max_seconds.saturating_sub(15).max(1))?;
        Some(Self {
            samples: Vec::new(),
            sample_rate,
            limit,
            warning_at,
            warned: false,
        })
    }

    pub fn push(&mut self, samples: &[i16]) -> PushResult {
        let remaining = self.limit - self.samples.len();
        self.samples
            .extend_from_slice(&samples[..samples.len().min(remaining)]);
        let warning = !self.warned && self.samples.len() >= self.warning_at;
        self.warned |= warning;
        PushResult {
            warning,
            full: self.samples.len() == self.limit,
        }
    }

    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    pub fn submission(&self, speech_samples: usize) -> Submission {
        assert!(speech_samples <= self.samples.len());
        if (speech_samples as u128) * 1000 < (self.sample_rate as u128) * 150 {
            Submission::NoSpeech
        } else {
            Submission::Speech
        }
    }
}
