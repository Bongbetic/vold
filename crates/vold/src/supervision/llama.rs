//! Descriptor-backed offline llama-server owner.
use super::{
    asr::connect_socket,
    asr_launch::{absolute_dir, create, invalid, open_child, private, unlink, verify_child},
    valid_loader_path, Deadline,
};
use crate::{
    cleanup::LlmTransport,
    models::{ModelStore, VerifiedGeneration},
};
use std::{
    collections::{HashMap, HashSet},
    ffi::{CString, OsStr},
    fs::{self, File},
    io,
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
    sync::atomic::{AtomicU64, Ordering},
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
                if !ASSETS.iter().any(|entry| name == OsStr::new(entry))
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

fn held_fds(generation: &VerifiedGeneration) -> io::Result<Vec<OwnedFd>> {
    let mut fds = Vec::with_capacity(ASSETS.len());
    for name in ASSETS {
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
fn verify_maps(pid: u32, fds: &[OwnedFd]) -> io::Result<()> {
    let mut expected = HashSet::new();
    for fd in fds {
        let meta = File::from(fd.try_clone()?).metadata()?;
        if !expected.insert((meta.dev(), meta.ino())) {
            return Err(invalid());
        }
    }
    let mut seen = HashSet::new();
    let mut names = HashMap::new();
    for (name, fd) in ASSETS.iter().zip(fds) {
        let meta = File::from(fd.try_clone()?).metadata()?;
        names.insert(*name, (meta.dev(), meta.ino()));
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
/// Keeps the trusted model generation and descriptor view until successful reap.
pub struct ManagedLlama {
    child: Option<Child>,
    generation: Option<VerifiedGeneration>,
    fds: Vec<OwnedFd>,
    tree: LlamaTree,
    pinned_socket: PathBuf,
    endpoint: PathBuf,
    socket_id: (u64, u64),
    cleaned: bool,
}
impl ManagedLlama {
    pub fn spawn(home: &Path, runtime: &Path, deadline: Deadline) -> io::Result<Self> {
        if !home.is_absolute() {
            return Err(invalid());
        }
        if Instant::now() >= deadline.0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "llama startup deadline",
            ));
        }
        let generation = ModelStore::production(home)
            .and_then(|s| s.verified_generation())
            .map_err(|_| invalid())?;
        Self::spawn_verified(generation, runtime, deadline)
    }
    fn spawn_verified(
        generation: VerifiedGeneration,
        runtime: &Path,
        deadline: Deadline,
    ) -> io::Result<Self> {
        if Instant::now() >= deadline.0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "llama startup deadline",
            ));
        }
        let fds = held_fds(&generation)?;
        let mut tree = LlamaTree::reserve(runtime)?;
        let view = tree.path.join("view");
        if !valid_loader_path(&view) {
            let _ = tree.cleanup();
            return Err(invalid());
        }
        for (name, fd) in ASSETS.iter().zip(&fds) {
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
                view.join(MODEL).as_os_str(),
                OsStr::new("-c"),
                OsStr::new("1024"),
                OsStr::new("-ngl"),
                OsStr::new("0"),
                OsStr::new("-np"),
                OsStr::new("1"),
            ])
            .env_clear()
            .env("LD_LIBRARY_PATH", &view)
            .current_dir(tree.path.join("cwd"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: child-only syscalls; all descriptor numbers were prepared in the parent.
        unsafe {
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
        }
        if Instant::now() >= deadline.0 {
            let _ = tree.cleanup();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "llama startup deadline",
            ));
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                let _ = tree.cleanup();
                return Err(e);
            }
        };
        let mut observed = None;
        let mut unsafe_observation = false;
        let ready = (|| -> io::Result<(u64, u64)> {
            loop {
                if child.try_wait()?.is_some() {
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
                let peer = match connect_socket(&socket, deadline.0) {
                    Ok(peer) => peer,
                    Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if peer_identity(&peer, child.id()).is_err() {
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
                    .health(deadline)
                    .unwrap_or(false)
                {
                    if child.try_wait()?.is_some()
                        || !endpoint_parent_matches(&endpoint, &tree.vold)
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
                    verify_maps(child.id(), &fds)?;
                    if child.try_wait()?.is_some() {
                        return Err(io::Error::new(
                            io::ErrorKind::ConnectionAborted,
                            "llama exited",
                        ));
                    }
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
                if child.try_wait().ok().flatten().is_none() {
                    let _ = child.kill();
                }
                let reaped = child.wait().is_ok();
                if reaped {
                    if !unsafe_observation {
                        let _ = reclaim(&tree.vold, observed);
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
            Some(child) => Ok(child.try_wait()?.is_some()),
            None => Ok(true),
        }
    }
    pub fn healthy(&mut self, deadline: Deadline) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        if !matches!(child.try_wait(), Ok(None)) {
            return false;
        }
        let pid = child.id();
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
            && verify_maps(pid, &self.fds).is_ok()
            && parent_ok()
            && socket_metadata(&self.pinned_socket).is_ok_and(|id| id == self.socket_id)
            && self
                .child
                .as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
    pub fn terminate(&mut self) -> io::Result<()> {
        if self.cleaned {
            return Ok(());
        }
        if let Some(child) = self.child.as_mut() {
            if child.try_wait()?.is_none() {
                if unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) } != 0
                    && child.try_wait()?.is_none()
                {
                    return Err(io::Error::last_os_error());
                }
                let end = Instant::now() + Duration::from_secs(2);
                while child.try_wait()?.is_none() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
                if child.try_wait()?.is_none() {
                    child.kill()?;
                }
            }
            child.wait()?;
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
    use super::*;
    use crate::{capture::PcmStore, models::Manifest};
    use sha2::{Digest, Sha256};
    use std::{os::unix::fs::PermissionsExt, process::Command};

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
        reclaim(&vold, Some(first)).unwrap();
        assert!(!path.exists());
        drop(inherited);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn synthetic_descriptor_worker_uses_verified_files_and_socket() {
        let root = std::env::temp_dir().join(format!("vold-llama-fixture-{}", std::process::id()));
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
        let generation = model_store.verified_generation().unwrap();
        let mut worker = ManagedLlama::spawn_verified(
            generation,
            &runtime,
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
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
        let generation = model_store.verified_generation().unwrap();
        let mut crashed = ManagedLlama::spawn_verified(
            generation,
            &runtime,
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
        assert!(!crashed.exited().unwrap());
        crashed.child.as_mut().unwrap().kill().unwrap();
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
