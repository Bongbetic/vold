//! Candidate Granite 5 frontend and greedy CTC decoding. No provider selection.
use crate::tdt::DecoderError;
use rustfft::{num_complex::Complex32, FftPlanner};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_BYTES: usize = 120 * 16_000 * 2;
const VOCAB: usize = 16_384;
const MAX_IDS: usize = 1_500;
const MAX_TEXT: usize = 1024 * 1024;
/// Candidate artifacts only; runtime selection and graph validation remain separate work.
pub const GREEDY_GRAPH_SHA256: &str =
    "9e222ccabec03874c35dc94eb4d56da0178214983114f7d932490d49e2101ae2";
pub const TOKENIZER_SHA256: &str =
    "3ee80b02f0119a040a70eb909c20fac8271c173d7e71d195a3b35f77780061e6";
pub const PREPROCESSOR_SHA256: &str =
    "4ff826570a74cd33092d467b16eb1c5c22c46c6f1b78a35aed1decdf90f4a3fe";

pub struct Features {
    /// Contiguous `[1, frames, 320]` log-mel and delta features.
    pub values: Vec<f32>,
    pub frames: usize,
}

/// Produces the single-clip features used by the pinned Granite processor.
pub fn features(pcm: &[u8], cancelled: &AtomicBool) -> Result<Features, DecoderError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(DecoderError::Cancelled);
    }
    if !pcm.len().is_multiple_of(2) || pcm.len() < 2240 || pcm.len() > MAX_BYTES {
        return Err(DecoderError::InvalidInput);
    }
    let mut audio: Vec<f32> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect();
    let count = 2 * (audio.len() / 160).div_ceil(2);
    let needed = (count - 1) * 160 + 1;
    audio.resize(audio.len().max(needed), 0.0);
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(512);
    let mut scratch = vec![Complex32::new(0.0, 0.0); fft.get_inplace_scratch_len()];
    let mut spectrum = [Complex32::new(0.0, 0.0); 512];
    let mut mel = vec![0f32; count * 80];
    let max_mel = 2595.0 * (1.0_f64 + 8000.0 / 700.0).log10();
    let edge: Vec<f64> = (0..82)
        .map(|i| 700.0 * (10.0_f64.powf(max_mel * i as f64 / 81.0 / 2595.0) - 1.0))
        .collect();
    let filters: Vec<Vec<(usize, f32)>> = (0..80)
        .map(|b| {
            (0..257)
                .filter_map(|k| {
                    let f = k as f64 * 16000.0 / 512.0;
                    let w = ((f - edge[b]) / (edge[b + 1] - edge[b]))
                        .min((edge[b + 2] - f) / (edge[b + 2] - edge[b + 1]))
                        .max(0.0) as f32;
                    (w > 0.0).then_some((k, w))
                })
                .collect()
        })
        .collect();
    let window: Vec<f32> = (0..400)
        .map(|j| (0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / 400.0).cos()) as f32)
        .collect();
    for t in 0..count {
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        spectrum.fill(Complex32::new(0.0, 0.0));
        for (j, w) in window.iter().enumerate() {
            let k = (t * 160 + j + 56) as isize - 256;
            let k = if k < 0 {
                -k
            } else if k >= audio.len() as isize {
                2 * (audio.len() as isize - 1) - k
            } else {
                k
            } as usize;
            spectrum[j + 56].re = audio[k] * w;
        }
        fft.process_with_scratch(&mut spectrum, &mut scratch);
        for (b, filter) in filters.iter().enumerate() {
            let sum = filter
                .iter()
                .fold(0f32, |v, (k, w)| v + spectrum[*k].norm_sqr() * w);
            mel[t * 80 + b] = sum.max(1e-10).log10();
        }
    }
    let max = mel.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    for x in &mut mel {
        *x = x.max(max - 8.0) / 4.0 + 1.0;
    }
    let mut values = Vec::with_capacity(count * 160);
    for t in 0..count {
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        values.extend_from_slice(&mel[t * 80..(t + 1) * 80]);
        let a = t.saturating_sub(1);
        let b = (t + 1).min(count - 1);
        for i in 0..80 {
            values.push((mel[b * 80 + i] - mel[a * 80 + i]) / 2.0);
        }
    }
    Ok(Features {
        values,
        frames: count / 2,
    })
}

/// ByteLevel vocabulary loaded from the separately verified pinned tokenizer.
pub struct CtcDecoder {
    vocab: Vec<String>,
    bytes: HashMap<char, u8>,
}
impl CtcDecoder {
    pub fn from_json(data: &[u8]) -> Result<Self, DecoderError> {
        if format!("{:x}", Sha256::digest(data)) != TOKENIZER_SHA256 {
            return Err(DecoderError::InvalidInput);
        }
        Self::parse(data)
    }
    fn parse(data: &[u8]) -> Result<Self, DecoderError> {
        let doc: serde_json::Value =
            serde_json::from_slice(data).map_err(|_| DecoderError::InvalidInput)?;
        let vocab = doc
            .pointer("/model/vocab")
            .and_then(|x| x.as_object())
            .ok_or(DecoderError::InvalidInput)?;
        if vocab.len() != VOCAB
            || doc.pointer("/decoder/type").and_then(|x| x.as_str()) != Some("ByteLevel")
        {
            return Err(DecoderError::InvalidInput);
        }
        let mut ordered = vec![String::new(); VOCAB];
        for (piece, id) in vocab {
            let id = id
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n < VOCAB)
                .ok_or(DecoderError::InvalidInput)?;
            if !ordered[id].is_empty() || piece.is_empty() {
                return Err(DecoderError::InvalidInput);
            }
            ordered[id] = piece.clone();
        }
        if ordered.iter().any(|x| x.is_empty()) || ordered[0] != "<|blank|>" {
            return Err(DecoderError::InvalidInput);
        }
        let mut bytes: Vec<u8> = (b'!'..=b'~')
            .chain(0xa1..=0xac)
            .chain(0xae..=0xff)
            .collect();
        let mut chars: Vec<u32> = bytes.iter().map(|x| *x as u32).collect();
        let mut extra = 0;
        for b in 0..=255u8 {
            if !bytes.contains(&b) {
                bytes.push(b);
                chars.push(256 + extra);
                extra += 1;
            }
        }
        let bytes: HashMap<char, u8> = bytes
            .into_iter()
            .zip(chars)
            .map(|(b, c)| (char::from_u32(c).expect("byte alphabet"), b))
            .collect();
        if ordered
            .iter()
            .skip(1)
            .any(|piece| piece.chars().any(|c| !bytes.contains_key(&c)))
        {
            return Err(DecoderError::InvalidInput);
        }
        Ok(Self {
            vocab: ordered,
            bytes,
        })
    }
    #[cfg(all(test, feature = "granite-candidate"))]
    pub(crate) fn parse_test(data: &[u8]) -> Result<Self, DecoderError> {
        Self::parse(data)
    }
    pub fn decode(&self, ids: &[i64]) -> Result<String, DecoderError> {
        if ids.len() > MAX_IDS {
            return Err(DecoderError::InvalidGraphOutput);
        }
        let mut out = Vec::new();
        let mut previous = None;
        for &id in ids {
            let i = usize::try_from(id)
                .ok()
                .filter(|i| *i < VOCAB)
                .ok_or(DecoderError::InvalidGraphOutput)?;
            if previous == Some(i) {
                continue;
            }
            previous = Some(i);
            if i == 0 {
                continue;
            }
            for c in self.vocab[i].chars() {
                if out.len() == MAX_TEXT {
                    return Err(DecoderError::InvalidGraphOutput);
                }
                out.push(*self.bytes.get(&c).ok_or(DecoderError::InvalidInput)?);
            }
        }
        let result = String::from_utf8_lossy(&out).into_owned();
        if result.len() > MAX_TEXT {
            return Err(DecoderError::InvalidGraphOutput);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shape_and_validation() {
        let c = AtomicBool::new(false);
        for n in [1120, 1279, 1280, 1439, 1440, 10240] {
            let f = features(&vec![0; n * 2], &c).unwrap();
            assert_eq!(f.frames, (n / 160).div_ceil(2));
            assert_eq!(f.values.len(), f.frames * 320);
            assert!(f.values.iter().all(|v| v.is_finite()));
        }
        assert!(features(&[0; 2238], &c).is_err());
        assert!(features(&[0; 2241], &c).is_err());
        assert!(features(&vec![0; MAX_BYTES + 2], &c).is_err());
        c.store(true, Ordering::Release);
        assert!(matches!(
            features(&[0; 2240], &c),
            Err(DecoderError::Cancelled)
        ));
        assert!(matches!(
            features(&vec![0; MAX_BYTES], &c),
            Err(DecoderError::Cancelled)
        ));
    }
    #[test]
    fn malformed_vocab_rejected() {
        assert!(CtcDecoder::from_json(b"{}").is_err());
    }
    #[test]
    fn ctc_repeats_blank_and_byte_sequences() {
        let mut v = serde_json::Map::new();
        v.insert("<|blank|>".into(), 0.into());
        v.insert("a".into(), 1.into());
        v.insert("Ã".into(), 2.into());
        v.insert("©".into(), 3.into());
        for i in 4..VOCAB {
            v.insert(format!("piece{i}"), i.into());
        }
        let json = serde_json::json!({"model":{"vocab":v},"decoder":{"type":"ByteLevel"}});
        let bytes = serde_json::to_vec(&json).unwrap();
        assert!(CtcDecoder::from_json(&bytes).is_err());
        let d = CtcDecoder::parse(&bytes).unwrap();
        assert_eq!(d.decode(&[1, 1, 0, 1]).unwrap(), "aa");
        assert_eq!(d.decode(&[2, 3]).unwrap(), "é");
        assert!(matches!(
            d.decode(&[-1]),
            Err(DecoderError::InvalidGraphOutput)
        ));
        assert!(matches!(
            d.decode(&[VOCAB as i64]),
            Err(DecoderError::InvalidGraphOutput)
        ));
        assert!(d.decode(&vec![0; MAX_IDS + 1]).is_err());
    }
}
