//! Bounded mono sample storage. Deadlines are handled by the monotonic session clock.

#[derive(Debug, PartialEq, Eq)]
pub struct PushResult {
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
}

impl CaptureBuffer {
    pub fn new(sample_rate: usize, max_seconds: usize) -> Option<Self> {
        if sample_rate == 0 || max_seconds == 0 {
            return None;
        }
        let limit = sample_rate.checked_mul(max_seconds)?;
        Some(Self {
            samples: Vec::new(),
            sample_rate,
            limit,
        })
    }

    pub fn push(&mut self, samples: &[i16]) -> PushResult {
        let remaining = self.limit - self.samples.len();
        self.samples
            .extend_from_slice(&samples[..samples.len().min(remaining)]);
        PushResult {
            full: self.samples.len() == self.limit,
        }
    }

    pub fn samples(&self) -> &[i16] {
        &self.samples
    }

    pub fn submission(&self, speech_samples: usize) -> Submission {
        // T3 panic audit: an over-limit count breaks the accounting
        // invariant; degrade to NoSpeech instead of panicking the daemon.
        if speech_samples > self.samples.len() {
            return Submission::NoSpeech;
        }
        if (speech_samples as u128) * 1000 < (self.sample_rate as u128) * 150 {
            Submission::NoSpeech
        } else {
            Submission::Speech
        }
    }
}
