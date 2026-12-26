//! Strict CUDA graph execution. Construction is gated on a verified generation.
use crate::placement::{PlacementGuard, SessionKind};
use crate::tdt::{DecoderError, Graph, PredictorState, ENCODER_WIDTH, PREDICTOR_WIDTH};
use crate::ProviderError;
use libloading::Library;
use ort::{
    execution_providers::{
        cuda::CuDNNConvAlgorithmSearch, ArenaExtendStrategy, CUDAExecutionProvider,
    },
    logging::LogLevel,
    session::{builder::GraphOptimizationLevel, Session},
    tensor::TensorElementType as Ty,
    value::{Tensor, ValueType},
};
use std::{
    ffi::CStr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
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
pub(crate) fn init_core(core_path: &Path) -> Result<Library, ProviderError> {
    static INIT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    let core = preflight(core_path).inspect_err(|_| {
        diagnostic("core", "none");
    })?;
    {
        let mut initialized = INIT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .map_err(|_| ProviderError::CudaInitFailed)?;
        if let Some(existing) = initialized.as_ref() {
            if existing != core_path {
                return Err(ProviderError::CudaInitFailed);
            }
        } else {
            let path = core_path.to_str().ok_or(ProviderError::CudaInitFailed)?;
            // rc.10 moves the environment logger after passing a pointer to
            // its builder field to ORT. Never install that custom logger.
            if !ort::init_from(path).commit().map_err(|_| {
                diagnostic("environment", "none");
                ProviderError::CudaInitFailed
            })? {
                diagnostic("environment", "none");
                return Err(ProviderError::CudaInitFailed);
            }
            // No model or user input has entered ORT yet. Session-specific
            // loggers still collect placement; suppress ordinary global logs.
            ort::environment::get_environment()
                .map_err(|_| {
                    diagnostic("environment", "none");
                    ProviderError::CudaInitFailed
                })?
                .set_log_level(LogLevel::Fatal);
            *initialized = Some(core_path.to_path_buf());
        }
    }
    Ok(core)
}
fn capture_placement(
    capture: &Mutex<Option<PlacementGuard>>,
    kind: SessionKind,
    expected: &str,
    level: LogLevel,
    log_id: &str,
    location: &str,
    message: &str,
) {
    if log_id != expected || !location.contains("VerifyEachNodeIsAssignedToAnEp") {
        return;
    }
    if let Ok(mut slot) = capture.lock() {
        if let Some(guard) = slot.as_mut() {
            if matches!(kind, SessionKind::Encoder)
                && level == LogLevel::Warning
                && location == "session_state.cc:1280 VerifyEachNodeIsAssignedToAnEp"
                && message == "Some nodes were not assigned to the preferred execution providers which may or may not have an negative impact on performance. e.g. ORT explicitly assigns shape related ops to CPU to improve perf."
            { guard.advisory(); return; }
            if level != LogLevel::Verbose || !location.contains("session_state.cc:") {
                guard.record("INVALID PLACEMENT RECORD");
            } else {
                guard.record(message);
            }
        }
    }
}
#[cfg(test)]
static QUAL_DIAGNOSTICS: AtomicBool = AtomicBool::new(false);
fn diagnostic(stage: &'static str, graph: &'static str) {
    #[cfg(test)]
    if QUAL_DIAGNOSTICS.load(Ordering::Relaxed) {
        eprintln!("cuda_qualification graph={graph} stage={stage}");
    }
    #[cfg(not(test))]
    if stage != "environment_ready" {
        let component = match graph {
            "encoder" => 1,
            "decoder" => 2,
            "joiner" => 3,
            _ => 0,
        };
        crate::diagnostic(stage, component);
    }
}
fn graph_name(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Encoder => "encoder",
        SessionKind::Decoder => "decoder",
        SessionKind::Joiner => "joiner",
    }
}
fn session(path: &Path, kind: SessionKind) -> Result<Session, ProviderError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = format!("vold-asr-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let collector = Arc::new(Mutex::new(Some(PlacementGuard::new(kind))));
    let capture = collector.clone();
    let expected = id.clone();
    #[cfg(test)]
    let counts = Arc::new([
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
    ]);
    #[cfg(test)]
    let callback_counts = counts.clone();
    let logger = Box::new(
        move |level: LogLevel, _: &str, log_id: &str, location: &str, message: &str| {
            #[cfg(test)]
            {
                let increment = |i: usize| {
                    let _ =
                        callback_counts[i].try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                            Some(n.saturating_add(1).min(1_000_000))
                        });
                };
                increment(0);
                if log_id == expected && location.contains("VerifyEachNodeIsAssignedToAnEp") {
                    increment(1);
                    if level == LogLevel::Verbose {
                        increment(2);
                    }
                    if matches!(kind, SessionKind::Encoder) && level == LogLevel::Warning && location == "session_state.cc:1280 VerifyEachNodeIsAssignedToAnEp" && message == "Some nodes were not assigned to the preferred execution providers which may or may not have an negative impact on performance. e.g. ORT explicitly assigns shape related ops to CPU to improve perf." { increment(3); }
                }
            }
            capture_placement(&capture, kind, &expected, level, log_id, location, message);
        },
    );
    let builder = Session::builder()
        .and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Disable))
        .and_then(|b| b.with_log_id(&id))
        .and_then(|b| b.with_log_level(LogLevel::Verbose))
        .and_then(|b| b.with_log_verbosity(1))
        .and_then(|b| b.with_logger(logger))
        .and_then(|b| {
            if matches!(kind, SessionKind::Encoder) {
                Ok(b)
            } else {
                b.with_config_entry("session.disable_cpu_ep_fallback", "1")
            }
        })
        .map_err(|_| {
            diagnostic("session_options", graph_name(kind));
            ProviderError::CudaInitFailed
        })?;
    let builder = builder
        .with_execution_providers([CUDAExecutionProvider::default()
            .with_device_id(0)
            .with_arena_extend_strategy(ArenaExtendStrategy::SameAsRequested)
            .with_conv_algorithm_search(CuDNNConvAlgorithmSearch::Heuristic)
            .with_conv_max_workspace(false)
            .build()
            .error_on_failure()])
        .map_err(|error| {
            diagnostic("ep_registration", graph_name(kind));
            init_error(&error)
        })?;
    #[cfg(test)]
    let report_counts = || {
        if QUAL_DIAGNOSTICS.load(Ordering::Relaxed) {
            eprintln!(
                "cuda_qualification callbacks={} matched={} verbose={} advisories={}",
                counts[0].load(Ordering::Relaxed),
                counts[1].load(Ordering::Relaxed),
                counts[2].load(Ordering::Relaxed),
                counts[3].load(Ordering::Relaxed)
            );
        }
    };
    let candidate = builder.commit_from_file(path).map_err(|error| {
        #[cfg(test)]
        {
            report_counts();
            if QUAL_DIAGNOSTICS.load(Ordering::Relaxed) {
                let code: ort::sys::OrtErrorCode = error.code().into();
                eprintln!("cuda_qualification ort_status={}", code as i32);
            }
        }
        diagnostic("session_commit", graph_name(kind));
        init_error(&error)
    })?;
    let guard = collector
        .lock()
        .map_err(|_| ProviderError::CudaInitFailed)?
        .take()
        .ok_or(ProviderError::CudaInitFailed)?;
    guard.finish().map_err(|_| {
        #[cfg(test)]
        report_counts();
        diagnostic("placement_finish", graph_name(kind));
        ProviderError::CudaInitFailed
    })?;
    Ok(candidate)
}
pub(crate) fn init_error(error: &ort::Error) -> ProviderError {
    match classify_ort(error, false) {
        DecoderError::CudaOom => ProviderError::CudaOom,
        _ => ProviderError::CudaInitFailed,
    }
}
// Backend diagnostics are never logged or exposed; recognize only CUDA's explicit allocation error.
pub(crate) fn classify_ort(error: &ort::Error, cancelled: bool) -> DecoderError {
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
pub(crate) fn signature(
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
/// Sessions are released only after their pinned placement policies pass.
pub struct CudaGraphs {
    encoder: Session,
    decoder: Session,
    joiner: Session,
    _core: Library,
    _generation: VerifiedGeneration,
}
// The pinned unpadded Parakeet export reduces time by three stride-2
// convolutions. Its separate mask/length branch uses FP16 arithmetic.
// Simulate the export exactly for integer frame counts in 2..=12001.
// Division by two is exact, so apply the +1 as +2 before halving.
fn exported_length(mut x: usize) -> usize {
    fn half_integer(n: usize) -> usize {
        let step = match n {
            0..=2048 => 1,
            2049..=4096 => 2,
            4097..=8192 => 4,
            _ => 8,
        };
        let q = n / step;
        let twice = 2 * (n % step);
        (q + usize::from(twice > step || (twice == step && q % 2 == 1))) * step
    }
    for _ in 0..3 {
        x = half_integer(half_integer(half_integer(x) - 1) + 2) / 2;
    }
    x
}

// Only the mask branch consumes this scalar. Round up at the seven
// undercounting inputs so the last real position is never masked out.
// This changes neither the features nor the convolution output width.
fn mask_length(frames: usize) -> usize {
    match frames {
        2049 => 2050,
        4097..=4098 => 4099,
        8193..=8196 => 8197,
        _ => frames,
    }
}

fn valid_width(frames: usize, width: i64, reported: i64) -> bool {
    let expected = frames.div_ceil(8) as i64;
    width == expected
        && reported >= expected
        && reported == exported_length(mask_length(frames)) as i64
}
impl CudaGraphs {
    pub(crate) fn open_production(
        runtime: &crate::native::NativeRuntime,
        view: &Path,
    ) -> Result<Self, ProviderError> {
        let generation = runtime
            .generation
            .as_ref()
            .ok_or(ProviderError::CudaInitFailed)?;
        let paths = VerifiedGeneration {
            core: view.join("libonnxruntime.so.1.22.0"),
            encoder: generation
                .path("encoder.fp16.onnx")
                .inspect_err(|_| crate::diagnostic("graph_path", 1))?,
            decoder: generation
                .path("decoder.fp16.onnx")
                .inspect_err(|_| crate::diagnostic("graph_path", 2))?,
            joiner: generation
                .path("joiner.fp16.onnx")
                .inspect_err(|_| crate::diagnostic("graph_path", 3))?,
        };
        let graphs = Self::open(paths)?;
        runtime.verify_candidate()?;
        Ok(graphs)
    }
    /// Only trusted provisioning can supply the opaque generation; no public
    /// constructor exists yet. Global ORT initialization must be exclusive.
    pub fn open(generation: VerifiedGeneration) -> Result<Self, ProviderError> {
        if !generation.encoder.is_absolute()
            || !generation.decoder.is_absolute()
            || !generation.joiner.is_absolute()
        {
            return Err(ProviderError::CudaInitFailed);
        }
        let core = init_core(&generation.core)?;
        diagnostic("environment_ready", "none");
        let encoder = session(&generation.encoder, SessionKind::Encoder)?;
        let decoder = session(&generation.decoder, SessionKind::Decoder)?;
        let joiner = session(&generation.joiner, SessionKind::Joiner)?;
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
        )
        .inspect_err(|_| {
            diagnostic("signature", "encoder");
        })?;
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
        )
        .inspect_err(|_| {
            diagnostic("signature", "decoder");
        })?;
        signature(
            &joiner,
            &[
                ("encoder_outputs", Ty::Float32, &[1, 1024, 1]),
                ("decoder_outputs", Ty::Float32, &[1, 640, 1]),
            ],
            &[("outputs", Ty::Float32, &[1, 1, 1, 1030])],
        )
        .inspect_err(|_| {
            diagnostic("signature", "joiner");
        })?;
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
            "length" => Tensor::from_array(([1usize], vec![mask_length(frames) as i64])).map_err(|_| DecoderError::GraphFailed)?,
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
            || !valid_width(frames, shape[2], length[0])
            || shape[2] > 16000
            || data.iter().any(|v| !v.is_finite())
        {
            return Err(DecoderError::InvalidGraphOutput);
        }
        let width = shape[2] as usize;
        let mut frames_out = vec![[0.0; ENCODER_WIDTH]; width];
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
impl crate::pipeline::FeatureEngine for CudaGraphs {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        Ok(())
    }
    fn unload(&mut self) {}
    fn decode(
        &mut self,
        data: &[f32],
        frames: usize,
        cancel: &AtomicBool,
    ) -> Result<Vec<i32>, DecoderError> {
        self.decode_features(data, frames, cancel)
    }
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
    fn long_dictation_mask_coverage() {
        let mut changed = Vec::new();
        for n in 2usize..=12001 {
            let mask = mask_length(n);
            let width = n.div_ceil(8);
            assert_eq!(mask.div_ceil(8), width);
            assert!(
                valid_width(n, width as i64, exported_length(mask) as i64),
                "{n}"
            );
            if n != mask {
                changed.push(n);
                assert!(exported_length(n) < width);
            }
        }
        assert_eq!(changed, [2049, 4097, 4098, 8193, 8194, 8195, 8196]);
        assert!(!valid_width(2049, 257, 256));
        assert!(!valid_width(200, 25, 26));
    }
    #[test]
    fn long_dictation_encoder_width() {
        for (frames, width, reported) in [
            (2303, 288, 289),
            (2503, 313, 314),
            (2800, 350, 351),
            (8607, 1076, 1077),
            (8197, 1025, 1027),
            (12001, 1501, 1501),
        ] {
            assert!(valid_width(frames, width, reported), "{frames}");
            assert!(!valid_width(frames, width + 1, reported));
            assert!(!valid_width(frames, width, reported + 1));
        }
    }
    #[test]
    fn native_encoder_advisory_requires_exact_partition() {
        const ID: &str = "vold-asr-1";
        const LOC: &str = "session_state.cc:1268 VerifyEachNodeIsAssignedToAnEp";
        const WARN_LOC: &str = "session_state.cc:1280 VerifyEachNodeIsAssignedToAnEp";
        const WARN: &str = "Some nodes were not assigned to the preferred execution providers which may or may not have an negative impact on performance. e.g. ORT explicitly assigns shape related ops to CPU to improve perf.";
        fn replay(missing: bool, substitution: bool, warning: &str) -> bool {
            let capture = Mutex::new(Some(PlacementGuard::new(SessionKind::Encoder)));
            let send = |level, loc, msg: &str| {
                capture_placement(&capture, SessionKind::Encoder, ID, level, ID, loc, msg)
            };
            send(LogLevel::Verbose, LOC, "Node placements");
            for (provider, count) in [
                ("CPUExecutionProvider", 706),
                ("CUDAExecutionProvider", 2177),
            ] {
                send(
                    LogLevel::Verbose,
                    LOC,
                    &format!("Node(s) placed on [{provider}]. Number of nodes: {count}"),
                );
                let mut rows = include_str!("../tests/native-encoder-placement.tsv")
                    .lines()
                    .filter(|l| l.starts_with(provider));
                for (i, row) in rows.by_ref().enumerate() {
                    if missing && provider == "CUDAExecutionProvider" && i == 0 {
                        continue;
                    }
                    let cols: Vec<_> = row.split('\t').collect();
                    let name = if substitution && provider == "CUDAExecutionProvider" && i == 0 {
                        "/substituted"
                    } else {
                        cols[2]
                    };
                    send(LogLevel::Verbose, LOC, &format!("{} ({})", cols[1], name));
                }
            }
            send(LogLevel::Warning, WARN_LOC, warning);
            capture.into_inner().unwrap().unwrap().finish().is_ok()
        }
        assert!(replay(false, false, WARN));
        assert!(!replay(true, false, WARN));
        assert!(!replay(false, true, WARN));
        assert!(!replay(false, false, "unexpected warning"));
        let capture = Mutex::new(Some(PlacementGuard::new(SessionKind::Encoder)));
        capture_placement(
            &capture,
            SessionKind::Encoder,
            ID,
            LogLevel::Warning,
            ID,
            WARN_LOC,
            WARN,
        );
        assert!(capture.into_inner().unwrap().unwrap().finish().is_err());
    }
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
    #[test]
    fn registration_errors_keep_narrow_redacted_wire_codes() {
        for (error, expected) in [
            (ort::Error::new("CUDA failure 2: out of memory private"), "{\"status\":\"error\",\"utterance_id\":42,\"code\":\"CUDA_OOM\",\"message\":\"CUDA provider out of memory\"}"),
            (ort::Error::new("CUDA failure 20: out of memory private"), "{\"status\":\"error\",\"utterance_id\":42,\"code\":\"CUDA_INIT_FAILED\",\"message\":\"CUDA provider unavailable\"}"),
        ] {
            let mapped = init_error(&error);
            assert_eq!(serde_json::to_string(&mapped.response(42)).unwrap(), expected);
            struct Failing(ProviderError);
            impl crate::Adapter for Failing {
                fn warmup(&mut self) -> Result<(), ProviderError> { Err(self.0) }
                fn unload(&mut self) {}
                fn transcribe(&mut self, _: &[u8], _: &AtomicBool) -> Result<String, ProviderError> { Err(self.0) }
            }
            let (mut client, mut server) = std::os::unix::net::UnixStream::pair().unwrap();
            crate::control(&mut server, &Arc::new(Mutex::new(Failing(mapped))), crate::Control::Warmup).unwrap();
            let mut line = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(&mut client), &mut line).unwrap();
            let expected_warmup = match mapped {
                ProviderError::CudaOom => "{\"op\":\"warmup\",\"status\":\"error\",\"code\":\"CUDA_OOM\",\"message\":\"CUDA provider out of memory\"}\n",
                _ => "{\"op\":\"warmup\",\"status\":\"error\",\"code\":\"CUDA_INIT_FAILED\",\"message\":\"CUDA provider unavailable\"}\n",
            };
            assert_eq!(line, expected_warmup);
        }
    }
    /// Explicit opt-in only: reads pinned local assets and initializes CUDA.
    #[test]
    #[ignore = "requires pinned offline assets and isolated CUDA qualification environment"]
    fn local_cuda_qualification() {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        QUAL_DIAGNOSTICS.store(true, Ordering::Relaxed);
        fn checked(path: &Path, expected: &str) {
            let mut file = std::fs::File::open(path).expect("qualification asset unavailable");
            let mut h = Sha256::new();
            let mut block = [0u8; 65536];
            loop {
                let n = file
                    .read(&mut block)
                    .expect("qualification asset unreadable");
                if n == 0 {
                    break;
                }
                h.update(&block[..n]);
            }
            assert!(
                format!("{:x}", h.finalize()) == expected,
                "qualification asset digest mismatch"
            );
        }
        fn pcm_wave(path: &Path) -> Vec<u8> {
            let bytes = std::fs::read(path).expect("fixture unavailable");
            assert!(
                bytes.len() >= 44 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
                "invalid fixture"
            );
            let mut index = 12usize;
            let mut format_ok = false;
            let mut data = None;
            while index + 8 <= bytes.len() {
                let size = u32::from_le_bytes(bytes[index + 4..index + 8].try_into().expect("size"))
                    as usize;
                let start = index + 8;
                let end = start.checked_add(size).expect("invalid fixture");
                assert!(end <= bytes.len(), "invalid fixture");
                if &bytes[index..index + 4] == b"fmt " && size >= 16 {
                    let f = &bytes[start..end];
                    format_ok = u16::from_le_bytes([f[0], f[1]]) == 1
                        && u16::from_le_bytes([f[2], f[3]]) == 1
                        && u32::from_le_bytes(f[4..8].try_into().expect("rate")) == 16000
                        && u16::from_le_bytes([f[14], f[15]]) == 16;
                }
                if &bytes[index..index + 4] == b"data" {
                    data = Some(bytes[start..end].to_vec());
                }
                index = end + (size % 2);
            }
            assert!(format_ok, "fixture format mismatch");
            data.expect("fixture audio absent")
        }
        let root = std::path::PathBuf::from(
            std::env::var_os("VOLD_QUAL_ROOT").expect("VOLD_QUAL_ROOT required"),
        );
        assert!(root.is_absolute(), "qualification root must be absolute");
        let core = root.join("ort-1.22.0-gpu/libonnxruntime.so.1.22.0");
        let graphs = root.join("sherpa-a6cc4e2");
        let encoder = graphs.join("encoder.fp16.onnx");
        let decoder = graphs.join("decoder.fp16.onnx");
        let joiner = graphs.join("joiner.fp16.onnx");
        let tokens = graphs.join("tokens.txt");
        let wav = root.join("librispeech-clean-smoke/6930-75918-0000.wav");
        for (path, hash) in [
            (
                &core,
                "5ede9537894434c221de73323aa1f644967afeed6569fd570ea356a366e98ecd",
            ),
            (
                &encoder,
                "bb1cc16e8223472b36bd637e2f77725d62b9895eaf609fec6cc91183e2753e38",
            ),
            (
                &decoder,
                "45b04b71eb29dddeeb560e13a515291615bc541f8f5e9e336004956c0ce1a538",
            ),
            (
                &joiner,
                "5d9d840eff9a3f3724ebce6d84c52038ee4664a08955c5a69d277f2d9733f9b1",
            ),
            (
                &tokens,
                "ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d",
            ),
            (
                &wav,
                "7c28d5a3bea3240509f8e5f4510d53e04fa30589eb5852b099fdbf4b98e4f567",
            ),
        ] {
            checked(path, hash);
        }
        let vocabulary = crate::pipeline::Vocabulary::from_reader(
            std::fs::File::open(tokens).expect("tokens unavailable"),
        )
        .expect("invalid tokens");
        let pcm = pcm_wave(&wav);
        let flag = AtomicBool::new(false);
        let features = crate::frontend::features(&pcm, &flag).expect("frontend failed");
        let generation = VerifiedGeneration {
            core,
            encoder,
            decoder,
            joiner,
        };
        let mut graphs = CudaGraphs::open(generation)
            .unwrap_or_else(|_| panic!("CUDA placement or initialization failed"));
        let ids = graphs
            .decode_features(&features.values, features.frames, &flag)
            .expect("CUDA graph execution failed");
        let result = vocabulary.render(&ids).expect("token rendering failed");
        let normalized = result
            .chars()
            .map(|c| {
                if c.is_ascii_alphabetic() || c == '\'' {
                    c.to_ascii_uppercase()
                } else {
                    ' '
                }
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            normalized == "CONCORD RETURNED TO ITS PLACE AMIDST THE TENTS",
            "public fixture transcription mismatch"
        );
    }
}
