//! Opt-in Granite candidate; production continues to use Parakeet.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::{
    ffi::CString,
    fs::File,
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
};
use std::{os::unix::fs::OpenOptionsExt, path::Path};

struct Assets {
    graph: Vec<u8>,
    decoder: crate::granite::CtcDecoder,
    placement: Placement,
}
fn private_dir(home: &Path) -> Result<File, ()> {
    if !home.is_absolute() {
        return Err(());
    }
    let mut dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(home)
        .map_err(|_| ())?;
    for name in [".local", "share", "vold", "granite-candidate"] {
        let meta = dir.metadata().map_err(|_| ())?;
        if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(());
        }
        let name = CString::new(name).map_err(|_| ())?;
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(());
        }
        dir = unsafe { File::from_raw_fd(fd) };
    }
    let meta = dir.metadata().map_err(|_| ())?;
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o7777 != 0o700 {
        return Err(());
    }
    Ok(dir)
}
impl Assets {
    fn load(home: &Path) -> Result<Self, ()> {
        let dir = private_dir(home)?;
        let token = read_artifact(
            &dir,
            "tokenizer.json",
            1_137_492,
            crate::granite::TOKENIZER_SHA256,
        )?;
        let policy = read_artifact(
            &dir,
            "node-policy.json",
            251_514,
            "9b172e81d1b08c23f8a52033135727082353da2a029cf78abaf2419d036ec765",
        )?;
        let cert = read_artifact(
            &dir,
            "cast-certificate.json",
            16_029,
            "ab948d1be0d88a2def55c2af49ffbaaca1cd449f04dc38836c5c21f2455a3313",
        )?;
        let placement = Placement::parse(&policy, &cert)?;
        if placement.policy.len() != 3241
            || placement.cert.pairs.len() != 33
            || !placement
                .policy
                .get("vold_greedy_argmax")
                .is_some_and(|n| n.op == "ArgMax" && !n.safe_cpu)
        {
            return Err(());
        }
        let decoder = crate::granite::CtcDecoder::from_json(&token).map_err(|_| ())?;
        let graph = read_artifact(
            &dir,
            "model_greedy.onnx",
            946_798_012,
            crate::granite::GREEDY_GRAPH_SHA256,
        )?;
        Ok(Self {
            graph,
            decoder,
            placement,
        })
    }
}

fn read_artifact(dir: &File, name: &str, size: usize, hash: &str) -> Result<Vec<u8>, ()> {
    let name = CString::new(name).map_err(|_| ())?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata().map_err(|_| ())?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o7777 != 0o600
        || meta.nlink() != 1
        || meta.len() != size as u64
    {
        return Err(());
    }
    let mut data = Vec::with_capacity(size);
    file.take(size as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| ())?;
    if data.len() != size || format!("{:x}", Sha256::digest(&data)) != hash {
        return Err(());
    }
    Ok(data)
}

#[derive(Deserialize)]
struct Node {
    op: String,
    safe_cpu: bool,
}
#[derive(Deserialize)]
struct Pair {
    first: String,
    second: String,
    removal: String,
}
#[derive(Deserialize)]
struct Certificate {
    derived_graph_sha256: String,
    ort_version: String,
    pairs: Vec<Pair>,
}
const WARNING: &str = "Some nodes were not assigned to the preferred execution providers which may or may not have an negative impact on performance. e.g. ORT explicitly assigns shape related ops to CPU to improve perf.";
struct Placement {
    policy: HashMap<String, Node>,
    cert: Certificate,
    started: bool,
    failed: bool,
    remaining: usize,
    current_cpu: bool,
    headers: HashSet<String>,
    seen: HashSet<String>,
    copies: HashSet<String>,
    bytes: usize,
    advisory: bool,
}
impl Placement {
    fn parse(policy: &[u8], certificate: &[u8]) -> Result<Self, ()> {
        let policy: HashMap<String, Node> = serde_json::from_slice(policy).map_err(|_| ())?;
        let cert: Certificate = serde_json::from_slice(certificate).map_err(|_| ())?;
        if policy.is_empty()
            || policy.len() > 4000
            || cert.derived_graph_sha256 != crate::granite::GREEDY_GRAPH_SHA256
            || cert.ort_version != "1.22.0"
        {
            return Err(());
        }
        let mut names = HashSet::new();
        for pair in &cert.pairs {
            if !names.insert(&pair.first)
                || !names.insert(&pair.second)
                || pair.first == pair.second
                || !matches!(pair.removal.as_str(), "both_or_neither" | "first_only")
                || policy.get(&pair.first).map(|n| n.op.as_str()) != Some("Cast")
                || policy.get(&pair.second).map(|n| n.op.as_str()) != Some("Cast")
            {
                return Err(());
            }
        }
        Ok(Self {
            policy,
            cert,
            started: false,
            failed: false,
            remaining: 0,
            current_cpu: false,
            headers: HashSet::new(),
            seen: HashSet::new(),
            copies: HashSet::new(),
            bytes: 0,
            advisory: false,
        })
    }
    fn record(&mut self, msg: &str) {
        self.bytes = self.bytes.saturating_add(msg.len());
        if self.failed || self.advisory || self.bytes > 1_000_000 || msg.len() > 4096 {
            self.failed = true;
            return;
        }
        let msg = msg.trim();
        if msg == "Node placements" {
            if self.started {
                self.failed = true;
            }
            self.started = true;
            return;
        }
        if !self.started {
            self.failed = true;
            return;
        }
        if msg == WARNING {
            if self.remaining != 0 || self.headers.len() != 2 {
                self.failed = true;
            } else {
                self.advisory = true;
            }
            return;
        }
        if let Some(rest) = msg.strip_prefix("Node(s) placed on [") {
            let Some((ep, count)) = rest.split_once("]. Number of nodes: ") else {
                self.failed = true;
                return;
            };
            let Ok(n) = count.parse::<usize>() else {
                self.failed = true;
                return;
            };
            if self.remaining != 0
                || !matches!(ep, "CPUExecutionProvider" | "CUDAExecutionProvider")
                || n == 0
                || n > 5000
                || !self.headers.insert(ep.to_owned())
            {
                self.failed = true;
                return;
            }
            self.current_cpu = ep == "CPUExecutionProvider";
            self.remaining = n;
            return;
        }
        if self.remaining == 0 {
            self.failed = true;
            return;
        }
        let Some((op, name)) = msg.split_once(" (") else {
            self.failed = true;
            return;
        };
        let Some(name) = name.strip_suffix(')') else {
            self.failed = true;
            return;
        };
        if op.is_empty()
            || name.is_empty()
            || !op.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || name.contains(['\n', '\r', '\t', '(', ')'])
            || !self.seen.insert(name.to_owned())
        {
            self.failed = true;
            return;
        }
        if let Some(node) = self.policy.get(name) {
            if node.op != op || (self.current_cpu && !node.safe_cpu) {
                self.failed = true;
                return;
            }
        } else {
            let suffix = name.strip_prefix("Memcpy_token_");
            let copy_name = name == "Memcpy"
                || suffix.is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()));
            if self.current_cpu || !matches!(op, "MemcpyFromHost" | "MemcpyToHost") || !copy_name {
                self.failed = true;
                return;
            }
            self.copies.insert(name.to_owned());
        }
        self.remaining -= 1;
    }
    fn finish(self) -> Result<(), ()> {
        if self.failed
            || !self.started
            || self.remaining != 0
            || !self.headers.contains("CUDAExecutionProvider")
        {
            return Err(());
        }
        let missing: HashSet<&str> = self
            .policy
            .keys()
            .filter(|n| !self.seen.contains(*n))
            .map(String::as_str)
            .collect();
        let mut allowed = HashSet::new();
        for pair in &self.cert.pairs {
            let a = missing.contains(pair.first.as_str());
            let b = missing.contains(pair.second.as_str());
            match pair.removal.as_str() {
                "both_or_neither" if a == b => {
                    if a {
                        allowed.insert(pair.first.as_str());
                        allowed.insert(pair.second.as_str());
                    }
                }
                "first_only" if !b => {
                    if a {
                        allowed.insert(pair.first.as_str());
                    }
                }
                _ => return Err(()),
            }
        }
        if missing
            .iter()
            .any(|n| self.policy[*n].op != "Constant" && !allowed.contains(n))
        {
            return Err(());
        }
        Ok(())
    }
}

use crate::{tdt::DecoderError, Adapter, ProviderError};
use ort::{
    execution_providers::{
        cuda::CuDNNConvAlgorithmSearch, ArenaExtendStrategy, CUDAExecutionProvider,
    },
    logging::LogLevel,
    session::{builder::GraphOptimizationLevel, Session},
    tensor::TensorElementType as Ty,
    value::Tensor,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

struct Engine {
    session: Session,
    decoder: crate::granite::CtcDecoder,
    _core: libloading::Library,
}
fn open_session(graph: &[u8], placement: Placement) -> Result<Session, ProviderError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = format!("vold-granite-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let state = Arc::new(Mutex::new(Some(placement)));
    let captured = state.clone();
    let expected = id.clone();
    let logger = Box::new(
        move |level: LogLevel, _: &str, log_id: &str, location: &str, msg: &str| {
            if log_id != expected || !location.contains("VerifyEachNodeIsAssignedToAnEp") {
                return;
            }
            if let Ok(mut guard) = captured.lock() {
                if let Some(p) = guard.as_mut() {
                    if (level == LogLevel::Verbose && location.contains("session_state.cc:"))
                        || (level == LogLevel::Warning
                            && location == "session_state.cc:1280 VerifyEachNodeIsAssignedToAnEp"
                            && msg == WARNING)
                    {
                        p.record(msg);
                    } else {
                        p.record("INVALID");
                    }
                }
            }
        },
    );
    let builder = Session::builder()
        .and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Disable))
        .and_then(|b| b.with_log_id(&id))
        .and_then(|b| b.with_log_level(LogLevel::Verbose))
        .and_then(|b| b.with_log_verbosity(1))
        .and_then(|b| b.with_logger(logger))
        .map_err(|_| ProviderError::CudaInitFailed)?;
    let builder = builder
        .with_execution_providers([CUDAExecutionProvider::default()
            .with_device_id(0)
            .with_arena_extend_strategy(ArenaExtendStrategy::SameAsRequested)
            .with_conv_algorithm_search(CuDNNConvAlgorithmSearch::Heuristic)
            .with_conv_max_workspace(false)
            .build()
            .error_on_failure()])
        .map_err(|e| crate::cuda::init_error(&e))?;
    let session = builder.commit_from_memory(graph).map_err(|e| {
        crate::diagnostic("granite_session", 0);
        crate::cuda::init_error(&e)
    })?;
    let p = state
        .lock()
        .map_err(|_| ProviderError::CudaInitFailed)?
        .take()
        .ok_or(ProviderError::CudaInitFailed)?;
    p.finish().map_err(|_| ProviderError::CudaInitFailed)?;
    crate::cuda::signature(
        &session,
        &[("input_features", Ty::Float32, &[1, -1, 320])],
        &[("greedy_token_ids", Ty::Int64, &[1, -1])],
    )?;
    Ok(session)
}
trait Greedy {
    fn run(
        &mut self,
        features: crate::granite::Features,
        cancel: &AtomicBool,
    ) -> Result<Vec<i64>, DecoderError>;
}
fn checked_ids(shape: &[i64], ids: &[i64], frames: usize) -> Result<Vec<i64>, DecoderError> {
    if !(4..=6000).contains(&frames)
        || shape != [1, (frames / 4) as i64]
        || ids.len() != frames / 4
        || ids.iter().any(|&x| !(0..16384).contains(&x))
    {
        return Err(DecoderError::InvalidGraphOutput);
    }
    Ok(ids.to_vec())
}
impl Greedy for Session {
    fn run(
        &mut self,
        features: crate::granite::Features,
        cancel: &AtomicBool,
    ) -> Result<Vec<i64>, DecoderError> {
        if cancel.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        let frames = features.frames;
        let input = Tensor::from_array(([1usize, frames, 320], features.values))
            .map_err(|_| DecoderError::GraphFailed)?;
        let outputs = self
            .run(ort::inputs!["input_features"=>input])
            .map_err(|e| crate::cuda::classify_ort(&e, cancel.load(Ordering::Acquire)))?;
        if cancel.load(Ordering::Acquire) {
            return Err(DecoderError::Cancelled);
        }
        let (shape, ids) = outputs
            .get("greedy_token_ids")
            .ok_or(DecoderError::InvalidGraphOutput)?
            .try_extract_tensor::<i64>()
            .map_err(|_| DecoderError::InvalidGraphOutput)?;
        checked_ids(shape.as_ref(), ids, frames)
    }
}
fn transcribe<E: Greedy>(
    engine: &mut E,
    decoder: &crate::granite::CtcDecoder,
    pcm: &[u8],
    cancel: &AtomicBool,
) -> Result<String, DecoderError> {
    let features = crate::granite::features(pcm, cancel)?;
    let ids = engine.run(features, cancel)?;
    if cancel.load(Ordering::Acquire) {
        return Err(DecoderError::Cancelled);
    }
    decoder.decode(&ids)
}
/// Separate opt-in adapter. The regular production entry point never constructs it.
pub struct Candidate {
    home: PathBuf,
    view: PathBuf,
    engine: Option<Engine>,
}
impl Candidate {
    pub fn new(home: PathBuf, view: PathBuf) -> Result<Self, ProviderError> {
        crate::validate_launch().map_err(|_| ProviderError::CudaInitFailed)?;
        if std::env::var_os("HOME").as_deref() != Some(home.as_os_str())
            || std::env::var_os("VOLD_ASR_LAUNCH_DIR")
                .map(PathBuf::from)
                .map(|p| p.join("loader/lib"))
                != Some(view.clone())
        {
            return Err(ProviderError::CudaInitFailed);
        }
        Ok(Self {
            home,
            view,
            engine: None,
        })
    }
    fn ready(&mut self) -> Result<&mut Engine, ProviderError> {
        if self.engine.is_none() {
            let assets = Assets::load(&self.home).map_err(|_| ProviderError::CudaInitFailed)?;
            let runtime = crate::native::granite_runtime(&self.home, &self.view)?;
            let core = crate::cuda::init_core(&self.view.join("libonnxruntime.so.1.22.0"))?;
            let session = open_session(&assets.graph, assets.placement)?;
            runtime.verify_candidate()?;
            self.engine = Some(Engine {
                session,
                decoder: assets.decoder,
                _core: core,
            });
        }
        crate::native::granite_runtime(&self.home, &self.view)?.verify_candidate()?;
        self.engine.as_mut().ok_or(ProviderError::CudaInitFailed)
    }
}
impl Adapter for Candidate {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        self.ready().map(|_| ())
    }
    fn unload(&mut self) {
        self.engine = None;
    }
    fn transcribe(&mut self, pcm: &[u8], cancel: &AtomicBool) -> Result<String, ProviderError> {
        if cancel.load(Ordering::Acquire) {
            return Err(ProviderError::Cancelled);
        }
        let engine = self.ready()?;
        let result = transcribe(&mut engine.session, &engine.decoder, pcm, cancel)
            .map_err(ProviderError::from);
        crate::native::granite_runtime(&self.home, &self.view)?.verify_candidate()?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_shape_and_ids_fail_closed() {
        assert_eq!(checked_ids(&[1, 2], &[0, 16383], 8).unwrap(), [0, 16383]);
        for (shape, ids, frames) in [
            (&[1, 1][..], &[0][..], 8),
            (&[1, 2], &[0, -1], 8),
            (&[1, 2], &[0, 16384], 8),
            (&[1, 0], &[][..], 3),
        ] {
            assert!(checked_ids(shape, ids, frames).is_err());
        }
    }
    #[test]
    fn certified_cast_omissions_are_atomic_and_unknowns_fail() {
        let policy = r#"{"x":{"op":"Cast","safe_cpu":false},"y":{"op":"Cast","safe_cpu":false},"m":{"op":"MatMul","safe_cpu":false}}"#;
        let cert = r#"{"derived_graph_sha256":"9e222ccabec03874c35dc94eb4d56da0178214983114f7d932490d49e2101ae2","ort_version":"1.22.0","pairs":[{"first":"x","second":"y","removal":"both_or_neither"}]}"#;
        let check = |rows: &[&str]| {
            let mut p = Placement::parse(policy.as_bytes(), cert.as_bytes()).unwrap();
            for r in rows {
                p.record(r);
            }
            p.finish().is_ok()
        };
        assert!(check(&[
            "Node placements",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 1",
            "MatMul (m)"
        ]));
        assert!(!check(&[
            "Node placements",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 2",
            "MatMul (m)",
            "Cast (x)"
        ]));
        assert!(!check(&[
            "Node placements",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 2",
            "MatMul (m)",
            "MatMul (m)"
        ]));
        assert!(!check(&[
            "Node placements",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 2",
            "MatMul (m)",
            "Cast (unknown)"
        ]));
    }
    #[test]
    fn mock_transcription_respects_ctc_and_cancellation() {
        struct Mock {
            called: bool,
        }
        impl Greedy for Mock {
            fn run(
                &mut self,
                f: crate::granite::Features,
                _: &AtomicBool,
            ) -> Result<Vec<i64>, DecoderError> {
                self.called = true;
                assert_eq!(f.frames, 4);
                Ok(vec![1, 1, 0, 1])
            }
        }
        let mut v = serde_json::Map::new();
        v.insert("<|blank|>".into(), 0.into());
        v.insert("a".into(), 1.into());
        for i in 2..16384 {
            v.insert(format!("piece{i}"), i.into());
        }
        let json = serde_json::json!({"model":{"vocab":v},"decoder":{"type":"ByteLevel"}});
        let decoder =
            crate::granite::CtcDecoder::parse_test(&serde_json::to_vec(&json).unwrap()).unwrap();
        let cancel = AtomicBool::new(false);
        let mut mock = Mock { called: false };
        assert_eq!(
            transcribe(&mut mock, &decoder, &[0; 2240], &cancel).unwrap(),
            "aa"
        );
        assert!(mock.called);
        cancel.store(true, Ordering::Release);
        mock.called = false;
        assert!(matches!(
            transcribe(&mut mock, &decoder, &[0; 2240], &cancel),
            Err(DecoderError::Cancelled)
        ));
        assert!(!mock.called);
    }
    #[test]
    fn artifacts_reject_wrong_size_hash_mode_and_symlink() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = std::env::temp_dir().join(format!("granite-artifact-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = root.join("a");
        std::fs::write(&file, b"abc").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let dir = std::fs::File::open(&root).unwrap();
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(read_artifact(&dir, "a", 3, h).unwrap(), b"abc");
        assert!(read_artifact(&dir, "a", 2, h).is_err());
        assert!(read_artifact(&dir, "a", 3, "wrong").is_err());
        let owned = read_artifact(&dir, "a", 3, h).unwrap();
        std::fs::write(&file, b"xyz").unwrap();
        assert_eq!(owned, b"abc");
        assert!(read_artifact(&dir, "a", 3, h).is_err());
        std::fs::write(&file, b"abc").unwrap();
        let hard = root.join("hard");
        std::fs::hard_link(&file, &hard).unwrap();
        assert!(read_artifact(&dir, "a", 3, h).is_err());
        std::fs::remove_file(hard).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_artifact(&dir, "a", 3, h).is_err());
        std::fs::remove_file(&file).unwrap();
        symlink("/dev/null", &file).unwrap();
        assert!(read_artifact(&dir, "a", 3, h).is_err());
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(&root).unwrap();
    }
    #[test]
    fn private_directory_rejects_symlinks_and_writable_parents() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = std::env::temp_dir().join(format!("granite-home-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut p = root.clone();
        for c in [".local", "share", "vold", "granite-candidate"] {
            p.push(c);
            std::fs::create_dir(&p).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(private_dir(&root).is_ok());
        std::fs::set_permissions(root.join(".local"), std::fs::Permissions::from_mode(0o777))
            .unwrap();
        assert!(private_dir(&root).is_err());
        std::fs::set_permissions(root.join(".local"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        std::fs::remove_dir(&p).unwrap();
        symlink("/tmp", &p).unwrap();
        assert!(private_dir(&root).is_err());
        std::fs::remove_file(p).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn placement_fails_closed_on_unsafe_missing_and_unknown_nodes() {
        let policy = r#"{"learned":{"op":"MatMul","safe_cpu":false},"shape":{"op":"Shape","safe_cpu":true}}"#;
        let cert = r#"{"derived_graph_sha256":"9e222ccabec03874c35dc94eb4d56da0178214983114f7d932490d49e2101ae2","ort_version":"1.22.0","pairs":[]}"#;
        let make = || Placement::parse(policy.as_bytes(), cert.as_bytes()).unwrap();
        let accept = |rows: &[&str]| {
            let mut p = make();
            for r in rows {
                p.record(r);
            }
            p.finish().is_ok()
        };
        assert!(accept(&[
            "Node placements",
            "Node(s) placed on [CPUExecutionProvider]. Number of nodes: 1",
            "Shape (shape)",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 1",
            "MatMul (learned)"
        ]));
        assert!(!accept(&[
            "Node placements",
            "Node(s) placed on [CPUExecutionProvider]. Number of nodes: 1",
            "MatMul (learned)",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 1",
            "Shape (shape)"
        ]));
        assert!(!accept(&[
            "Node placements",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 1",
            "MatMul (learned)"
        ]));
        assert!(!accept(&[
            "Node placements",
            "Node(s) placed on [CUDAExecutionProvider]. Number of nodes: 2",
            "MatMul (learned)",
            "Shape (unknown)"
        ]));
    }
}
