//! Lazy production adapter; generation and native libraries remain process-scoped.
use crate::{
    cuda::CudaGraphs,
    pipeline::{Pipeline, Vocabulary},
    Adapter, ProviderError,
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

pub struct Production {
    home: PathBuf,
    view: PathBuf,
    pipeline: Option<Pipeline<CudaGraphs>>,
}
impl Production {
    pub fn new(home: PathBuf, view: PathBuf) -> Result<Self, ProviderError> {
        crate::validate_launch().map_err(|_| ProviderError::CudaInitFailed)?;
        let expected_home = std::env::var_os("HOME").ok_or(ProviderError::CudaInitFailed)?;
        let launch =
            std::env::var_os("VOLD_ASR_LAUNCH_DIR").ok_or(ProviderError::CudaInitFailed)?;
        if home.as_os_str() != expected_home || view != PathBuf::from(launch).join("loader/lib") {
            return Err(ProviderError::CudaInitFailed);
        }
        Ok(Self {
            home,
            view,
            pipeline: None,
        })
    }
    fn ready(&mut self) -> Result<&mut Pipeline<CudaGraphs>, ProviderError> {
        let runtime = crate::native::runtime(&self.home, &self.view)?;
        if self.pipeline.is_none() {
            let generation = runtime
                .generation
                .as_ref()
                .ok_or(ProviderError::CudaInitFailed)?;
            let tokens = generation
                .open("tokens.txt")
                .inspect_err(|_| crate::diagnostic("tokens_open", 0))?;
            let vocabulary = Vocabulary::from_reader(tokens).map_err(|_| {
                crate::diagnostic("tokens_parse", 0);
                ProviderError::CudaInitFailed
            })?;
            let graphs = CudaGraphs::open_production(runtime, &self.view)?;
            runtime.verify_candidate()?;
            self.pipeline = Some(Pipeline::new(graphs, vocabulary));
        }
        runtime.verify_candidate()?;
        self.pipeline.as_mut().ok_or(ProviderError::CudaInitFailed)
    }
}
impl Adapter for Production {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        self.ready()?.warmup()
    }
    fn unload(&mut self) {
        self.pipeline = None;
    }
    fn transcribe(&mut self, pcm: &[u8], cancel: &AtomicBool) -> Result<String, ProviderError> {
        if cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Cancelled);
        }
        let result = self.ready()?.transcribe(pcm, cancel);
        let runtime = crate::native::runtime(&self.home, &self.view)?;
        runtime.verify_candidate()?;
        result
    }
}
