//! Private ASR transport. Provider implementations must cooperate with cancellation.
pub mod cuda;
pub mod frontend;
pub mod generation;
pub mod granite;
#[cfg(feature = "granite-candidate")]
pub mod granite_candidate;
mod native;
pub mod pipeline;
pub mod placement;
pub mod production;
pub mod tdt;
use std::collections::VecDeque;
use std::ffi::{CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::Instant;
use vold_contract::{AsrRequest, AsrResponse};

const MAX_FRAME: usize = 8192;
// Capture defaults to 120 seconds at 16 kHz, mono signed 16-bit PCM.
const MAX_PCM: u64 = 120 * 16_000 * 2;
const MAX_TEXT: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderError {
    CudaInitFailed,
    CudaOom,
    Cancelled,
    PcmRead,
    InvalidInput,
    InvalidOutput,
    Graph,
    Failed,
}
impl ProviderError {
    fn details(self) -> (&'static str, &'static str) {
        match self {
            Self::CudaInitFailed => ("CUDA_INIT_FAILED", "CUDA provider unavailable"),
            Self::CudaOom => ("CUDA_OOM", "CUDA provider out of memory"),
            Self::Cancelled => ("ASR_FAILED", "ASR request cancelled"),
            Self::PcmRead => ("PCM_READ_FAILED", "Could not read audio"),
            Self::InvalidInput => ("INVALID_AUDIO", "Invalid audio features"),
            Self::InvalidOutput => ("INVALID_GRAPH_OUTPUT", "Invalid model output"),
            Self::Graph => ("GRAPH_FAILED", "Model execution failed"),
            Self::Failed => ("ASR_FAILED", "ASR provider failed"),
        }
    }
    fn response(self, utterance_id: u64) -> AsrResponse {
        let (code, message) = self.details();
        AsrResponse::Error {
            utterance_id,
            code: code.into(),
            message: message.into(),
        }
    }
}
/// Additive worker-local lifecycle response. Shared contract adoption belongs to #7.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlResponse {
    Warmup {
        #[serde(flatten)]
        result: WarmupResult,
    },
    Unload {
        status: UnloadStatus,
    },
}
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WarmupResult {
    Ready,
    Error { code: String, message: String },
}
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnloadStatus {
    Ok,
}
#[derive(Clone, Copy)]
enum Control {
    Warmup,
    Unload,
}
fn control<A: Adapter>(
    stream: &mut UnixStream,
    adapter: &Arc<Mutex<A>>,
    op: Control,
) -> io::Result<()> {
    let mut provider = adapter
        .lock()
        .map_err(|_| io::Error::other("provider lock failed"))?;
    let response = match op {
        Control::Warmup => ControlResponse::Warmup {
            result: match provider.warmup() {
                Ok(()) => WarmupResult::Ready,
                Err(error) => {
                    let (code, message) = error.details();
                    WarmupResult::Error {
                        code: code.into(),
                        message: message.into(),
                    }
                }
            },
        },
        Control::Unload => {
            provider.unload();
            ControlResponse::Unload {
                status: UnloadStatus::Ok,
            }
        }
    };
    send(stream, &response)
}
impl From<tdt::DecoderError> for ProviderError {
    fn from(error: tdt::DecoderError) -> Self {
        match error {
            tdt::DecoderError::Cancelled => Self::Cancelled,
            tdt::DecoderError::CudaOom => Self::CudaOom,
            tdt::DecoderError::InvalidInput => Self::InvalidInput,
            tdt::DecoderError::InvalidGraphOutput => Self::InvalidOutput,
            tdt::DecoderError::GraphFailed => Self::Graph,
        }
    }
}
pub trait Adapter: Send + 'static {
    fn warmup(&mut self) -> Result<(), ProviderError>;
    fn unload(&mut self);
    fn transcribe(&mut self, pcm: &[u8], cancelled: &AtomicBool) -> Result<String, ProviderError>;
}
pub struct Unavailable;
impl Adapter for Unavailable {
    fn warmup(&mut self) -> Result<(), ProviderError> {
        Err(ProviderError::CudaInitFailed)
    }
    fn unload(&mut self) {}
    fn transcribe(&mut self, _: &[u8], _: &AtomicBool) -> Result<String, ProviderError> {
        Err(ProviderError::CudaInitFailed)
    }
}
// Only fixed stage labels and bounded numeric identifiers may reach diagnostics.
pub(crate) fn diagnostic(stage: &'static str, component: usize) {
    eprintln!("vold-asr-diagnostic stage={stage} component={component}");
}
fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe private runtime object",
    )
}
fn check(file: &File, dir: bool, mode: u32) -> io::Result<()> {
    let m = file.metadata()?;
    if (if dir {
        !m.is_dir()
    } else {
        !m.is_file() || m.nlink() != 1
    }) || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o7777 != mode
    {
        return Err(denied());
    }
    Ok(())
}
fn child(parent: &File, name: &OsStr, flags: i32) -> io::Result<File> {
    let name = CString::new(name.as_bytes()).map_err(|_| denied())?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn runtime_dirs(root: &Path) -> io::Result<(File, File)> {
    if !root.is_absolute() {
        return Err(denied());
    }
    let mut base = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")?;
    for component in root.components() {
        match component {
            std::path::Component::RootDir => (),
            std::path::Component::Normal(name) => {
                base = child(&base, name, libc::O_RDONLY | libc::O_DIRECTORY)?
            }
            _ => return Err(denied()),
        }
    }
    check(&base, true, 0o700)?;
    let vold = child(
        &base,
        OsStr::new("vold"),
        libc::O_RDONLY | libc::O_DIRECTORY,
    )?;
    check(&vold, true, 0o700)?;
    let tmp = child(&vold, OsStr::new("tmp"), libc::O_RDONLY | libc::O_DIRECTORY)?;
    check(&tmp, true, 0o700)?;
    Ok((vold, tmp))
}
/// Validate the launch layout supplied by a trusted parent before accepting requests.
/// This cannot undo loader actions that occurred before the worker entered `main`.
pub fn validate_launch() -> io::Result<()> {
    for (key, _) in std::env::vars_os() {
        if !matches!(
            key.to_str(),
            Some("HOME" | "XDG_RUNTIME_DIR" | "VOLD_ASR_LAUNCH_DIR" | "LD_LIBRARY_PATH")
        ) {
            return Err(denied());
        }
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(denied)?;
    let home = std::env::var_os("HOME").ok_or_else(denied)?;
    let launch = std::env::var_os("VOLD_ASR_LAUNCH_DIR").ok_or_else(denied)?;
    let runtime = Path::new(&runtime);
    let launch = Path::new(&launch);
    if !Path::new(&home).is_absolute()
        || !launch.is_absolute()
        || launch
            .as_os_str()
            .as_bytes()
            .iter()
            .any(|b| matches!(b, b':' | b';' | b'$'))
    {
        return Err(denied());
    }
    let name = launch.file_name().ok_or_else(denied)?;
    if launch.parent() != Some(runtime.join("vold").as_path()) || name == OsStr::new("tmp") {
        return Err(denied());
    }
    let (vold, _) = runtime_dirs(runtime)?;
    let tree = child(&vold, name, libc::O_RDONLY | libc::O_DIRECTORY)?;
    check(&tree, true, 0o700)?;
    let loader = child(
        &tree,
        OsStr::new("loader"),
        libc::O_RDONLY | libc::O_DIRECTORY,
    )?;
    let cwd = child(&tree, OsStr::new("cwd"), libc::O_RDONLY | libc::O_DIRECTORY)?;
    check(&loader, true, 0o700)?;
    check(&cwd, true, 0o700)?;
    let lib = child(
        &loader,
        OsStr::new("lib"),
        libc::O_RDONLY | libc::O_DIRECTORY,
    )?;
    check(&lib, true, 0o700)?;
    fn entries(dir: &File) -> io::Result<Vec<std::ffi::OsString>> {
        let mut names = std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    }
    if entries(&tree)? != [OsStr::new("cwd"), OsStr::new("loader")]
        || entries(&loader)? != [OsStr::new("lib")]
        || !entries(&lib)?.is_empty()
        || !entries(&cwd)?.is_empty()
        || std::env::var_os("LD_LIBRARY_PATH").as_deref()
            != Some(launch.join("loader/lib").as_os_str())
    {
        return Err(denied());
    }
    let current = File::open(".")?.metadata()?;
    let expected = cwd.metadata()?;
    if current.dev() != expected.dev() || current.ino() != expected.ino() {
        return Err(denied());
    }
    Ok(())
}
// Capture registers device, inode and an xattr nonce in a private 32-byte record.
fn verify_pcm(vold: &File, tmp: &File, file: &File, id: u64) -> io::Result<()> {
    check(file, false, 0o600)?;
    let records = child(
        vold,
        OsStr::new("pcm-records"),
        libc::O_RDONLY | libc::O_DIRECTORY,
    )?;
    check(&records, true, 0o700)?;
    let record_name = format!("{id}.rec");
    let mut record = child(
        &records,
        OsStr::new(&record_name),
        libc::O_RDONLY | libc::O_NONBLOCK,
    )?;
    check(&record, false, 0o600)?;
    let mut proof = [0u8; 32];
    record.read_exact(&mut proof)?;
    let mut extra = [0u8; 1];
    if record.read(&mut extra)? != 0 {
        return Err(denied());
    }
    let meta = file.metadata()?;
    let mut nonce = [0u8; 16];
    let count = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            c"user.vold.pcm".as_ptr(),
            nonce.as_mut_ptr().cast(),
            nonce.len(),
        )
    };
    if count != 16
        || proof[..8] != meta.dev().to_le_bytes()
        || proof[8..16] != meta.ino().to_le_bytes()
        || proof[16..32] != nonce
    {
        return Err(denied());
    }
    let named = child(
        tmp,
        OsStr::new(&format!("{id}.pcm")),
        libc::O_RDONLY | libc::O_NONBLOCK,
    )?;
    check(&named, false, 0o600)?;
    let named_meta = named.metadata()?;
    let named_record = child(
        &records,
        OsStr::new(&record_name),
        libc::O_RDONLY | libc::O_NONBLOCK,
    )?;
    check(&named_record, false, 0o600)?;
    let record_meta = record.metadata()?;
    let named_record_meta = named_record.metadata()?;
    if (meta.dev(), meta.ino()) != (named_meta.dev(), named_meta.ino())
        || (record_meta.dev(), record_meta.ino())
            != (named_record_meta.dev(), named_record_meta.ino())
    {
        return Err(denied());
    }
    Ok(())
}
fn read_pcm(root: &Path, id: u64, path: &str) -> io::Result<Vec<u8>> {
    let expected = root.join("vold/tmp").join(format!("{id}.pcm"));
    if Path::new(path) != expected {
        return Err(denied());
    }
    let (vold, tmp) = runtime_dirs(root)?;
    let mut file = child(
        &tmp,
        OsStr::new(&format!("{id}.pcm")),
        libc::O_RDONLY | libc::O_NONBLOCK,
    )?;
    verify_pcm(&vold, &tmp, &file, id)?;
    let len = file.metadata()?.len();
    if len == 0 || len > MAX_PCM || len % 2 != 0 {
        return Err(denied());
    }
    let mut data = Vec::with_capacity(len as usize);
    if let Err(error) = std::io::Read::by_ref(&mut file)
        .take(MAX_PCM + 1)
        .read_to_end(&mut data)
    {
        data.fill(0);
        return Err(error);
    }
    if data.len() as u64 != len || verify_pcm(&vold, &tmp, &file, id).is_err() {
        data.fill(0);
        return Err(denied());
    }
    Ok(data)
}
fn frame(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "incomplete frame",
                ))
            };
        }
        let n = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |i| i + 1);
        if bytes.len() + n > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "frame too large",
            ));
        }
        let done = available[n - 1] == b'\n';
        bytes.extend_from_slice(&available[..n]);
        reader.consume(n);
        if done {
            return Ok(Some(bytes));
        }
    }
}
enum Event {
    Request(AsrRequest),
    Closed,
    Done(u64, Result<String, ProviderError>, u64),
}
enum Deferred {
    Control(Control),
    Transcribe {
        id: u64,
        path: String,
        cancelled: bool,
    },
}
fn start_request<A: Adapter>(
    id: u64,
    path: String,
    root: std::path::PathBuf,
    adapter: Arc<Mutex<A>>,
    tx: mpsc::SyncSender<Event>,
) -> (u64, Arc<AtomicBool>, bool) {
    let flag = Arc::new(AtomicBool::new(false));
    let worker_flag = flag.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        let result = match read_pcm(&root, id, &path) {
            Ok(mut pcm) => {
                let result = match adapter.lock() {
                    Ok(mut provider) => provider.transcribe(&pcm, &worker_flag),
                    Err(_) => Err(ProviderError::Failed),
                };
                pcm.fill(0);
                result
            }
            Err(_) => Err(ProviderError::PcmRead),
        };
        let _ = tx.send(Event::Done(
            id,
            result,
            started.elapsed().as_millis() as u64,
        ));
    });
    (id, flag, false)
}
fn peer_closed(stream: &UnixStream) -> bool {
    let mut byte = 0u8;
    loop {
        let result = unsafe {
            libc::recv(
                stream.as_raw_fd(),
                (&mut byte as *mut u8).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        if result >= 0 {
            return result == 0;
        }
        match io::Error::last_os_error().kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return false,
            _ => return true,
        }
    }
}
fn send(stream: &mut UnixStream, response: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *stream, response).map_err(io::Error::other)?;
    stream.write_all(b"\n")
}
/// Serves a single daemon connection, with one active request and correlated cancellation.
pub fn serve_connection<A: Adapter>(
    mut stream: UnixStream,
    root: &Path,
    adapter: Arc<Mutex<A>>,
) -> io::Result<()> {
    runtime_dirs(root)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let (tx, rx) = mpsc::sync_channel(16);
    let input = tx.clone();
    std::thread::spawn(move || loop {
        match frame(&mut reader).and_then(|f| {
            f.map(|b| serde_json::from_slice(&b).map_err(io::Error::other))
                .transpose()
        }) {
            Ok(Some(request)) => {
                if input.send(Event::Request(request)).is_err() {
                    break;
                }
            }
            _ => {
                let _ = input.send(Event::Closed);
                break;
            }
        }
    });
    let mut active: Option<(u64, Arc<AtomicBool>, bool)> = None;
    let mut deferred = VecDeque::new();
    let root = root.to_owned();
    while let Ok(event) = rx.recv() {
        match event {
            Event::Closed => {
                if let Some((_, flag, _)) = &active {
                    flag.store(true, Ordering::SeqCst);
                }
                break;
            }
            Event::Request(AsrRequest::Transcribe {
                utterance_id,
                pcm_path,
            }) => {
                if active.as_ref().is_some_and(|(id, _, _)| *id == utterance_id)
                    || deferred.iter().any(|entry| matches!(entry, Deferred::Transcribe { id, .. } if *id == utterance_id))
                {
                    if let Some((_, flag, _)) = &active { flag.store(true, Ordering::SeqCst); }
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "duplicate active request"));
                }
                if let Some((_, _, cancelled)) = &active {
                    let pending = deferred
                        .iter()
                        .any(|entry| matches!(entry, Deferred::Transcribe { .. }));
                    if *cancelled && !pending && deferred.len() < 16 {
                        deferred.push_back(Deferred::Transcribe {
                            id: utterance_id,
                            path: pcm_path,
                            cancelled: false,
                        });
                    } else {
                        send(
                            &mut stream,
                            &AsrResponse::Error {
                                utterance_id,
                                code: "BUSY".into(),
                                message: "ASR worker busy".into(),
                            },
                        )?;
                    }
                    continue;
                }
                active = Some(start_request(
                    utterance_id,
                    pcm_path,
                    root.clone(),
                    adapter.clone(),
                    tx.clone(),
                ));
            }
            Event::Request(AsrRequest::Cancel { utterance_id }) => {
                if let Some((id, flag, replied)) = &mut active {
                    if *id == utterance_id && !*replied {
                        flag.store(true, Ordering::SeqCst);
                        *replied = true;
                    }
                }
                for entry in &mut deferred {
                    if let Deferred::Transcribe { id, cancelled, .. } = entry {
                        if *id == utterance_id {
                            *cancelled = true;
                        }
                    }
                }
            }
            Event::Request(AsrRequest::Warmup {}) | Event::Request(AsrRequest::Unload {}) => {
                let op = match event {
                    Event::Request(AsrRequest::Warmup {}) => Control::Warmup,
                    _ => Control::Unload,
                };
                if active.is_some() {
                    if deferred.len() >= 16 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "too many controls",
                        ));
                    }
                    deferred.push_back(Deferred::Control(op));
                } else {
                    control(&mut stream, &adapter, op)?;
                }
            }
            Event::Done(id, result, latency_ms) => {
                if let Some((active_id, _, replied)) = active.take() {
                    if active_id != id {
                        return Err(io::Error::other("worker correlation failure"));
                    }
                    {
                        let response = if replied {
                            AsrResponse::Cancelled { utterance_id: id }
                        } else {
                            match result {
                                Ok(text) if text.len() <= MAX_TEXT => AsrResponse::Ok {
                                    utterance_id: id,
                                    text,
                                    latency_ms,
                                },
                                Ok(_) => ProviderError::Failed.response(id),
                                Err(e) => e.response(id),
                            }
                        };
                        send(&mut stream, &response)?;
                    }
                    while let Some(entry) = deferred.pop_front() {
                        match entry {
                            Deferred::Control(op) => control(&mut stream, &adapter, op)?,
                            Deferred::Transcribe {
                                id,
                                path,
                                cancelled: true,
                            } => {
                                let _ = path;
                                send(&mut stream, &AsrResponse::Cancelled { utterance_id: id })?;
                            }
                            Deferred::Transcribe {
                                id,
                                path,
                                cancelled: false,
                            } => {
                                if peer_closed(&stream) {
                                    return Ok(());
                                }
                                active = Some(start_request(
                                    id,
                                    path,
                                    root.clone(),
                                    adapter.clone(),
                                    tx.clone(),
                                ));
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
/// Binds in the existing private runtime directory. Socket cleanup belongs to the daemon.
pub fn serve<A: Adapter>(root: &Path, adapter: A) -> io::Result<()> {
    let (vold, _) = runtime_dirs(root)?;
    let socket = format!("/proc/self/fd/{}/asr.sock", vold.as_raw_fd());
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    let adapter = Arc::new(Mutex::new(adapter));
    for stream in listener.incoming() {
        serve_connection(stream?, root, adapter.clone())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fn fixture() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "asr-private-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for p in [root.clone(), root.join("vold"), root.join("vold/tmp")] {
            std::fs::create_dir(&p).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        root
    }
    #[test]
    fn pcm_rejects_links_modes_paths_and_invalid_sizes() {
        let root = fixture();
        let path = root.join("vold/tmp/7.pcm");
        std::fs::write(&path, [1, 2]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(read_pcm(&root, 7, path.to_str().unwrap()).is_err());
        std::fs::remove_file(&path).unwrap();
        let store = vold::capture::PcmStore::open(&root).unwrap();
        store.sweep().unwrap();
        let mut lease = store
            .create(7, &[0x201], std::time::Duration::from_millis(1))
            .unwrap();
        assert_eq!(read_pcm(&root, 7, path.to_str().unwrap()).unwrap(), [1, 2]);
        assert!(read_pcm(&root, 8, path.to_str().unwrap()).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_pcm(&root, 7, path.to_str().unwrap()).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let other = root.join("vold/tmp/8.pcm");
        std::fs::hard_link(&path, &other).unwrap();
        assert!(read_pcm(&root, 7, path.to_str().unwrap()).is_err());
        std::fs::remove_file(&other).unwrap();
        std::fs::rename(&path, &other).unwrap();
        symlink(&other, &path).unwrap();
        assert!(read_pcm(&root, 7, path.to_str().unwrap()).is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&other, &path).unwrap();
        std::fs::write(&path, [1]).unwrap();
        assert!(read_pcm(&root, 7, path.to_str().unwrap()).is_err());
        lease.cleanup().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn framing_requires_newline_and_bounds() {
        assert!(frame(&mut BufReader::new(&b"{}"[..])).is_err());
        assert!(frame(&mut BufReader::new(vec![b'x'; MAX_FRAME + 1].as_slice())).is_err());
        assert_eq!(
            frame(&mut BufReader::new(&b"{}\n"[..])).unwrap().unwrap(),
            b"{}\n"
        );
    }
}
