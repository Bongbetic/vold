//! Testable PCM-to-text adapter. Production engine creation remains gated.
use crate::{frontend, tdt::DecoderError, Adapter, ProviderError};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
const MAX_VOCAB: usize = 65536;
const MAX_TEXT: usize = 1024 * 1024;

pub struct Vocabulary {
    pieces: Vec<String>,
}
impl Vocabulary {
    pub fn from_reader(reader: impl std::io::Read) -> Result<Self, DecoderError> {
        let mut bytes = Vec::new();
        reader
            .take((MAX_VOCAB + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| DecoderError::InvalidInput)?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, DecoderError> {
        if bytes.len() > MAX_VOCAB {
            return Err(DecoderError::InvalidInput);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| DecoderError::InvalidInput)?;
        let mut pieces = Vec::with_capacity(1025);
        for line in text.lines() {
            let (piece, id) = line.rsplit_once(' ').ok_or(DecoderError::InvalidInput)?;
            if piece.is_empty()
                || piece.len() > 256
                || piece.chars().any(char::is_control)
                || id.parse::<usize>().ok() != Some(pieces.len())
                || pieces.len() >= 1025
            {
                return Err(DecoderError::InvalidInput);
            }
            pieces.push(piece.to_owned());
        }
        if pieces.len() != 1025 || pieces[0] != "<unk>" || pieces[1024] != "<blk>" {
            return Err(DecoderError::InvalidInput);
        }
        Ok(Self { pieces })
    }
    pub fn render(&self, ids: &[i32]) -> Result<String, DecoderError> {
        let mut out = String::new();
        for &id in ids {
            if !(0..1024).contains(&id) {
                return Err(DecoderError::InvalidGraphOutput);
            }
            let piece = if id == 0 {
                "�"
            } else {
                &self.pieces[id as usize]
            };
            if out.len().saturating_add(piece.len()) > MAX_TEXT {
                return Err(DecoderError::InvalidGraphOutput);
            }
            for c in piece.chars() {
                if c == '▁' {
                    out.push(' ')
                } else {
                    out.push(c)
                }
            }
        }
        if out.starts_with(' ') {
            out.remove(0);
        }
        Ok(out)
    }
}
pub trait FeatureEngine: Send + 'static {
    fn warmup(&mut self) -> Result<(), ProviderError>;
    fn unload(&mut self);
    fn decode(
        &mut self,
        data: &[f32],
        frames: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<i32>, DecoderError>;
}
pub struct Pipeline<E> {
    engine: E,
    vocabulary: Vocabulary,
}
impl<E> Pipeline<E> {
    pub fn new(engine: E, vocabulary: Vocabulary) -> Self {
        Self { engine, vocabulary }
    }
}
impl<E: FeatureEngine> Adapter for Pipeline<E> {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        self.engine.warmup()
    }
    fn unload(&mut self) {
        self.engine.unload()
    }
    fn transcribe(&mut self, pcm: &[u8], cancel: &AtomicBool) -> Result<String, ProviderError> {
        if cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Cancelled);
        }
        let mut features = frontend::features(pcm, cancel).map_err(ProviderError::from)?;
        let result = self
            .engine
            .decode(&features.values, features.frames, cancel);
        features.values.fill(0.0);
        let ids = result.map_err(ProviderError::from)?;
        if cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Cancelled);
        }
        self.vocabulary.render(&ids).map_err(ProviderError::from)
    }
}
