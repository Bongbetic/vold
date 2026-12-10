//! Public fixture audio source for the production reference pipeline.
use crate::capture::{CaptureSource, SourceError};

#[derive(Default)]
pub struct FixtureCapture {
    samples: Option<Vec<i16>>,
    active: bool,
}
impl FixtureCapture {
    pub fn set_samples(&mut self, samples: Vec<i16>) -> Result<(), SourceError> {
        if self.active || self.samples.is_some() || samples.len() > 120 * 16_000 {
            return Err(SourceError::InvalidBuffer);
        }
        self.samples = Some(samples);
        Ok(())
    }
}
impl CaptureSource for FixtureCapture {
    fn start(&mut self) -> Result<(), SourceError> {
        if self.active || self.samples.is_none() {
            return Err(SourceError::Unavailable);
        }
        self.active = true;
        Ok(())
    }
    fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
        if !self.active {
            return Err(SourceError::Unavailable);
        }
        self.active = false;
        self.samples.take().ok_or(SourceError::Unavailable)
    }
    fn cancel(&mut self) -> Result<(), SourceError> {
        if !self.active {
            return Err(SourceError::Unavailable);
        }
        self.active = false;
        if let Some(mut samples) = self.samples.take() {
            samples.fill(0);
        }
        Ok(())
    }
}
impl Drop for FixtureCapture {
    fn drop(&mut self) {
        if let Some(samples) = self.samples.as_mut() {
            samples.fill(0);
        }
    }
}

/// Exact, bounded SRS profile names accepted by the reference runner.
pub fn reference_profile(value: &str) -> Option<crate::cleanup::Profile> {
    use crate::cleanup::Profile;
    match value {
        "default" => Some(Profile::Default),
        "code" => Some(Profile::Code),
        "prompt" => Some(Profile::Prompt),
        "document" => Some(Profile::Document),
        _ => None,
    }
}
