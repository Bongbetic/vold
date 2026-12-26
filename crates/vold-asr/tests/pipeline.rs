use std::sync::atomic::{AtomicBool, Ordering};
use vold_asr::pipeline::{FeatureEngine, Pipeline, Vocabulary};
use vold_asr::tdt::DecoderError;
use vold_asr::{Adapter, ProviderError};
struct Synthetic;
impl FeatureEngine for Synthetic {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn unload(&mut self) {}
    fn decode(
        &mut self,
        data: &[f32],
        frames: usize,
        _: &AtomicBool,
    ) -> Result<Vec<i32>, DecoderError> {
        assert_eq!(data.len(), 128 * frames);
        assert_eq!(frames, 6);
        Ok(vec![5, 1, 4])
    }
}
#[test]
fn adapter_transcribes_synthetic_graph_and_validates_input() {
    let vocab = Vocabulary::parse(include_bytes!("tokens.txt")).unwrap();
    let mut adapter = Pipeline::new(Synthetic, vocab);
    assert!(adapter.warmup().is_ok());
    assert_eq!(
        adapter
            .transcribe(&vec![0; 1740], &AtomicBool::new(false))
            .unwrap(),
        "the tin"
    );
    assert!(adapter.transcribe(&[0], &AtomicBool::new(false)).is_err());
    let cancel = AtomicBool::new(true);
    assert!(adapter.transcribe(&vec![0; 1740], &cancel).is_err());
    cancel.store(false, Ordering::Release);
    adapter.unload();
}
#[test]
fn vocabulary_rejects_invalid_bounds_and_blank() {
    let vocab = Vocabulary::parse(include_bytes!("tokens.txt")).unwrap();
    assert_eq!(vocab.render(&[5, 5]).unwrap(), "the the");
    assert!(vocab.render(&[1024]).is_err());
    assert!(vocab.render(&[-1]).is_err());
    assert!(Vocabulary::parse(b"<unk> 0\n<blk> 1024\n").is_err());
    assert!(Vocabulary::parse(&vec![b'x'; 65537]).is_err());
}

#[test]
fn adapter_preserves_typed_backend_errors() {
    struct Failing(DecoderError);
    impl FeatureEngine for Failing {
        fn warmup(&mut self) -> Result<(), ProviderError> {
            Ok(())
        }
        fn unload(&mut self) {}
        fn decode(
            &mut self,
            _: &[f32],
            _: usize,
            _: &AtomicBool,
        ) -> Result<Vec<i32>, DecoderError> {
            Err(std::mem::replace(&mut self.0, DecoderError::GraphFailed))
        }
    }
    for (failure, expected) in [
        (DecoderError::CudaOom, ProviderError::CudaOom),
        (DecoderError::Cancelled, ProviderError::Cancelled),
        (DecoderError::GraphFailed, ProviderError::Graph),
        (
            DecoderError::InvalidGraphOutput,
            ProviderError::InvalidOutput,
        ),
    ] {
        let vocab = Vocabulary::from_reader(&include_bytes!("tokens.txt")[..]).unwrap();
        let mut adapter = Pipeline::new(Failing(failure), vocab);
        assert_eq!(
            adapter.transcribe(&vec![0; 1740], &AtomicBool::new(false)),
            Err(expected)
        );
    }
}
