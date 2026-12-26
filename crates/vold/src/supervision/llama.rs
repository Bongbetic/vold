//! Descriptor-backed offline llama-server owner.
use super::{
    asr::connect_socket,
    asr_launch::{absolute_dir, create, invalid, open_child, private, unlink, verify_child},
    valid_loader_path, Deadline,
};
#[cfg(test)]
use crate::models::VerifiedGeneration;
use crate::{
    cleanup::LlmTransport,
    models::{ModelStore, VerifiedAssets},
};
use std::{
    collections::{HashMap, HashSet},
    ffi::{CString, OsStr},
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::{symlink, FileTypeExt, MetadataExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};

const ASSETS: &[&str] = &[
    "llama-server",
    "qwen2.5-0.5b-instruct-q4_k_m.gguf",
    "libggml-base.so.0",
    "libggml-cpu.so.0",
    "libggml.so.0",
    "libllama-common.so.0",
    "libllama-server-impl.so",
    "libllama.so.0",
    "libmtmd.so.0",
];
const MODEL: &str = "qwen2.5-0.5b-instruct-q4_k_m.gguf";
const CUDA_MODEL: &str = "qwen2.5-1.5b-instruct-q4_k_m.gguf";
const CUDA_ASSETS: &[&str] = &[
    "llama-server",
    CUDA_MODEL,
    "libggml-base.so.0",
    "libggml-cpu.so.0",
    "libggml.so.0",
    "libggml-cuda.so.0",
    "libllama-common.so.0",
    "libllama-server-impl.so",
    "libllama.so.0",
    "libmtmd.so.0",
    "libcudart.so.13",
    "libcublas.so.13",
    "libcublasLt.so.13",
];

struct LlamaTree {
    vold: File,
    lock: Option<File>,
    tree: File,
    view: File,
    cwd: File,
    name: std::ffi::OsString,
    path: PathBuf,
    phase: u8,
}
impl LlamaTree {
    fn reserve(runtime: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = absolute_dir(runtime)?;
        private(&root)?;
        let vold = open_child(&root, OsStr::new("vold"))?;
        private(&vold)?;
        let name = CString::new("llama-supervisor.lock").expect("literal");
        let fd = unsafe {
            libc::openat(
                vold.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let lock = unsafe { File::from_raw_fd(fd) };
        let m = lock.metadata()?;
        if !m.is_file()
            || m.uid() != unsafe { libc::geteuid() }
            || m.mode() & 0o7777 != 0o600
            || m.nlink() != 1
        {
            return Err(invalid());
        }
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut reserved = None;
        for _ in 0..128 {
            let name = format!(
                "llama-launch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            match create(&vold, OsStr::new(&name)) {
                Ok(tree) => {
                    reserved = Some((std::ffi::OsString::from(name), tree));
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        let (name, tree) = reserved.ok_or_else(|| {
            io::Error::new(io::ErrorKind::AlreadyExists, "llama launch names exhausted")
        })?;
        let path = runtime.join("vold").join(&name);
        let view = match create(&tree, OsStr::new("view")) {
            Ok(dir) => dir,
            Err(e) => {
                let _ = unlink(&vold, &name, true);
                return Err(e);
            }
        };
        let cwd = match create(&tree, OsStr::new("cwd")) {
            Ok(dir) => dir,
            Err(e) => {
                let _ = unlink(&tree, OsStr::new("view"), true);
                let _ = unlink(&vold, &name, true);
                return Err(e);
            }
        };
        Ok(Self {
            vold,
            lock: Some(lock),
            tree,
            view,
            cwd,
            name,
            path,
            phase: 0,
        })
    }
    fn cleanup(&mut self) -> io::Result<()> {
        if self.phase == 0 {
            let dir = format!("/proc/self/fd/{}", self.view.as_raw_fd());
            for item in fs::read_dir(dir)? {
                let item = item?;
                let name = item.file_name();
                if !ASSETS
                    .iter()
                    .chain(CUDA_ASSETS)
                    .any(|entry| name == OsStr::new(entry))
                    || !item.file_type()?.is_symlink()
                {
                    return Err(invalid());
                }
                let target = fs::read_link(item.path())?;
                let Some(fd) = target
                    .to_str()
                    .and_then(|s| s.strip_prefix("/proc/self/fd/"))
                else {
                    return Err(invalid());
                };
                if fd.is_empty() || !fd.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid());
                }
                unlink(&self.view, &name, false)?;
            }
            verify_child(&self.tree, OsStr::new("view"), &self.view)?;
            unlink(&self.tree, OsStr::new("view"), true)?;
            self.phase = 1;
        }
        if self.phase == 1 {
            verify_child(&self.tree, OsStr::new("cwd"), &self.cwd)?;
            unlink(&self.tree, OsStr::new("cwd"), true)?;
            self.phase = 2;
        }
        if self.phase == 2 {
            verify_child(&self.vold, &self.name, &self.tree)?;
            unlink(&self.vold, &self.name, true)?;
            self.phase = 3;
        }
        if let Some(lock) = self.lock.as_ref() {
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        self.lock = None;
        Ok(())
    }
}

fn held_fds(generation: &VerifiedAssets, assets: &[&str]) -> io::Result<Vec<OwnedFd>> {
    let mut fds = Vec::with_capacity(assets.len());
    for name in assets {
        let source = generation
            .artifact_fd(OsStr::new(name))
            .ok_or_else(invalid)?;
        let fd = unsafe { libc::fcntl(source.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        fds.push(unsafe { OwnedFd::from_raw_fd(fd) });
    }
    Ok(fds)
}
#[cfg(test)]
thread_local! {
    static MAPS_BARRIER: std::cell::RefCell<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>> = const { std::cell::RefCell::new(None) };
}
fn verify_maps(pid: u32, fds: &[OwnedFd], assets: &[&str]) -> io::Result<()> {
    let mut expected = HashSet::new();
    for fd in fds {
        let meta = File::from(fd.try_clone()?).metadata()?;
        if !expected.insert((meta.dev(), meta.ino())) {
            return Err(invalid());
        }
    }
    let mut seen = HashSet::new();
    let mut names = HashMap::new();
    for (name, fd) in assets.iter().zip(fds) {
        let meta = File::from(fd.try_clone()?).metadata()?;
        names.insert(*name, (meta.dev(), meta.ino()));
    }
    #[cfg(test)]
    if let Some((entered, release)) = MAPS_BARRIER.with(|barrier| barrier.borrow_mut().take()) {
        let _ = entered.send(());
        let _ = release.recv_timeout(Duration::from_secs(5));
    }
    for line in fs::read_to_string(format!("/proc/{pid}/maps"))?.lines() {
        let mut parts = line.split_whitespace();
        let _addr = parts.next();
        let mode = parts.next().ok_or_else(invalid)?;
        let _offset = parts.next();
        let Some(dev) = parts.next() else {
            return Err(invalid());
        };
        let Some(inode) = parts.next().and_then(|x| x.parse::<u64>().ok()) else {
            return Err(invalid());
        };
        let Some((major, minor)) = dev.split_once(':') else {
            return Err(invalid());
        };
        let major = u32::from_str_radix(major, 16).map_err(|_| invalid())?;
        let minor = u32::from_str_radix(minor, 16).map_err(|_| invalid())?;
        let identity = (libc::makedev(major, minor), inode);
        if expected.contains(&identity) {
            seen.insert(identity);
        }
        if let Some(path) = parts.next() {
            if let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str()) {
                if let Some(pin) = names.get(name) {
                    if *pin != identity {
                        return Err(invalid());
                    }
                }
            }
            if mode.contains('x') && path.starts_with('/') && !expected.contains(&identity) {
                let canonical = fs::canonicalize(path)?;
                if !canonical.starts_with("/usr/lib") {
                    return Err(invalid());
                }
                let meta = fs::metadata(&canonical)?;
                if !meta.is_file()
                    || meta.uid() != 0
                    || meta.mode() & 0o022 != 0
                    || (meta.dev(), meta.ino()) != identity
                {
                    return Err(invalid());
                }
                for ancestor in canonical.ancestors().skip(1) {
                    let meta = fs::metadata(ancestor)?;
                    if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
                        return Err(invalid());
                    }
                }
            }
        }
    }
    if seen != expected {
        return Err(invalid());
    }
    Ok(())
}
fn peer_identity(socket: &UnixStream, pid: u32) -> io::Result<()> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut len,
        )
    } != 0
        || len as usize != std::mem::size_of::<libc::ucred>()
        || peer.uid != unsafe { libc::geteuid() }
        || peer.pid != pid as libc::pid_t
    {
        return Err(invalid());
    }
    Ok(())
}
fn endpoint_parent_matches(endpoint: &Path, vold: &File) -> bool {
    let Ok(expected) = vold.metadata() else {
        return false;
    };
    let Some(parent) = endpoint.parent() else {
        return false;
    };
    let Ok(actual) = fs::symlink_metadata(parent) else {
        return false;
    };
    actual.is_dir() && (actual.dev(), actual.ino()) == (expected.dev(), expected.ino())
}
fn socket_metadata(path: &Path) -> io::Result<(u64, u64)> {
    let m = fs::symlink_metadata(path)?;
    if !m.file_type().is_socket()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o7777 != 0o600
    {
        return Err(invalid());
    }
    Ok((m.dev(), m.ino()))
}

// The grammar is intentionally fail-closed and must be checked against the
// pinned runtime's real startup output before enabling its production pins.
#[derive(Default)]
struct CudaEvidence {
    weights: u32,
    kv: u32,
    model_buffer: bool,
    kv_buffer: bool,
    embedding_buffer: bool,
    reference_device: bool,
    embedding_move: bool,
    line: Vec<u8>,
    bytes: usize,
}
impl CudaEvidence {
    fn consume(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes = self.bytes.checked_add(bytes.len()).ok_or_else(invalid)?;
        if self.bytes > 2 * 1024 * 1024 {
            return Err(invalid());
        }
        for &byte in bytes {
            if byte == b'\n' {
                let line = std::mem::take(&mut self.line);
                self.parse_line(&line)?;
            } else {
                self.line.push(byte);
                if self.line.len() > 4096 {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
    fn parse_line(&mut self, bytes: &[u8]) -> io::Result<()> {
        let line = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        if line.contains("cannot be used with preferred buffer type") {
            const EMBEDDING: &str = "done_getting_tensors: tensor 'token_embd.weight' (q4_K) (and 0 others) cannot be used with preferred buffer type CUDA_Host, using CPU instead";
            if !line.ends_with(EMBEDDING) || self.embedding_move {
                return Err(invalid());
            }
            self.embedding_move = true;
        }
        if line.contains("llama_prepare_model_devices: using device ") {
            let prefix = "llama_prepare_model_devices: using device CUDA0 (NVIDIA GeForce RTX 2050) (0000:01:00.0)";
            let suffix = line
                .split_once(prefix)
                .map(|(_, suffix)| suffix)
                .ok_or_else(invalid)?;
            let fields: Vec<_> = suffix.split_whitespace().collect();
            if fields.len() != 4
                || fields[0] != "-"
                || fields[1].parse::<u64>().ok().filter(|n| *n > 0).is_none()
                || fields[2..] != ["MiB", "free"]
                || self.reference_device
            {
                return Err(invalid());
            }
            self.reference_device = true;
        }
        if let Some(rest) = line
            .split_once("load_tensors: layer ")
            .map(|(_, rest)| rest)
        {
            let parts: Vec<_> = rest.split_whitespace().collect();
            if parts.len() != 8
                || parts[1..7] != ["assigned", "to", "device", "CUDA0,", "is_swa", "="]
                || !matches!(parts[7], "0" | "1")
            {
                return Err(invalid());
            }
            let index = parts[0].parse::<u32>().map_err(|_| invalid())?;
            if index >= 29 || self.weights & (1 << index) != 0 {
                return Err(invalid());
            }
            self.weights |= 1 << index;
        }
        if let Some(rest) = line
            .split_once("llama_kv_cache: layer ")
            .map(|(_, rest)| rest)
        {
            let parts: Vec<_> = rest.split_whitespace().collect();
            if parts.len() != 4 || parts[1..] != ["dev", "=", "CUDA0"] {
                return Err(invalid());
            }
            let index = parts[0]
                .strip_suffix(':')
                .ok_or_else(invalid)?
                .parse::<u32>()
                .map_err(|_| invalid())?;
            if index >= 28 || self.kv & (1 << index) != 0 {
                return Err(invalid());
            }
            self.kv |= 1 << index;
        }
        for marker in ["model buffer size =", "KV buffer size ="] {
            if let Some((left, right)) = line.split_once(marker) {
                let mut parts = right.split_whitespace();
                let amount = parts.next().ok_or_else(invalid)?;
                let value = amount.parse::<f64>().map_err(|_| invalid())?;
                if !value.is_finite()
                    || value <= 0.0
                    || parts.next() != Some("MiB")
                    || parts.next().is_some()
                {
                    return Err(invalid());
                }
                let device = left.split_whitespace().last().ok_or_else(invalid)?;
                let target = match (marker, device) {
                    ("model buffer size =", "CUDA0") if left.contains("load_tensors:") => {
                        &mut self.model_buffer
                    }
                    ("KV buffer size =", "CUDA0") if left.contains("llama_kv_cache:") => {
                        &mut self.kv_buffer
                    }
                    ("model buffer size =", "CPU_Mapped")
                        if amount == "125.19" && left.contains("load_tensors:") =>
                    {
                        &mut self.embedding_buffer
                    }
                    _ => return Err(invalid()),
                };
                if *target {
                    return Err(invalid());
                }
                *target = true;
            }
        }
        Ok(())
    }
    fn complete(&self) -> bool {
        self.weights == (1 << 29) - 1
            && self.kv == (1 << 28) - 1
            && self.model_buffer
            && self.kv_buffer
            && self.reference_device
            && self.embedding_buffer == self.embedding_move
            && self.line.is_empty()
    }
}

fn read_startup(
    stderr: &mut std::process::ChildStderr,
    evidence: &mut CudaEvidence,
    deadline: Deadline,
    cancel: Option<&AtomicBool>,
) -> io::Result<()> {
    let mut buf = [0; 8192];
    loop {
        check_startup_cancel(deadline, cancel)?;
        match stderr.read(&mut buf) {
            Ok(0) => return Err(invalid()),
            Ok(n) => evidence.consume(&buf[..n])?,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(invalid()),
        }
    }
}
fn check_startup_deadline(deadline: Deadline) -> io::Result<()> {
    if Instant::now() >= deadline.0 {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "llama startup deadline",
        ))
    } else {
        Ok(())
    }
}
fn check_startup_cancel(deadline: Deadline, cancel: Option<&AtomicBool>) -> io::Result<()> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "llama startup cancelled",
        ));
    }
    check_startup_deadline(deadline)
}
// A detached verifier has no authority to spawn a process. Keep its single-flight
// permit until the filesystem operation actually returns, even after cancellation.
static VERIFY_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
struct VerifyPermit;
impl Drop for VerifyPermit {
    fn drop(&mut self) {
        VERIFY_IN_PROGRESS.store(false, Ordering::Release);
    }
}
fn verify_generation_cancellable(
    home: &Path,
    deadline: Deadline,
    cancel: Option<&AtomicBool>,
) -> io::Result<VerifiedAssets> {
    check_startup_cancel(deadline, cancel)?;
    if VERIFY_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "model verification already running",
        ));
    }
    let home = home.to_owned();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _permit = VerifyPermit;
        let result = ModelStore::production(&home)
            .and_then(|s| s.verified_assets(if s.is_cuda() { CUDA_ASSETS } else { ASSETS }))
            .map_err(|_| invalid());
        let _ = tx.send(result);
    });
    loop {
        check_startup_cancel(deadline, cancel)?;
        let wait = deadline
            .0
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(25));
        match rx.recv_timeout(wait) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("model verification lost"))
            }
        }
    }
}
/// Keeps the trusted model generation and descriptor view until successful reap.
type ChildRegistry = std::sync::Arc<
    std::sync::Mutex<(
        bool,
        Vec<std::sync::Arc<std::sync::Mutex<std::process::Child>>>,
        Vec<(u64, std::fs::File, Option<std::fs::File>)>,
    )>,
>;

pub struct ManagedLlama {
    child: Option<std::sync::Arc<std::sync::Mutex<Child>>>,
    generation: Option<VerifiedAssets>,
    fds: Vec<OwnedFd>,
    tree: LlamaTree,
    pinned_socket: PathBuf,
    endpoint: PathBuf,
    socket_id: (u64, u64),
    cleaned: bool,
}
impl ManagedLlama {
    pub fn spawn(home: &Path, runtime: &Path, deadline: Deadline) -> io::Result<Self> {
        Self::spawn_inner(home, runtime, deadline, None, None)
    }
    pub fn spawn_cancellable(
        home: &Path,
        runtime: &Path,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        Self::spawn_inner(home, runtime, deadline, Some(cancel), None)
    }
    pub fn spawn_cancellable_registered(
        home: &Path,
        runtime: &Path,
        deadline: Deadline,
        cancel: &AtomicBool,
        registry: &ChildRegistry,
    ) -> io::Result<Self> {
        Self::spawn_inner(home, runtime, deadline, Some(cancel), Some(registry))
    }
    fn spawn_inner(
        home: &Path,
        runtime: &Path,
        deadline: Deadline,
        cancel: Option<&AtomicBool>,
        registry: Option<&ChildRegistry>,
    ) -> io::Result<Self> {
        check_startup_cancel(deadline, cancel)?;
        if !home.is_absolute() {
            return Err(invalid());
        }
        if Instant::now() >= deadline.0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "llama startup deadline",
            ));
        }
        let generation = verify_generation_cancellable(home, deadline, cancel)?;
        Self::spawn_verified_inner(generation, runtime, deadline, cancel, registry, || {})
    }
    #[cfg(test)]
    fn spawn_verified(
        generation: VerifiedGeneration,
        runtime: &Path,
        deadline: Deadline,
    ) -> io::Result<Self> {
        Self::spawn_verified_with_hook(generation, runtime, deadline, || {})
    }
    #[cfg(test)]
    fn spawn_verified_with_hook(
        generation: VerifiedGeneration,
        runtime: &Path,
        deadline: Deadline,
        after_health: impl FnMut(),
    ) -> io::Result<Self> {
        Self::spawn_verified_inner(
            generation.into_assets(),
            runtime,
            deadline,
            None,
            None,
            after_health,
        )
    }
    fn spawn_verified_inner(
        generation: VerifiedAssets,
        runtime: &Path,
        deadline: Deadline,
        cancel: Option<&AtomicBool>,
        registry: Option<&ChildRegistry>,
        mut after_health: impl FnMut(),
    ) -> io::Result<Self> {
        check_startup_cancel(deadline, cancel)?;
        if Instant::now() >= deadline.0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "llama startup deadline",
            ));
        }
        let cuda = generation.is_cuda();
        let assets = if cuda { CUDA_ASSETS } else { ASSETS };
        let fds = held_fds(&generation, assets)?;
        let mut tree = LlamaTree::reserve(runtime)?;
        let view = tree.path.join("view");
        if !valid_loader_path(&view) {
            let _ = tree.cleanup();
            return Err(invalid());
        }
        for (name, fd) in assets.iter().zip(&fds) {
            if let Err(e) = symlink(format!("/proc/self/fd/{}", fd.as_raw_fd()), view.join(name)) {
                let _ = tree.cleanup();
                return Err(e);
            }
        }
        let socket = PathBuf::from(format!("/proc/self/fd/{}/llm.sock", tree.vold.as_raw_fd()));
        match fs::symlink_metadata(&socket) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Ok(_) => {
                let _ = tree.cleanup();
                return Err(invalid());
            }
            Err(e) => {
                let _ = tree.cleanup();
                return Err(e);
            }
        }
        // The socket bind uses the canonical user runtime path, while the parent
        // checks it through its pinned directory descriptor.
        let endpoint = runtime.join("vold/llm.sock");
        let raw: Vec<_> = fds.iter().map(AsRawFd::as_raw_fd).collect();
        let mut command = Command::new(view.join("llama-server"));
        command
            .args([
                OsStr::new("--offline"),
                OsStr::new("--host"),
                endpoint.as_os_str(),
                OsStr::new("-m"),
                view.join(if cuda { CUDA_MODEL } else { MODEL }).as_os_str(),
                OsStr::new("-c"),
                OsStr::new("1024"),
                OsStr::new("-ngl"),
                OsStr::new(if cuda { "999" } else { "0" }),
                OsStr::new("-np"),
                OsStr::new("1"),
            ])
            .env_clear()
            .env("LD_LIBRARY_PATH", &view)
            .current_dir(tree.path.join("cwd"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if cuda { Stdio::piped() } else { Stdio::null() });
        if cuda {
            command.args([
                "--device",
                "CUDA0",
                "--split-mode",
                "none",
                "--fit",
                "off",
                "--verbosity",
                "5",
                "--log-colors",
                "off",
            ]);
        }
        // SAFETY: child-only syscalls; all descriptor numbers were prepared in the parent.
        let customize = move |command: &mut Command| unsafe {
            command.pre_exec(move || {
                libc::umask(0o177);
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                for fd in &raw {
                    if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        };
        if let Err(error) = check_startup_cancel(deadline, cancel) {
            let _ = tree.cleanup();
            return Err(error);
        }
        let child = match registry {
            Some(registry) => {
                super::ManagedAsr::spawn_registered_custom(registry, &mut command, customize)
            }
            None => {
                customize(&mut command);
                command
                    .spawn()
                    .map(|child| std::sync::Arc::new(std::sync::Mutex::new(child)))
            }
        };
        let child = match child {
            Ok(child) => child,
            Err(e) => {
                let _ = tree.cleanup();
                return Err(e);
            }
        };
        let mut observed = None;
        let mut unsafe_observation = false;
        let mut stderr = child
            .lock()
            .map_err(|_| io::Error::other("child lock poisoned"))?
            .stderr
            .take();
        let mut evidence = CudaEvidence::default();
        let ready = (|| -> io::Result<(u64, u64)> {
            if let Some(pipe) = stderr.as_ref() {
                let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
                if flags < 0
                    || unsafe {
                        libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
                    } < 0
                {
                    return Err(invalid());
                }
            } else if cuda {
                return Err(invalid());
            }
            loop {
                check_startup_cancel(deadline, cancel)?;
                if child
                    .lock()
                    .map_err(|_| io::Error::other("child lock poisoned"))?
                    .try_wait()?
                    .is_some()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "llama exited",
                    ));
                }
                if Instant::now() >= deadline.0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "llama startup deadline",
                    ));
                }
                if let Some(pipe) = stderr.as_mut() {
                    read_startup(pipe, &mut evidence, deadline, cancel)?;
                }
                let before = match socket_metadata(&socket) {
                    Ok(id) => id,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(e) => {
                        unsafe_observation = true;
                        return Err(e);
                    }
                };
                if observed.is_some_and(|id| id != before) {
                    unsafe_observation = true;
                    return Err(invalid());
                }
                observed = Some(before);
                let connect_deadline = if cancel.is_some() {
                    deadline.0.min(Instant::now() + Duration::from_millis(50))
                } else {
                    deadline.0
                };
                let peer = match connect_socket(&socket, connect_deadline) {
                    Ok(peer) => peer,
                    Err(e)
                        if e.kind() == io::ErrorKind::ConnectionRefused
                            || (cancel.is_some()
                                && e.kind() == io::ErrorKind::TimedOut
                                && Instant::now() < deadline.0) =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if peer_identity(
                    &peer,
                    child
                        .lock()
                        .map_err(|_| io::Error::other("child lock poisoned"))?
                        .id(),
                )
                .is_err()
                {
                    unsafe_observation = true;
                    return Err(invalid());
                }
                match socket_metadata(&socket) {
                    Ok(id) if id == before => (),
                    _ => {
                        unsafe_observation = true;
                        return Err(invalid());
                    }
                }
                drop(peer);
                if !endpoint_parent_matches(&endpoint, &tree.vold) {
                    unsafe_observation = true;
                    return Err(invalid());
                }
                if LlmTransport::new(&endpoint)
                    .health(if cancel.is_some() {
                        Deadline(deadline.0.min(Instant::now() + Duration::from_millis(100)))
                    } else {
                        deadline
                    })
                    .unwrap_or(false)
                {
                    after_health();
                    check_startup_cancel(deadline, cancel)?;
                    if child
                        .lock()
                        .map_err(|_| io::Error::other("child lock poisoned"))?
                        .try_wait()?
                        .is_some()
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::ConnectionAborted,
                            "llama exited",
                        ));
                    }
                    if !endpoint_parent_matches(&endpoint, &tree.vold) {
                        unsafe_observation = true;
                        return Err(invalid());
                    }
                    match socket_metadata(&socket) {
                        Ok(id) if id == before => (),
                        _ => {
                            unsafe_observation = true;
                            return Err(invalid());
                        }
                    }
                    let pid = child
                        .lock()
                        .map_err(|_| io::Error::other("child lock poisoned"))?
                        .id();
                    verify_maps(pid, &fds, assets)?;
                    if let Some(pipe) = stderr.as_mut() {
                        read_startup(pipe, &mut evidence, deadline, cancel)?;
                        if !evidence.complete() {
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                    }
                    if child
                        .lock()
                        .map_err(|_| io::Error::other("child lock poisoned"))?
                        .try_wait()?
                        .is_some()
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::ConnectionAborted,
                            "llama exited",
                        ));
                    }
                    if let Some(mut pipe) = stderr.take() {
                        let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
                        if flags < 0
                            || unsafe {
                                libc::fcntl(
                                    pipe.as_raw_fd(),
                                    libc::F_SETFL,
                                    flags & !libc::O_NONBLOCK,
                                )
                            } < 0
                        {
                            return Err(invalid());
                        }
                        std::thread::Builder::new()
                            .name("llama-stderr-drain".into())
                            .spawn(move || {
                                let mut buf = [0; 8192];
                                loop {
                                    match pipe.read(&mut buf) {
                                        Ok(0) => break,
                                        Ok(_) => (),
                                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                                            continue
                                        }
                                        Err(_) => break,
                                    }
                                }
                            })
                            .map_err(|_| invalid())?;
                    }
                    check_startup_cancel(deadline, cancel)?;
                    return Ok(before);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })();
        match ready {
            Ok(socket_id) => Ok(Self {
                child: Some(child),
                generation: Some(generation),
                fds,
                tree,
                pinned_socket: socket,
                endpoint,
                socket_id,
                cleaned: false,
            }),
            Err(error) => {
                // Observe an already-present endpoint only while its registered owner
                // is alive; never infer ownership after the child is reaped.
                if observed.is_none()
                    && !unsafe_observation
                    && endpoint_parent_matches(&endpoint, &tree.vold)
                {
                    if let Ok(mut guard) = child.lock() {
                        if matches!(guard.try_wait(), Ok(None)) {
                            if let Ok(id) = socket_metadata(&socket) {
                                if let Ok(peer) = connect_socket(
                                    &socket,
                                    Instant::now() + Duration::from_millis(10),
                                ) {
                                    if peer_identity(&peer, guard.id()).is_ok()
                                        && socket_metadata(&socket).ok() == Some(id)
                                        && endpoint_parent_matches(&endpoint, &tree.vold)
                                        && matches!(guard.try_wait(), Ok(None))
                                    {
                                        observed = Some(id);
                                    }
                                }
                            }
                        }
                    }
                }
                let reaped = super::ManagedAsr::force_reap_child(
                    &child,
                    Instant::now() + Duration::from_millis(500),
                )
                .is_ok();
                if reaped {
                    if !unsafe_observation {
                        let _ = reclaim_checked(&endpoint, &tree.vold, observed);
                    }
                    let _ = tree.cleanup();
                } else {
                    // Preserve the model lock and backing descriptors while the
                    // child may still exist; do not remove its view.
                    std::mem::forget(generation);
                    std::mem::forget(fds);
                    std::mem::forget(tree);
                }
                Err(error)
            }
        }
    }
    pub fn socket(&self) -> &Path {
        &self.endpoint
    }
    pub(crate) fn exited(&mut self) -> io::Result<bool> {
        match self.child.as_mut() {
            Some(child) => Ok(child
                .lock()
                .map_err(|_| io::Error::other("child lock poisoned"))?
                .try_wait()?
                .is_some()),
            None => Ok(true),
        }
    }
    pub fn healthy(&mut self, deadline: Deadline) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        let pid = {
            let Ok(mut child) = child.lock() else {
                return false;
            };
            if !matches!(child.try_wait(), Ok(None)) {
                return false;
            }
            child.id()
        };
        let parent_ok = || endpoint_parent_matches(&self.endpoint, &self.tree.vold);
        if !parent_ok()
            || !socket_metadata(&self.pinned_socket).is_ok_and(|id| id == self.socket_id)
        {
            return false;
        }
        let Ok(peer) = connect_socket(&self.pinned_socket, deadline.0) else {
            return false;
        };
        if peer_identity(&peer, pid).is_err() {
            return false;
        }
        drop(peer);
        LlmTransport::new(&self.endpoint)
            .health(deadline)
            .unwrap_or(false)
            && verify_maps(
                pid,
                &self.fds,
                if self
                    .generation
                    .as_ref()
                    .is_some_and(VerifiedAssets::is_cuda)
                {
                    CUDA_ASSETS
                } else {
                    ASSETS
                },
            )
            .is_ok()
            && parent_ok()
            && socket_metadata(&self.pinned_socket).is_ok_and(|id| id == self.socket_id)
            && self.child.as_mut().is_some_and(|child| {
                child
                    .lock()
                    .is_ok_and(|mut child| matches!(child.try_wait(), Ok(None)))
            })
    }
    pub fn terminate(&mut self) -> io::Result<()> {
        if self.cleaned {
            return Ok(());
        }
        if let Some(child) = self.child.as_mut() {
            let end = Instant::now() + Duration::from_secs(2);
            {
                let mut child = child
                    .lock()
                    .map_err(|_| io::Error::other("child lock poisoned"))?;
                if child.try_wait()?.is_none()
                    && unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) } != 0
                    && child.try_wait()?.is_none()
                {
                    return Err(io::Error::last_os_error());
                }
            }
            loop {
                {
                    let mut child = child
                        .lock()
                        .map_err(|_| io::Error::other("child lock poisoned"))?;
                    if child.try_wait()?.is_some() {
                        break;
                    }
                    if Instant::now() >= end {
                        child.kill()?;
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.child = None;
        match socket_metadata(&self.pinned_socket) {
            Ok(id) if id == self.socket_id => {
                unlink(&self.tree.vold, OsStr::new("llm.sock"), false)?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(invalid()),
        }
        self.tree.cleanup()?;
        self.cleaned = true;
        // Keep these owned until after the successful wait above.
        let _ = (&self.generation, &self.fds);
        Ok(())
    }
}
fn reclaim_checked(endpoint: &Path, vold: &File, observed: Option<(u64, u64)>) -> io::Result<()> {
    if observed.is_none() || !endpoint_parent_matches(endpoint, vold) {
        return Err(invalid());
    }
    reclaim(vold, observed)
}
fn reclaim(vold: &File, observed: Option<(u64, u64)>) -> io::Result<()> {
    let path = PathBuf::from(format!("/proc/self/fd/{}/llm.sock", vold.as_raw_fd()));
    let before = match socket_metadata(&path) {
        Ok(id) => id,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if observed.is_some_and(|id| id != before) {
        return Err(invalid());
    }
    match connect_socket(&path, Instant::now() + Duration::from_millis(50)) {
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => (),
        _ => return Err(invalid()),
    }
    if socket_metadata(&path)? != before {
        return Err(invalid());
    }
    unlink(vold, OsStr::new("llm.sock"), false)
}
impl Drop for ManagedLlama {
    fn drop(&mut self) {
        if !self.cleaned && self.terminate().is_err() && self.child.is_some() {
            if let Some(generation) = self.generation.take() {
                std::mem::forget(generation);
            }
            for fd in self.fds.drain(..) {
                std::mem::forget(fd);
            }
            if let Some(lock) = self.tree.lock.take() {
                std::mem::forget(lock);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cancelled_startup_stops_before_original_deadline() {
        use super::*;
        let cancel = AtomicBool::new(true);
        let err = check_startup_cancel(
            Deadline(Instant::now() + Duration::from_secs(5)),
            Some(&cancel),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    use super::*;
    use crate::{capture::PcmStore, models::Manifest};
    use sha2::{Digest, Sha256};
    use std::{os::unix::fs::PermissionsExt, process::Command};

    fn cuda_fixture() -> String {
        let mut out = String::from("llama_prepare_model_devices: using device CUDA0 (NVIDIA GeForce RTX 2050) (0000:01:00.0) - 3000 MiB free\n");
        for i in 0..29 {
            out.push_str(&format!(
                "load_tensors: layer {i:3} assigned to device CUDA0, is_swa = 0\n"
            ));
        }
        out.push_str("load_tensors: CUDA0 model buffer size = 1000.00 MiB\n");
        for i in 0..28 {
            out.push_str(&format!("llama_kv_cache: layer {i:3}: dev = CUDA0\n"));
        }
        out.push_str("llama_kv_cache: CUDA0 KV buffer size = 64.00 MiB\n");
        out
    }

    #[test]
    fn cuda_evidence_requires_every_weight_and_kv_layer_and_buffers() {
        let good = cuda_fixture();
        let mut evidence = CudaEvidence::default();
        for chunk in good.as_bytes().chunks(7) {
            evidence.consume(chunk).unwrap();
        }
        assert!(evidence.complete());
        for bad in [
            good.replace("layer   7 assigned", "layer  77 assigned"),
            good.replace("layer   7: dev = CUDA0", "layer   7: dev = CPU"),
            good.replace("CUDA0 model buffer size = 1000.00", "CUDA0 model buffer size = 0.00"),
            format!("{good}done_getting_tensors: tensor cannot be used with preferred buffer type CUDA0, using CPU instead\n"),
            format!("{good}llama_kv_cache: CPU KV buffer size = 1.00 MiB\n"),
            format!("{good}load_tensors: CPU model buffer size = 1.00 MiB\n"),
            format!("{good}load_tensors: CUDA0 model buffer size = 1000.00 MiB\n"),
            format!("{good}llama_kv_cache: CUDA0 KV buffer size = 64.00 MiB\n"),
        ] {
            assert!(CudaEvidence::default().consume(bad.as_bytes()).is_err());
        }
        let mut partial = CudaEvidence::default();
        partial
            .consume(
                good.replace("llama_kv_cache: layer  27: dev = CUDA0\n", "")
                    .as_bytes(),
            )
            .unwrap();
        assert!(!partial.complete());
        assert!(CudaEvidence::default().consume(&vec![b'x'; 4097]).is_err());
        let moved = "done_getting_tensors: tensor 'token_embd.weight' (q4_K) (and 0 others) cannot be used with preferred buffer type CUDA_Host, using CPU instead\n";
        let cpu_buffer = "load_tensors: CPU_Mapped model buffer size = 125.19 MiB\n";
        let mut allowed = CudaEvidence::default();
        allowed
            .consume(format!("{good}{moved}{cpu_buffer}").as_bytes())
            .unwrap();
        assert!(allowed.complete());
        assert!(allowed.consume(moved.as_bytes()).is_err());
        let mut orphan = CudaEvidence::default();
        orphan
            .consume(format!("{good}{cpu_buffer}").as_bytes())
            .unwrap();
        assert!(!orphan.complete());
        let mut orphan = CudaEvidence::default();
        orphan.consume(format!("{good}{moved}").as_bytes()).unwrap();
        assert!(!orphan.complete());
        for extra in [
            cpu_buffer,
            "load_tensors: CPU_Mapped model buffer size = 125.20 MiB\n",
        ] {
            let mut evidence = CudaEvidence::default();
            assert!(evidence
                .consume(format!("{good}{moved}{cpu_buffer}{extra}").as_bytes())
                .is_err());
        }
        let mut wrong_gpu = CudaEvidence::default();
        assert!(wrong_gpu
            .consume(good.replace("0000:01:00.0", "0000:02:00.0").as_bytes())
            .is_err());
    }

    #[test]
    #[ignore = "requires the owner's private CUDA startup proof"]
    fn private_cuda_startup_evidence_matches_parser() {
        let path = std::env::var_os("VOLD_CUDA_STARTUP_PROOF").expect("proof path required");
        let bytes = fs::read(path).expect("proof unavailable");
        let mut evidence = CudaEvidence::default();
        evidence.consume(&bytes).expect("startup evidence rejected");
        assert!(evidence.complete());
    }

    #[test]
    fn fixture_cuda_launcher_requires_placement_before_ready() {
        let root = std::env::temp_dir().join(format!("vold-cuda-fixture-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let models = root.join("models");
        let runtime = root.join("runtime");
        for dir in [&models, &runtime] {
            fs::create_dir(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        PcmStore::open(&runtime).unwrap().sweep().unwrap();
        let library = root.join("library.c");
        fs::write(&library, "int harmless(void) { return 7; }\n").unwrap();
        for name in &CUDA_ASSETS[2..] {
            assert!(Command::new("cc")
                .args(["-shared", "-fPIC", "-o"])
                .arg(models.join(name))
                .arg(&library)
                .status()
                .unwrap()
                .success());
            fs::set_permissions(models.join(name), fs::Permissions::from_mode(0o600)).unwrap();
        }
        let program = root.join("worker.c");
        fs::write(&program, r#"
#include <dlfcn.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include <string.h>
int main(int argc,char **argv) {
 const char *names[]={"libggml-base.so.0","libggml-cpu.so.0","libggml.so.0","libggml-cuda.so.0","libllama-common.so.0","libllama-server-impl.so","libllama.so.0","libmtmd.so.0","libcudart.so.13","libcublas.so.13","libcublasLt.so.13"};
 const char *path=0,*model=0; int device=0,split=0,fit=0,ngl=0,verbosity=0,colors=0,offline=0;
 for(int i=1;i<argc;i++) {
  if(!strcmp(argv[i],"--host") && i+1<argc) path=argv[++i];
  else if(!strcmp(argv[i],"-m") && i+1<argc) model=argv[++i];
  else if(!strcmp(argv[i],"--device") && i+1<argc) device=!strcmp(argv[++i],"CUDA0");
  else if(!strcmp(argv[i],"--split-mode") && i+1<argc) split=!strcmp(argv[++i],"none");
  else if(!strcmp(argv[i],"--fit") && i+1<argc) fit=!strcmp(argv[++i],"off");
  else if(!strcmp(argv[i],"-ngl") && i+1<argc) ngl=!strcmp(argv[++i],"999");
  else if(!strcmp(argv[i],"--verbosity") && i+1<argc) verbosity=!strcmp(argv[++i],"5");
  else if(!strcmp(argv[i],"--log-colors") && i+1<argc) colors=!strcmp(argv[++i],"off");
  else if(!strcmp(argv[i],"--offline")) offline=1;
 }
 if(!path||!model||!device||!split||!fit||!ngl||!verbosity||!colors||!offline) return 2;
 for(int i=0;i<11;i++) if(!dlopen(names[i],RTLD_NOW|RTLD_GLOBAL)) return 3;
 int fd=open(model,O_RDONLY); char *data=mmap(0,12,PROT_READ,MAP_PRIVATE,fd,0); if(fd<0||data==MAP_FAILED) return 4;
 fprintf(stderr,"llama_prepare_model_devices: using device CUDA0 (NVIDIA GeForce RTX 2050) (0000:01:00.0) - 3000 MiB free\n");
 for(int i=0;i<29;i++) fprintf(stderr,"load_tensors: layer %3d assigned to device %s, is_swa = 0\n",i,(data[0]=='x'&&i==7)?"CPU":"CUDA0");
 fprintf(stderr,"load_tensors: CUDA0 model buffer size = 1000.00 MiB\n");
 for(int i=0;i<28;i++) fprintf(stderr,"llama_kv_cache: layer %3d: dev = CUDA0\n",i);
 fprintf(stderr,"llama_kv_cache: CUDA0 KV buffer size = 64.00 MiB\n"); fflush(stderr);
 int s=socket(AF_UNIX,SOCK_STREAM,0); struct sockaddr_un a={.sun_family=AF_UNIX}; if(strlen(path)>=sizeof(a.sun_path)) return 5; strcpy(a.sun_path,path);
 if(bind(s,(struct sockaddr*)&a,sizeof(a))||listen(s,8)) return 6;
 for(;;) { int c=accept(s,0,0); if(c<0) return 7; char buf[1024]; ssize_t n=read(c,buf,sizeof(buf)); if(n>0) { const char *r="HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"status\":\"ok\"}"; write(c,r,strlen(r)); } close(c); }
}
"#).unwrap();
        assert!(Command::new("cc")
            .arg(&program)
            .args(["-ldl", "-o"])
            .arg(models.join("llama-server"))
            .status()
            .unwrap()
            .success());
        fs::set_permissions(
            models.join("llama-server"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        for (content, success, expire_after_health) in [
            (b"fixture model".as_slice(), true, false),
            (b"xixture model".as_slice(), false, false),
            (b"fixture model".as_slice(), false, true),
        ] {
            fs::write(models.join(CUDA_MODEL), content).unwrap();
            fs::set_permissions(models.join(CUDA_MODEL), fs::Permissions::from_mode(0o600))
                .unwrap();
            let mut manifest = String::new();
            for (index, name) in CUDA_ASSETS.iter().enumerate() {
                let hash = format!("{:x}", Sha256::digest(fs::read(models.join(name)).unwrap()));
                manifest.push_str(&format!("[[artifacts]]\nname = \"fixture-{index}\"\nrevision = \"r1\"\nfilename = \"{name}\"\nruntime_version = \"1\"\nsha256 = \"{hash}\"\n"));
            }
            let store = ModelStore::new(&models, Manifest::parse(&manifest).unwrap());
            let mut generation = store.verified_generation().unwrap();
            generation.fixture_cuda();
            let deadline = Deadline(
                Instant::now() + Duration::from_secs(if expire_after_health { 2 } else { 5 }),
            );
            let health_seen = std::cell::Cell::new(false);
            let launched =
                ManagedLlama::spawn_verified_with_hook(generation, &runtime, deadline, || {
                    if expire_after_health {
                        health_seen.set(true);
                        std::thread::sleep(
                            deadline.0.saturating_duration_since(Instant::now())
                                + Duration::from_millis(1),
                        );
                    }
                });
            assert_eq!(launched.is_ok(), success);
            if expire_after_health {
                assert!(health_seen.get());
                assert_eq!(
                    launched.as_ref().err().unwrap().kind(),
                    io::ErrorKind::TimedOut
                );
            }
            if let Ok(mut worker) = launched {
                worker.terminate().unwrap();
            }
            assert!(!runtime.join("vold/llm.sock").exists());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_llama_reclaim_preserves_live_and_changed_sockets() {
        use std::os::unix::net::UnixListener;
        let root = std::env::temp_dir().join(format!("vold-llama-reclaim-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let vold = File::open(&root).unwrap();
        let path = root.join("llm.sock");
        let listener = UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let first = socket_metadata(&path).unwrap();
        assert!(reclaim(&vold, Some(first)).is_err());
        assert!(path.exists());
        // A concurrent fork may temporarily retain another descriptor. Shut
        // down the shared socket before closing ours, then keep the duplicate
        // alive to prove it cannot keep the listener accepting connections.
        let inherited = listener.try_clone().unwrap();
        assert_eq!(
            unsafe { libc::shutdown(listener.as_raw_fd(), libc::SHUT_RDWR) },
            0
        );
        drop(listener);
        assert!(reclaim(&vold, Some((first.0, first.1 + 1))).is_err());
        assert!(path.exists());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(reclaim(&vold, Some(first)).is_err());
        assert!(path.exists());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(reclaim_checked(&path, &vold, None).is_err());
        assert!(path.exists());
        // A renamed parent and replacement directory must not authorize deletion.
        let moved = root.with_extension("moved");
        fs::rename(&root, &moved).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(reclaim_checked(&path, &vold, Some(first)).is_err());
        assert!(moved.join("llm.sock").exists());
        fs::remove_dir(&root).unwrap();
        fs::rename(&moved, &root).unwrap();
        // Replace the observed socket with a different inode.
        fs::remove_file(&path).unwrap();
        let replacement = UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(reclaim_checked(&path, &vold, Some(first)).is_err());
        assert!(path.exists());
        let replacement_id = socket_metadata(&path).unwrap();
        drop(replacement);
        reclaim_checked(&path, &vold, Some(replacement_id)).unwrap();
        assert!(!path.exists());
        drop(inherited);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn synthetic_descriptor_worker_uses_verified_files_and_socket() {
        synthetic_descriptor_fixture(false);
    }
    #[test]
    fn cancellation_during_maps_reaps_registered_worker() {
        synthetic_descriptor_fixture(true);
    }
    fn synthetic_descriptor_fixture(test_maps_cancellation: bool) {
        let root = std::env::temp_dir().join(format!(
            "vold-llama-fixture-{}-{}",
            std::process::id(),
            test_maps_cancellation
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let models = root.join("models");
        fs::create_dir(&models).unwrap();
        fs::set_permissions(&models, fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = root.join("runtime");
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let store = PcmStore::open(&runtime).unwrap();
        store.sweep().unwrap();
        let source = root.join("library.c");
        fs::write(&source, "int harmless(void) { return 7; }\n").unwrap();
        for name in &ASSETS[2..] {
            assert!(Command::new("cc")
                .args(["-shared", "-fPIC", "-o"])
                .arg(models.join(name))
                .arg(&source)
                .status()
                .unwrap()
                .success());
            fs::set_permissions(models.join(name), fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(models.join(MODEL), b"fixture model").unwrap();
        fs::set_permissions(models.join(MODEL), fs::Permissions::from_mode(0o600)).unwrap();
        let extra = File::open(root.join("library.c")).unwrap();
        assert_eq!(
            unsafe { libc::fcntl(extra.as_raw_fd(), libc::F_SETFD, 0) },
            0
        );
        let program = root.join("worker.c");
        fs::write(&program,r#"
#include <dlfcn.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/stat.h>
#include <unistd.h>
#include <string.h>
#include <stdlib.h>
#include <signal.h>
int main(int argc,char**argv) {
 const char *names[]={"libggml-base.so.0","libggml-cpu.so.0","libggml.so.0","libllama-common.so.0","libllama-server-impl.so","libllama.so.0","libmtmd.so.0"};
 signal(SIGTERM,SIG_IGN);
 const char *path=0,*model=0; int offline=0,ctx=0,gpu=0,parallel=0;
 if(fcntl(PROBE_FD,F_GETFD)!=-1) return 8;
 for(int i=1;i<argc;i++) { if(!strcmp(argv[i],"--offline")) offline=1; else if(!strcmp(argv[i],"--host") && i+1<argc) path=argv[++i]; else if(!strcmp(argv[i],"-m") && i+1<argc) model=argv[++i]; else if(!strcmp(argv[i],"-c") && i+1<argc) ctx=!strcmp(argv[++i],"1024"); else if(!strcmp(argv[i],"-ngl") && i+1<argc) gpu=!strcmp(argv[++i],"0"); else if(!strcmp(argv[i],"-np") && i+1<argc) parallel=!strcmp(argv[++i],"1"); }
 if(!offline || !path || !model || !ctx || !gpu || !parallel) return 2;
 for(int i=0;i<7;i++) if(!dlopen(names[i],RTLD_NOW|RTLD_GLOBAL)) return 3;
 int fd=open(model,O_RDONLY); if(fd<0 || mmap(0,12,PROT_READ,MAP_PRIVATE,fd,0)==MAP_FAILED) return 4;
 int s=socket(AF_UNIX,SOCK_STREAM,0); struct sockaddr_un a={.sun_family=AF_UNIX}; if(strlen(path)>=sizeof(a.sun_path)) return 5; strcpy(a.sun_path,path);
 if(bind(s,(struct sockaddr*)&a,sizeof(a)) || listen(s,8)) return 6;
 int count=0; for(;;) { int c=accept(s,0,0); if(c<0) return 7; char buf[1024]; ssize_t n=read(c,buf,sizeof(buf));
  if(n>0) { const char *r=++count==1 ? "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n" : "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"status\":\"ok\"}"; write(c,r,strlen(r)); } close(c); }
}
"#).unwrap();
        assert!(Command::new("cc")
            .arg(&program)
            .arg(format!("-DPROBE_FD={}", extra.as_raw_fd()))
            .args(["-ldl", "-o"])
            .arg(models.join("llama-server"))
            .status()
            .unwrap()
            .success());
        fs::set_permissions(
            models.join("llama-server"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let mut manifest = String::new();
        for (index, name) in ASSETS.iter().enumerate() {
            let hash = format!("{:x}", Sha256::digest(fs::read(models.join(name)).unwrap()));
            manifest.push_str(&format!("[[artifacts]]\nname = \"fixture-{index}\"\nrevision = \"r1\"\nfilename = \"{name}\"\nruntime_version = \"1\"\nsha256 = \"{hash}\"\n"));
        }
        let model_store = ModelStore::new(&models, Manifest::parse(&manifest).unwrap());
        let expired = model_store.verified_generation().unwrap();
        assert!(ManagedLlama::spawn_verified(
            expired,
            &runtime,
            Deadline(Instant::now() - Duration::from_millis(1))
        )
        .is_err());
        assert!(!runtime.join("vold/llama-supervisor.lock").exists());
        if test_maps_cancellation {
            let registry = super::super::ManagedAsr::new_child_registry();
            let cancel = AtomicBool::new(false);
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let generation = model_store.verified_generation().unwrap();
            let (reaped, cancelled) = std::thread::scope(|scope| {
                let launch = scope.spawn(|| {
                    MAPS_BARRIER
                        .with(|barrier| *barrier.borrow_mut() = Some((entered_tx, release_rx)));
                    ManagedLlama::spawn_verified_inner(
                        generation.into_assets(),
                        &runtime,
                        Deadline(Instant::now() + Duration::from_secs(10)),
                        Some(&cancel),
                        Some(&registry),
                        || {},
                    )
                });
                if entered_rx.recv_timeout(Duration::from_secs(5)).is_err() {
                    let _ = release_tx.send(());
                    let _ = launch.join();
                    panic!("maps verification was not reached");
                }
                cancel.store(true, Ordering::Release);
                let child = registry.lock().unwrap().1.last().unwrap().clone();
                let (done_tx, done_rx) = std::sync::mpsc::channel();
                let reap = scope.spawn(move || {
                    let result = super::super::ManagedAsr::force_reap_child(
                        &child,
                        Instant::now() + Duration::from_secs(2),
                    );
                    let _ = done_tx.send(result.is_ok());
                });
                let reaped = done_rx
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap_or(false);
                let _ = release_tx.send(());
                reap.join().unwrap();
                let result = launch.join().unwrap();
                (reaped, result.is_err())
            });
            drop(store);
            fs::remove_dir_all(&root).unwrap();
            assert!(
                reaped,
                "registered child must be reaped while mappings read is stalled"
            );
            assert!(
                cancelled,
                "cancelled startup must not publish a ready worker"
            );
            return;
        }
        let generation = model_store.verified_generation().unwrap();
        let registry = super::super::ManagedAsr::new_child_registry();
        let mut worker = ManagedLlama::spawn_verified_inner(
            generation.into_assets(),
            &runtime,
            Deadline(Instant::now() + Duration::from_secs(5)),
            None,
            Some(&registry),
            || {},
        )
        .unwrap();
        let pid = worker.child.as_ref().unwrap().lock().unwrap().id();
        assert!(
            registry
                .lock()
                .unwrap()
                .1
                .iter()
                .any(|child| child.lock().unwrap().id() == pid),
            "llama launch must register the exact child"
        );
        assert_eq!(
            unsafe { libc::fcntl(extra.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
        let model_parent = File::open(&root).unwrap();
        assert_ne!(
            unsafe { libc::flock(model_parent.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert!(worker.healthy(Deadline(Instant::now() + Duration::from_secs(2))));
        assert_eq!(
            fs::symlink_metadata(runtime.join("vold/llm.sock"))
                .unwrap()
                .mode()
                & 0o7777,
            0o600
        );
        let shutdown = Instant::now();
        worker.terminate().unwrap();
        assert!(shutdown.elapsed() >= Duration::from_secs(2));
        assert!(shutdown.elapsed() < Duration::from_secs(3));
        worker.terminate().unwrap();
        assert!(!runtime.join("vold/llm.sock").exists());
        drop(worker);
        // A confirmed exit after health must not be classified as an unsafe socket.
        let exit_registry = super::super::ManagedAsr::new_child_registry();
        let generation = model_store.verified_generation().unwrap();
        let exited = ManagedLlama::spawn_verified_inner(
            generation.into_assets(),
            &runtime,
            Deadline(Instant::now() + Duration::from_secs(5)),
            None,
            Some(&exit_registry),
            || {
                let child = exit_registry.lock().unwrap().1.last().unwrap().clone();
                let mut child = child.lock().unwrap();
                child.kill().unwrap();
                child.wait().unwrap();
            },
        );
        assert!(
            matches!(exited, Err(ref e) if e.kind() == io::ErrorKind::ConnectionAborted),
            "confirmed worker exit must be classified as a process exit"
        );
        assert!(
            !runtime.join("vold/llm.sock").exists(),
            "observed socket must be reclaimed after confirmed exit"
        );
        let generation = model_store.verified_generation().unwrap();
        let mut replacement = ManagedLlama::spawn_verified(
            generation,
            &runtime,
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
        replacement.terminate().unwrap();
        drop(replacement);
        // Cancellation after the child becomes healthy must still reap the child
        // and release its socket before a replacement can acquire ownership.
        let cancel = AtomicBool::new(false);
        let generation = model_store.verified_generation().unwrap();
        let cancelled = ManagedLlama::spawn_verified_inner(
            generation.into_assets(),
            &runtime,
            Deadline(Instant::now() + Duration::from_secs(5)),
            Some(&cancel),
            None,
            || cancel.store(true, Ordering::Release),
        );
        assert!(matches!(cancelled, Err(ref e) if e.kind() == io::ErrorKind::Interrupted));
        assert!(!runtime.join("vold/llm.sock").exists());
        let generation = model_store.verified_generation().unwrap();
        let mut crashed = ManagedLlama::spawn_verified(
            generation,
            &runtime,
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
        assert!(!crashed.exited().unwrap());
        crashed
            .child
            .as_mut()
            .unwrap()
            .lock()
            .unwrap()
            .kill()
            .unwrap();
        let cutoff = Instant::now() + Duration::from_secs(2);
        while !crashed.exited().unwrap() && Instant::now() < cutoff {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(crashed.exited().unwrap());
        crashed.terminate().unwrap();
        assert!(!runtime.join("vold/llm.sock").exists());
        drop(crashed);
        assert_eq!(
            unsafe { libc::flock(model_parent.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        drop(model_parent);
        drop(extra);
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }
}
