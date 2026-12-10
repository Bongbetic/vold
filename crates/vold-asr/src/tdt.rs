//! Bounded, single-utterance TDT search. Graph execution is supplied separately;
//! this module does not select or initialize an inference provider.
use std::sync::atomic::{AtomicBool, Ordering};

pub const ENCODER_WIDTH: usize = 1024;
pub const PREDICTOR_WIDTH: usize = 640;
pub const BLANK: i32 = 1024;
const STATE_SIZE: usize = 2 * PREDICTOR_WIDTH;
const MAX_FRAMES: usize = 16_000;
const SYMBOLS_PER_FRAME: usize = 10;

#[derive(Clone)]
pub struct PredictorState {
    pub hidden: [f32; STATE_SIZE],
    pub cell: [f32; STATE_SIZE],
}
impl Default for PredictorState {
    fn default() -> Self {
        Self {
            hidden: [0.0; STATE_SIZE],
            cell: [0.0; STATE_SIZE],
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum DecoderError {
    Cancelled,
    InvalidInput,
    InvalidGraphOutput,
    GraphFailed,
    CudaOom,
}

/// Corresponds to the Sherpa predictor and joiner graphs for batch=1 and a
/// single timestep. `target` and its graph length are INT32; states are FLOAT
/// [2,1,640]. Implementations must honor cancellation around graph execution.
pub trait Graph {
    fn predict(
        &mut self,
        target: i32,
        state: &PredictorState,
        cancelled: &AtomicBool,
    ) -> Result<([f32; PREDICTOR_WIDTH], PredictorState), DecoderError>;
    fn join(
        &mut self,
        frame: &[f32; ENCODER_WIDTH],
        emission: &[f32; PREDICTOR_WIDTH],
        cancelled: &AtomicBool,
    ) -> Result<Vec<f32>, DecoderError>;
}
fn cancelled(flag: &AtomicBool) -> Result<(), DecoderError> {
    if flag.load(Ordering::Acquire) {
        Err(DecoderError::Cancelled)
    } else {
        Ok(())
    }
}
fn argmax(values: &[f32]) -> Result<usize, DecoderError> {
    if values.is_empty() || values.iter().any(|x| !x.is_finite()) {
        return Err(DecoderError::InvalidGraphOutput);
    }
    let mut best = 0;
    for i in 1..values.len() {
        if values[i] > values[best] {
            best = i;
        }
    }
    Ok(best)
}
/// Returns token IDs only. The caller owns tokenizer and text handling.
pub fn decode(
    graph: &mut impl Graph,
    frames: &[[f32; ENCODER_WIDTH]],
    flag: &AtomicBool,
) -> Result<Vec<i32>, DecoderError> {
    cancelled(flag)?;
    if frames.is_empty() || frames.len() > MAX_FRAMES {
        return Err(DecoderError::InvalidInput);
    }
    for frame in frames {
        cancelled(flag)?;
        if frame.iter().any(|x| !x.is_finite()) {
            return Err(DecoderError::InvalidInput);
        }
    }
    let mut state = PredictorState::default();
    let mut target = BLANK;
    let mut result = Vec::new();
    let mut time = 0usize;
    let mut symbols = 0usize;
    let mut prediction: Option<([f32; PREDICTOR_WIDTH], PredictorState)> = None;
    while time < frames.len() {
        cancelled(flag)?;
        if prediction.is_none() {
            prediction = Some(graph.predict(target, &state, flag)?);
        }
        let (emission, candidate) = prediction.as_ref().ok_or(DecoderError::GraphFailed)?;
        cancelled(flag)?;
        if emission
            .iter()
            .chain(candidate.hidden.iter())
            .chain(candidate.cell.iter())
            .any(|x| !x.is_finite())
        {
            return Err(DecoderError::InvalidGraphOutput);
        }
        let logits = graph.join(&frames[time], emission, flag)?;
        cancelled(flag)?;
        if logits.len() != 1030 {
            return Err(DecoderError::InvalidGraphOutput);
        }
        let token = argmax(&logits[..1025])? as i32;
        let duration = argmax(&logits[1025..])?;
        if token != BLANK {
            result.push(token);
            target = token;
            state = candidate.clone();
            prediction = None;
        }
        symbols += 1;
        let advance = if duration != 0 {
            duration
        } else if token == BLANK || symbols == SYMBOLS_PER_FRAME {
            1
        } else {
            0
        };
        if advance != 0 {
            time += advance;
            symbols = 0;
        }
    }
    Ok(result)
}
