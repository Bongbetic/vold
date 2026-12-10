//! Strict CUDA graph execution. Construction is gated on a verified generation.
use crate::tdt::{DecoderError, Graph, PredictorState, ENCODER_WIDTH, PREDICTOR_WIDTH};
use crate::ProviderError;
use libloading::Library;
use ort::{
    execution_providers::CUDAExecutionProvider,
    session::{builder::GraphOptimizationLevel, Session},
    tensor::TensorElementType as Ty,
    value::{Tensor, ValueType},
};
use std::{
    ffi::CStr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
};

/// Intentionally not constructible outside this crate until #6 supplies its
/// verified, private, immutable generation and dependency-resolution proof.
pub struct VerifiedGeneration {
    core: PathBuf,
    encoder: PathBuf,
    decoder: PathBuf,
    joiner: PathBuf,
}

fn preflight(path: &Path) -> Result<Library, ProviderError> {
    if !path.is_absolute() {
        return Err(ProviderError::CudaInitFailed);
    }
    let library = unsafe { Library::new(path) }.map_err(|_| ProviderError::CudaInitFailed)?;
    unsafe {
        let get: libloading::Symbol<unsafe extern "C" fn() -> *const ort::sys::OrtApiBase> =
            library
                .get(b"OrtGetApiBase\0")
                .map_err(|_| ProviderError::CudaInitFailed)?;
        let base = get();
        if base.is_null() {
            return Err(ProviderError::CudaInitFailed);
        }
        let version = ((*base).GetVersionString)();
        if version.is_null()
            || CStr::from_ptr(version).to_bytes() != b"1.22.0"
            || ((*base).GetApi)(22).is_null()
        {
            return Err(ProviderError::CudaInitFailed);
        }
    }
    Ok(library)
}
fn session(path: &Path) -> Result<Session, ProviderError> {
    Session::builder()
        .and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Disable))
        .and_then(|b| b.with_config_entry("session.disable_cpu_ep_fallback", "1"))
        .and_then(|b| {
            b.with_execution_providers([CUDAExecutionProvider::default()
                .build()
                .error_on_failure()])
        })
        .and_then(|b| b.commit_from_file(path))
        .map_err(|error| match classify_ort(&error, false) {
            DecoderError::CudaOom => ProviderError::CudaOom,
            _ => ProviderError::CudaInitFailed,
        })
}
// Backend diagnostics are never logged or exposed; recognize only CUDA's explicit allocation error.
fn classify_ort(error: &ort::Error, cancelled: bool) -> DecoderError {
    if cancelled {
        DecoderError::Cancelled
    } else if matches!(
        error.code(),
        ort::ErrorCode::GenericFailure
            | ort::ErrorCode::RuntimeException
            | ort::ErrorCode::ExecutionProviderFailure
    ) && error.message().contains("CUDA failure 2: out of memory")
    {
        DecoderError::CudaOom
    } else {
        DecoderError::GraphFailed
    }
}
fn matches_type(value: &ValueType, ty: Ty, dims: &[i64]) -> bool {
    match value {
        ValueType::Tensor {
            ty: actual, shape, ..
        } => {
            *actual == ty
                && shape.len() == dims.len()
                && shape.iter().zip(dims).all(|(a, e)| {
                    if *e == -1 {
                        *a == -1 || *a > 0
                    } else {
                        *a == -1 || a == e
                    }
                })
        }
        _ => false,
    }
}
fn signature(
    s: &Session,
    inputs: &[(&str, Ty, &[i64])],
    outputs: &[(&str, Ty, &[i64])],
) -> Result<(), ProviderError> {
    if s.inputs.len() != inputs.len() || s.outputs.len() != outputs.len() {
        return Err(ProviderError::CudaInitFailed);
    }
    if !inputs.iter().all(|(n, t, d)| {
        s.inputs
            .iter()
            .any(|x| x.name == *n && matches_type(&x.input_type, *t, d))
    }) || !outputs.iter().all(|(n, t, d)| {
        s.outputs
            .iter()
            .any(|x| x.name == *n && matches_type(&x.output_type, *t, d))
    }) {
        return Err(ProviderError::CudaInitFailed);
    }
    Ok(())
}
/// All three sessions use only CUDA, with CPU EP fallback explicitly disabled.
pub struct CudaGraphs {
    encoder: Session,
    decoder: Session,
    joiner: Session,
    _core: Library,
    _generation: VerifiedGeneration,
}
impl CudaGraphs {
    /// Only trusted provisioning can supply the opaque generation; no public
    /// constructor exists yet. Global ORT initialization must be exclusive.
    pub fn open(generation: VerifiedGeneration) -> Result<Self, ProviderError> {
        static INIT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
        if !generation.encoder.is_absolute()
            || !generation.decoder.is_absolute()
            || !generation.joiner.is_absolute()
        {
            return Err(ProviderError::CudaInitFailed);
        }
        let core = preflight(&generation.core)?;
        {
            let mut initialized = INIT
                .get_or_init(|| Mutex::new(None))
                .lock()
                .map_err(|_| ProviderError::CudaInitFailed)?;
            if let Some(existing) = initialized.as_ref() {
                if existing != &generation.core {
                    return Err(ProviderError::CudaInitFailed);
                }
            } else {
                let path = generation
                    .core
                    .to_str()
                    .ok_or(ProviderError::CudaInitFailed)?;
                if !ort::init_from(path)
                    .commit()
                    .map_err(|_| ProviderError::CudaInitFailed)?
                {
                    return Err(ProviderError::CudaInitFailed);
                }
                *initialized = Some(generation.core.clone());
            }
        }
        let encoder = session(&generation.encoder)?;
        let decoder = session(&generation.decoder)?;
        let joiner = session(&generation.joiner)?;
        signature(
            &encoder,
            &[
                ("audio_signal", Ty::Float32, &[1, 128, -1]),
                ("length", Ty::Int64, &[1]),
            ],
            &[
                ("outputs", Ty::Float32, &[1, 1024, -1]),
                ("encoded_lengths", Ty::Int64, &[1]),
            ],
        )?;
        signature(
            &decoder,
            &[
                ("targets", Ty::Int32, &[1, 1]),
                ("target_length", Ty::Int32, &[1]),
                ("states.1", Ty::Float32, &[2, 1, 640]),
                ("onnx::Slice_3", Ty::Float32, &[2, 1, 640]),
            ],
            &[
                ("outputs", Ty::Float32, &[1, 640, 1]),
                ("prednet_lengths", Ty::Int32, &[1]),
                ("states", Ty::Float32, &[2, 1, 640]),
                ("162", Ty::Float32, &[2, 1, 640]),
            ],
        )?;
        signature(
            &joiner,
            &[
                ("encoder_outputs", Ty::Float32, &[1, 1024, 1]),
                ("decoder_outputs", Ty::Float32, &[1, 640, 1]),
            ],
            &[("outputs", Ty::Float32, &[1, 1, 1, 1030])],
        )?;
        Ok(Self {
            encoder,
            decoder,
            joiner,
            _core: core,
            _generation: generation,
        })
    }
    /// Runs strict CUDA encoding followed by the TDT core; tokenizer and frontend
    /// remain separate qualification gates.
    pub fn decode_features(
        &mut self,
        features: &[f32],
        frames: usize,
        cancelled: &AtomicBool,
    ) -> Result<Vec<i32>, DecoderError> {
        let encoded = self.encode(features, frames, cancelled)?;
        crate::tdt::decode(self, &encoded, cancelled)
    }
    /// Feature layout is [1,128,time], already normalized by the checkpoint frontend.
    pub fn encode(
        &mut self,
        features: &[f32],
        frames: usize,
        cancelled: &AtomicBool,
    ) -> Result<Vec<[f32; ENCODER_WIDTH]>, DecoderError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        if !(2..=12001).contains(&frames)
            || features.len() != frames * 128
            || features.iter().any(|x| !x.is_finite())
        {
            return Err(DecoderError::InvalidInput);
        }
        let output = self.encoder.run(ort::inputs![
            "audio_signal" => Tensor::from_array(([1usize,128,frames], features.to_vec())).map_err(|_| DecoderError::GraphFailed)?,
            "length" => Tensor::from_array(([1usize], vec![frames as i64])).map_err(|_| DecoderError::GraphFailed)?,
        ]).map_err(|error| classify_ort(&error, cancelled.load(Ordering::Acquire)))?;
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        let (shape, data) = output
            .get("outputs")
            .ok_or(DecoderError::InvalidGraphOutput)?
            .try_extract_tensor::<f32>()
            .map_err(|_| DecoderError::InvalidGraphOutput)?;
        let (length_shape, length) = output
            .get("encoded_lengths")
            .ok_or(DecoderError::InvalidGraphOutput)?
            .try_extract_tensor::<i64>()
            .map_err(|_| DecoderError::InvalidGraphOutput)?;
        if shape.len() != 3
            || shape[0] != 1
            || shape[1] != 1024
            || shape[2] <= 0
            || *length_shape.as_ref() != [1]
            || length.len() != 1
            || length[0] <= 0
            || length[0] > shape[2]
            || shape[2] > 16000
            || data.iter().any(|v| !v.is_finite())
        {
            return Err(DecoderError::InvalidGraphOutput);
        }
        let width = shape[2] as usize;
        let mut frames_out = vec![[0.0; ENCODER_WIDTH]; length[0] as usize];
        for (t, frame) in frames_out.iter_mut().enumerate() {
            for (c, v) in frame.iter_mut().enumerate() {
                *v = data[c * width + t];
            }
        }
        Ok(frames_out)
    }
}
fn get_array<const N: usize>(
    out: &ort::session::SessionOutputs<'_>,
    name: &str,
    expected: &[i64],
) -> Result<[f32; N], DecoderError> {
    let (shape, data) = out
        .get(name)
        .ok_or(DecoderError::InvalidGraphOutput)?
        .try_extract_tensor::<f32>()
        .map_err(|_| DecoderError::InvalidGraphOutput)?;
    if &**shape != expected || data.len() != N || data.iter().any(|x| !x.is_finite()) {
        return Err(DecoderError::InvalidGraphOutput);
    }
    data.try_into()
        .map_err(|_| DecoderError::InvalidGraphOutput)
}
impl Graph for CudaGraphs {
    fn predict(
        &mut self,
        target: i32,
        state: &PredictorState,
        cancelled: &AtomicBool,
    ) -> Result<([f32; PREDICTOR_WIDTH], PredictorState), DecoderError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        let out=self.decoder.run(ort::inputs![
            "targets"=>Tensor::from_array(([1usize,1],vec![target])).map_err(|_| DecoderError::GraphFailed)?,
            "target_length"=>Tensor::from_array(([1usize],vec![1i32])).map_err(|_| DecoderError::GraphFailed)?,
            "states.1"=>Tensor::from_array(([2usize,1,640],state.hidden.to_vec())).map_err(|_| DecoderError::GraphFailed)?,
            "onnx::Slice_3"=>Tensor::from_array(([2usize,1,640],state.cell.to_vec())).map_err(|_| DecoderError::GraphFailed)?,
        ]).map_err(|error| classify_ort(&error, cancelled.load(Ordering::Acquire)))?;
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        let (shape, length) = out
            .get("prednet_lengths")
            .ok_or(DecoderError::InvalidGraphOutput)?
            .try_extract_tensor::<i32>()
            .map_err(|_| DecoderError::InvalidGraphOutput)?;
        if **shape != [1] || length != [1] {
            return Err(DecoderError::InvalidGraphOutput);
        }
        Ok((
            get_array(&out, "outputs", &[1, 640, 1])?,
            PredictorState {
                hidden: get_array(&out, "states", &[2, 1, 640])?,
                cell: get_array(&out, "162", &[2, 1, 640])?,
            },
        ))
    }
    fn join(
        &mut self,
        frame: &[f32; ENCODER_WIDTH],
        emission: &[f32; PREDICTOR_WIDTH],
        cancelled: &AtomicBool,
    ) -> Result<Vec<f32>, DecoderError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        let out=self.joiner.run(ort::inputs![
            "encoder_outputs"=>Tensor::from_array(([1usize,1024,1],frame.to_vec())).map_err(|_| DecoderError::GraphFailed)?,
            "decoder_outputs"=>Tensor::from_array(([1usize,640,1],emission.to_vec())).map_err(|_| DecoderError::GraphFailed)?,
        ]).map_err(|error| classify_ort(&error, cancelled.load(Ordering::Acquire)))?;
        if cancelled.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        Ok(get_array::<1030>(&out, "outputs", &[1, 1, 1, 1030])?.to_vec())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn untrusted_paths_fail_before_initialization() {
        assert!(preflight(Path::new("relative.so")).is_err());
        assert!(preflight(Path::new("/nonexistent/vold-ort.so")).is_err());
    }
    #[test]
    fn signature_rejects_wrong_element_types_and_fixed_dimensions() {
        use ort::tensor::{Shape, SymbolicDimensions};
        let ty = ValueType::Tensor {
            ty: Ty::Float32,
            shape: Shape::new([-1, 128, -1]),
            dimension_symbols: SymbolicDimensions::new(["batch".into(), "".into(), "time".into()]),
        };
        assert!(matches_type(&ty, Ty::Float32, &[1, 128, -1]));
        assert!(!matches_type(&ty, Ty::Float32, &[1, 640, -1]));
        assert!(!matches_type(&ty, Ty::Int32, &[1, 128, -1]));
    }
    #[test]
    fn generation_with_relative_graph_is_rejected_before_dlopen() {
        let generation = VerifiedGeneration {
            core: "/nonexistent/ort.so".into(),
            encoder: "relative".into(),
            decoder: "/decoder".into(),
            joiner: "/joiner".into(),
        };
        assert!(matches!(
            CudaGraphs::open(generation),
            Err(ProviderError::CudaInitFailed)
        ));
    }
    #[test]
    fn classifier_is_narrow_and_never_exposes_diagnostics() {
        let cuda = ort::Error::new("CUDA failure 2: out of memory ; device=0 private");
        assert_eq!(classify_ort(&cuda, false), DecoderError::CudaOom);
        assert_eq!(classify_ort(&cuda, true), DecoderError::Cancelled);
        assert_eq!(
            classify_ort(&ort::Error::new("host out of memory"), false),
            DecoderError::GraphFailed
        );
        assert_eq!(
            classify_ort(&ort::Error::new("CUDA failure 20: out of memory"), false),
            DecoderError::GraphFailed
        );
        assert_eq!(
            classify_ort(
                &ort::Error::new_with_code(
                    ort::ErrorCode::InvalidArgument,
                    "CUDA failure 2: out of memory"
                ),
                false
            ),
            DecoderError::GraphFailed
        );
    }
}
