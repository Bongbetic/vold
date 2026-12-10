//! Checkpoint-compatible mono 16 kHz log-mel frontend.
use crate::tdt::DecoderError;
use rustfft::{num_complex::Complex32, FftPlanner};
use std::sync::atomic::{AtomicBool, Ordering};
const FFT: usize = 512;
const HOP: usize = 160;
const BINS: usize = 128;
const MAX_BYTES: usize = 120 * 16_000 * 2;

pub struct Features {
    pub values: Vec<f32>,
    pub frames: usize,
}
fn mel_to_hz(mel: f64) -> f64 {
    const LOGSTEP: f64 = 0.06875177742094912;
    if mel < 15.0 {
        mel * (200.0 / 3.0)
    } else {
        1000.0 * ((mel - 15.0) * LOGSTEP).exp()
    }
}
fn filters() -> Vec<Vec<(usize, f32)>> {
    const LOGSTEP: f64 = 0.06875177742094912;
    let max_mel = 15.0 + (8.0_f64).ln() / LOGSTEP;
    let edges: Vec<f64> = (0..BINS + 2)
        .map(|i| mel_to_hz(max_mel * i as f64 / (BINS + 1) as f64))
        .collect();
    (0..BINS)
        .map(|i| {
            let (a, b, c) = (edges[i], edges[i + 1], edges[i + 2]);
            (0..=FFT / 2)
                .filter_map(|k| {
                    let hz = k as f64 * 16000.0 / FFT as f64;
                    let v = ((hz - a) / (b - a)).min((c - hz) / (c - b)).max(0.0) * (2.0 / (c - a));
                    if v > 0.0 {
                        Some((k, v as f32))
                    } else {
                        None
                    }
                })
                .collect()
        })
        .collect()
}
/// Returns channel-major `[128, frames]` features and the exact valid frame count.
pub fn features(pcm: &[u8], cancel: &AtomicBool) -> Result<Features, DecoderError> {
    if cancel.load(Ordering::Acquire) {
        return Err(DecoderError::Cancelled);
    }
    if !pcm.len().is_multiple_of(2) || pcm.len() < 514 || pcm.len() > MAX_BYTES {
        return Err(DecoderError::InvalidInput);
    }
    let samples: Vec<f32> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
        .collect();
    let mut signal = Vec::with_capacity(samples.len());
    signal.push(samples[0]);
    for pair in samples.windows(2) {
        signal.push(pair[1] - 0.97 * pair[0]);
    }
    let frames = signal.len() / HOP + 1;
    let mut output = vec![0f32; BINS * frames];
    let filters = filters();
    let window: Vec<f32> = (0..400)
        .map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / 399.0).cos()) as f32)
        .collect();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT);
    let mut scratch = vec![Complex32::new(0.0, 0.0); fft.get_inplace_scratch_len()];
    let mut buf = [Complex32::new(0.0, 0.0); FFT];
    for t in 0..frames {
        if cancel.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        buf.fill(Complex32::new(0.0, 0.0));
        for (w, weight) in window.iter().enumerate() {
            let raw = (t * HOP + w + 56) as isize - 256;
            let index = if raw < 0 {
                -raw
            } else if raw >= signal.len() as isize {
                2 * (signal.len() as isize - 1) - raw
            } else {
                raw
            } as usize;
            buf[w + 56].re = signal[index] * weight;
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        let mut power = [0f32; FFT / 2 + 1];
        for k in 0..power.len() {
            power[k] = buf[k].norm_sqr();
        }
        for (band, weights) in filters.iter().enumerate() {
            let energy = weights.iter().fold(0f32, |sum, (k, w)| sum + power[*k] * w);
            output[band * frames + t] = (energy + 2f32.powi(-24)).ln();
        }
    }
    for row in output.chunks_exact_mut(frames) {
        if cancel.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        let mean = row.iter().map(|&v| v as f64).sum::<f64>() / frames as f64;
        let variance =
            row.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / (frames - 1) as f64;
        let std = variance.sqrt() + 1e-5;
        for v in row {
            *v = ((*v as f64 - mean) / std) as f32;
        }
    }
    Ok(Features {
        values: output,
        frames,
    })
}
