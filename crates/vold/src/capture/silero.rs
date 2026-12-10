//! Silero v5 recurrent CPU inference on 16 kHz, 512-sample frames.
use ort::{session::Session, value::Tensor};
use std::path::Path;

pub struct SileroVad {
    session: Session,
    state: Vec<f32>,
    context: [f32; 64],
}
impl SileroVad {
    pub fn open(runtime: &str, model: &str) -> Result<Self, Box<dyn std::error::Error>> {
        if !Path::new(runtime).is_absolute() || !Path::new(model).is_absolute() {
            return Err("runtime and model must be absolute local paths".into());
        }
        std::fs::metadata(runtime)?;
        std::fs::metadata(model)?;
        ort::init_from(runtime).commit()?;
        let session = Session::builder()?
            .with_intra_threads(1)?
            .with_inter_threads(1)?
            .commit_from_file(model)?;
        Ok(Self {
            session,
            state: vec![0.0; 256],
            context: [0.0; 64],
        })
    }
    /// Retain full detected frames, clipping the final padded frame to real samples.
    pub fn speech_samples(
        &mut self,
        audio: &[i16],
    ) -> Result<Vec<i16>, Box<dyn std::error::Error>> {
        self.reset();
        let mut speech = Vec::new();
        for chunk in audio.chunks(512) {
            let mut frame = [0.0f32; 512];
            for (output, input) in frame.iter_mut().zip(chunk) {
                *output = f32::from(*input) / 32768.0;
            }
            if self.probability(&frame)? >= 0.5 {
                speech.extend_from_slice(chunk);
            }
        }
        Ok(speech)
    }
    pub fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }
    pub fn probability(&mut self, audio: &[f32; 512]) -> Result<f32, Box<dyn std::error::Error>> {
        if audio.iter().any(|x| !x.is_finite() || x.abs() > 1.0) {
            return Err("invalid PCM sample".into());
        }
        let mut input = Vec::with_capacity(576);
        input.extend_from_slice(&self.context);
        input.extend_from_slice(audio);
        let outputs = self.session.run(ort::inputs![
            "input" => Tensor::from_array(([1usize, 576], input))?,
            "state" => Tensor::from_array(([2usize, 1, 128], self.state.clone()))?,
            "sr" => Tensor::from_array(((), vec![16000i64]))?,
        ])?;
        let probability = *outputs
            .get("output")
            .ok_or("missing Silero output")?
            .try_extract_tensor::<f32>()?
            .1
            .first()
            .ok_or("empty Silero output")?;
        let state = outputs
            .get("stateN")
            .ok_or("missing Silero state")?
            .try_extract_tensor::<f32>()?
            .1;
        if state.len() != 256 || !probability.is_finite() || !(0.0..=1.0).contains(&probability) {
            return Err("invalid Silero output".into());
        }
        self.state.copy_from_slice(state);
        self.context.copy_from_slice(&audio[448..]);
        Ok(probability)
    }
}
