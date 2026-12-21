//! Trusted parent launch boundary for the isolated ASR worker.
use super::{valid_loader_path, AsrSession, Deadline};
use std::{
    ffi::{CString, OsStr},
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

const LIBRARIES: &[&str] = &[
    "libonnxruntime.so.1.22.0",
    "libonnxruntime_providers_shared.so",
    "libonnxruntime_providers_cuda.so",
    "libcudart.so.12",
    "libcublas.so.12",
    "libcublasLt.so.12",
    "libcufft.so.11",
    "libcurand.so.10",
    "libcudnn.so.9",
    "libcudnn_adv.so.9",
    "libcudnn_cnn.so.9",
    "libcudnn_engines_precompiled.so.9",
    "libcudnn_engines_runtime_compiled.so.9",
    "libcudnn_graph.so.9",
    "libcudnn_heuristic.so.9",
    "libcudnn_ops.so.9",
    "libnvJitLink.so.12",
    "libnvrtc-builtins.alt.so.12.8",
    "libnvrtc-builtins.so.12.8",
    "libnvrtc.alt.so.12",
    "libnvrtc.so.12",
];
pub(super) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "unsafe ASR runtime")
}
pub(super) fn open_child(parent: &File, name: &OsStr) -> io::Result<File> {
    let name = CString::new(name.as_bytes()).map_err(|_| invalid())?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
pub(super) fn private(dir: &File) -> io::Result<()> {
    let m = dir.metadata()?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o7777 != 0o700 {
        return Err(invalid());
    }
    Ok(())
}
pub(super) fn absolute_dir(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")?;
    for component in path.components() {
        match component {
            Component::RootDir => (),
            Component::Normal(name) => dir = open_child(&dir, name)?,
            _ => return Err(invalid()),
        }
    }
    Ok(dir)
}
pub(super) fn create(parent: &File, name: &OsStr) -> io::Result<File> {
    let name_c = CString::new(name.as_bytes()).map_err(|_| invalid())?;
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name_c.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let dir = open_child(parent, name)?;
    private(&dir)?;
    Ok(dir)
}
pub(super) fn unlink(parent: &File, name: &OsStr, directory: bool) -> io::Result<()> {
    let name = CString::new(name.as_bytes()).map_err(|_| invalid())?;
    if unsafe {
        libc::unlinkat(
            parent.as_raw_fd(),
            name.as_ptr(),
            if directory { libc::AT_REMOVEDIR } else { 0 },
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
pub(super) fn verify_child(parent: &File, name: &OsStr, expected: &File) -> io::Result<()> {
    let path = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name);
    let current = fs::symlink_metadata(path)?;
    let held = expected.metadata()?;
    if !current.is_dir() || (current.dev(), current.ino()) != (held.dev(), held.ino()) {
        return Err(invalid());
    }
    Ok(())
}
struct LaunchTree {
    vold: File,
    lock: Option<File>,
    tree: File,
    loader: File,
    lib: File,
    cwd: File,
    name: std::ffi::OsString,
    path: PathBuf,
    phase: u8,
}
impl LaunchTree {
    fn reserve(runtime: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = absolute_dir(runtime)?;
        private(&base)?;
        let vold = open_child(&base, OsStr::new("vold"))?;
        private(&vold)?;
        let tmp = open_child(&vold, OsStr::new("tmp"))?;
        private(&tmp)?;
        let lock_name = CString::new("asr-supervisor.lock").expect("literal");
        let fd = unsafe {
            libc::openat(
                vold.as_raw_fd(),
                lock_name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let lock = unsafe { File::from_raw_fd(fd) };
        let meta = lock.metadata()?;
        if !meta.is_file()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o7777 != 0o600
            || meta.nlink() != 1
        {
            return Err(invalid());
        }
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }

        let mut reserved = None;
        for _ in 0..128 {
            let name = format!(
                "asr-launch-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            match create(&vold, OsStr::new(&name)) {
                Ok(tree) => {
                    reserved = Some((std::ffi::OsString::from(name), tree));
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        let (name, tree) = reserved.ok_or_else(|| {
            io::Error::new(io::ErrorKind::AlreadyExists, "ASR launch names exhausted")
        })?;
        let path = runtime.join("vold").join(&name);
        let loader = match create(&tree, OsStr::new("loader")) {
            Ok(dir) => dir,
            Err(e) => {
                let _ = unlink(&vold, &name, true);
                return Err(e);
            }
        };
        let lib = match create(&loader, OsStr::new("lib")) {
            Ok(dir) => dir,
            Err(e) => {
                let _ = unlink(&tree, OsStr::new("loader"), true);
                let _ = unlink(&vold, &name, true);
                return Err(e);
            }
        };
        let cwd = match create(&tree, OsStr::new("cwd")) {
            Ok(dir) => dir,
            Err(e) => {
                let _ = unlink(&loader, OsStr::new("lib"), true);
                let _ = unlink(&tree, OsStr::new("loader"), true);
                let _ = unlink(&vold, &name, true);
                return Err(e);
            }
        };
        Ok(Self {
            vold,
            lock: Some(lock),
            tree,
            loader,
            lib,
            cwd,
            name,
            path,
            phase: 0,
        })
    }
    fn cleanup(&mut self) -> io::Result<()> {
        if self.phase == 0 {
            let dir = format!("/proc/self/fd/{}", self.lib.as_raw_fd());
            for item in fs::read_dir(dir)? {
                let item = item?;
                let name = item.file_name();
                if !LIBRARIES
                    .iter()
                    .any(|expected| name == OsStr::new(expected))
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
                unlink(&self.lib, &name, false)?;
            }
            verify_child(&self.loader, OsStr::new("lib"), &self.lib)?;
            unlink(&self.loader, OsStr::new("lib"), true)?;
            self.phase = 1;
        }
        if self.phase == 1 {
            verify_child(&self.tree, OsStr::new("loader"), &self.loader)?;
            unlink(&self.tree, OsStr::new("loader"), true)?;
            self.phase = 2;
        }
        if self.phase == 2 {
            verify_child(&self.tree, OsStr::new("cwd"), &self.cwd)?;
            unlink(&self.tree, OsStr::new("cwd"), true)?;
            self.phase = 3;
        }
        if self.phase == 3 {
            verify_child(&self.vold, &self.name, &self.tree)?;
            unlink(&self.vold, &self.name, true)?;
            self.phase = 4;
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
fn reclaim_failed_socket(vold: &File, observed: Option<(u64, u64)>) -> io::Result<()> {
    let path = PathBuf::from(format!("/proc/self/fd/{}/asr.sock", vold.as_raw_fd()));
    let before = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let identity = (before.dev(), before.ino());
    if !before.file_type().is_socket()
        || before.uid() != unsafe { libc::geteuid() }
        || before.mode() & 0o7777 != 0o600
        || observed.is_some_and(|old| old != identity)
    {
        return Err(invalid());
    }
    match super::asr::connect_socket(
        &path,
        std::time::Instant::now() + std::time::Duration::from_millis(50),
    ) {
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => (),
        _ => return Err(invalid()),
    }
    let after = fs::symlink_metadata(&path)?;
    if !after.file_type().is_socket()
        || after.uid() != before.uid()
        || after.mode() & 0o7777 != 0o600
        || (after.dev(), after.ino()) != identity
    {
        return Err(invalid());
    }
    unlink(vold, OsStr::new("asr.sock"), false)
}

// Called only in the post-fork child. Uses syscalls and stack storage exclusively.
unsafe fn publish_child_pidfd(socket: libc::c_int) -> io::Result<()> {
    let pidfd = libc::syscall(libc::SYS_pidfd_open, libc::getpid(), 0) as libc::c_int;
    if pidfd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut byte = 1u8;
    let mut iov = libc::iovec {
        iov_base: (&mut byte as *mut u8).cast(),
        iov_len: 1,
    };
    let mut control = [0usize; 8];
    let mut msg: libc::msghdr = std::mem::zeroed();
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<libc::c_int>() as u32) as usize;
    let header = libc::CMSG_FIRSTHDR(&msg);
    (*header).cmsg_level = libc::SOL_SOCKET;
    (*header).cmsg_type = libc::SCM_RIGHTS;
    (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<libc::c_int>() as u32) as usize;
    std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<libc::c_int>(), pidfd);
    let sent = libc::sendmsg(socket, &msg, libc::MSG_NOSIGNAL);
    let error = if sent == 1 {
        None
    } else {
        Some(io::Error::last_os_error())
    };
    libc::close(pidfd);
    match error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn receive_child_pidfd(socket: libc::c_int) -> io::Result<File> {
    let mut byte = 0u8;
    let mut iov = libc::iovec {
        iov_base: (&mut byte as *mut u8).cast(),
        iov_len: 1,
    };
    let mut control = [0usize; 8];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = std::mem::size_of_val(&control);
    let received = unsafe { libc::recvmsg(socket, &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if received < 0 {
        return Err(io::Error::last_os_error());
    }
    // Take ownership of every received descriptor before validating the message.
    let mut handles = Vec::new();
    let mut header = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    let mut valid = received == 1 && msg.msg_flags & (libc::MSG_CTRUNC | libc::MSG_TRUNC) == 0;
    while !header.is_null() {
        unsafe {
            let len = (*header).cmsg_len;
            let base = libc::CMSG_LEN(0) as usize;
            if (*header).cmsg_level == libc::SOL_SOCKET
                && (*header).cmsg_type == libc::SCM_RIGHTS
                && len >= base
            {
                let bytes = len - base;
                if bytes % std::mem::size_of::<libc::c_int>() != 0 {
                    valid = false;
                }
                for i in 0..bytes / std::mem::size_of::<libc::c_int>() {
                    let fd = std::ptr::read_unaligned(
                        libc::CMSG_DATA(header).cast::<libc::c_int>().add(i),
                    );
                    handles.push(File::from_raw_fd(fd));
                }
            } else {
                valid = false;
            }
            header = libc::CMSG_NXTHDR(&msg, header);
        }
    }
    if !valid || handles.len() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid child handle",
        ));
    }
    Ok(handles.pop().unwrap())
}

/// Owns the selected child and its private launch tree until the child is reaped.
type ChildHandle = std::sync::Arc<std::sync::Mutex<std::process::Child>>;
type ChildRegistry =
    std::sync::Arc<std::sync::Mutex<(bool, Vec<ChildHandle>, Vec<(u64, File, Option<File>)>)>>;

pub struct ManagedAsr {
    session: Option<AsrSession>,
    tree: LaunchTree,
    socket: PathBuf,
    socket_id: (u64, u64),
    cleaned: bool,
}
impl ManagedAsr {
    pub fn new_child_registry() -> ChildRegistry {
        std::sync::Arc::new(std::sync::Mutex::new((false, Vec::new(), Vec::new())))
    }
    pub fn spawn_registered(
        registry: &ChildRegistry,
        command: &mut std::process::Command,
    ) -> io::Result<ChildHandle> {
        Self::spawn_registered_custom(registry, command, |_| {})
    }
    pub(super) fn spawn_registered_custom(
        registry: &ChildRegistry,
        command: &mut Command,
        customize: impl FnOnce(&mut Command),
    ) -> io::Result<ChildHandle> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut sockets = [0; 2];
        if unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                0,
                sockets.as_mut_ptr(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let receiver = unsafe { File::from_raw_fd(sockets[0]) };
        let sender = unsafe { File::from_raw_fd(sockets[1]) };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        {
            let mut state = registry
                .lock()
                .map_err(|_| io::Error::other("child registry poisoned"))?;
            if state.0 {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "child registry closed",
                ));
            }
            state.1.retain(|child| match child.try_lock() {
                Ok(mut child) => !matches!(child.try_wait(), Ok(Some(_))),
                Err(_) => true,
            });
            state.2.push((id, receiver, None));
        }
        let fd = sender.as_raw_fd();
        unsafe {
            command.pre_exec(move || publish_child_pidfd(fd));
        }
        customize(command);
        let spawned = command.spawn();
        drop(sender);
        let mut state = registry
            .lock()
            .map_err(|_| io::Error::other("child registry poisoned"))?;
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                state.2.retain(|(pending_id, _, _)| *pending_id != id);
                return Err(error);
            }
        };
        if state.0 {
            drop(state);
            let kill_result = child.kill();
            let wait_result = child.wait();
            let mut state = registry
                .lock()
                .map_err(|_| io::Error::other("child registry poisoned"))?;
            if wait_result.is_ok() {
                state.2.retain(|(pending_id, _, _)| *pending_id != id);
            }
            drop(state);
            wait_result?;
            let _ = kill_result;
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "child registry closed",
            ));
        }
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        state.1.push(child.clone());
        state.2.retain(|(pending_id, _, _)| *pending_id != id);
        Ok(child)
    }
    pub fn close_registration(registry: &ChildRegistry) -> io::Result<()> {
        registry
            .lock()
            .map_err(|_| io::Error::other("child registry poisoned"))?
            .0 = true;
        Ok(())
    }
    pub fn force_reap_child(
        child: &std::sync::Arc<std::sync::Mutex<std::process::Child>>,
        deadline: std::time::Instant,
    ) -> io::Result<()> {
        loop {
            match child.try_lock() {
                Ok(mut child) => {
                    if child.try_wait()?.is_some() {
                        return Ok(());
                    }
                    if let Err(error) = child.kill() {
                        if child.try_wait()?.is_none() {
                            return Err(error);
                        }
                    }
                }
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err(io::Error::other("child lock poisoned"))
                }
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "child reap deadline",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    pub fn force_reap(registry: &ChildRegistry, deadline: std::time::Instant) -> io::Result<()> {
        let children = registry
            .lock()
            .map_err(|_| io::Error::other("child registry poisoned"))?
            .1
            .clone();
        let mut first_error = None;
        for child in children {
            if let Err(error) = Self::force_reap_child(&child, deadline) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        loop {
            let mut state = registry
                .lock()
                .map_err(|_| io::Error::other("child registry poisoned"))?;
            if state.2.is_empty() {
                break;
            }
            for (_, socket, handle) in &mut state.2 {
                if handle.is_none() {
                    match receive_child_pidfd(socket.as_raw_fd()) {
                        Ok(received) => *handle = Some(received),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                }
                if let Some(handle) = handle {
                    let result = unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            handle.as_raw_fd(),
                            libc::SIGKILL,
                            std::ptr::null::<libc::siginfo_t>(),
                            0,
                        )
                    };
                    if result != 0 {
                        let error = io::Error::last_os_error();
                        if error.raw_os_error() != Some(libc::ESRCH) && first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
            drop(state);
            if std::time::Instant::now() >= deadline {
                return Err(first_error.unwrap_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "pending child launch deadline")
                }));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
    pub fn close_and_reap(
        registry: &ChildRegistry,
        deadline: std::time::Instant,
    ) -> io::Result<()> {
        Self::close_registration(registry)?;
        Self::force_reap(registry, deadline)
    }
    pub fn claim_launch_authority(authority: &std::sync::atomic::AtomicBool) -> bool {
        authority
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
    }
    pub fn spawn(
        home: &Path,
        runtime: &Path,
        executable: &Path,
        deadline: Deadline,
    ) -> io::Result<Self> {
        Self::spawn_inner(home, runtime, executable, deadline, None, None, None)
    }
    pub fn spawn_cancellable(
        home: &Path,
        runtime: &Path,
        executable: &Path,
        deadline: Deadline,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> io::Result<Self> {
        Self::spawn_inner(
            home,
            runtime,
            executable,
            deadline,
            Some(cancel),
            None,
            None,
        )
    }
    pub fn spawn_cancellable_registered(
        home: &Path,
        runtime: &Path,
        executable: &Path,
        deadline: Deadline,
        cancel: &std::sync::atomic::AtomicBool,
        registry: &ChildRegistry,
    ) -> io::Result<Self> {
        Self::spawn_inner(
            home,
            runtime,
            executable,
            deadline,
            Some(cancel),
            None,
            Some(registry),
        )
    }
    pub fn spawn_cancellable_guarded(
        home: &Path,
        runtime: &Path,
        executable: &Path,
        deadline: Deadline,
        cancel: &std::sync::atomic::AtomicBool,
        authority: &std::sync::atomic::AtomicBool,
        registry: &ChildRegistry,
    ) -> io::Result<Self> {
        Self::spawn_inner(
            home,
            runtime,
            executable,
            deadline,
            Some(cancel),
            Some(authority),
            Some(registry),
        )
    }
    fn spawn_inner(
        home: &Path,
        runtime: &Path,
        executable: &Path,
        deadline: Deadline,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        authority: Option<&std::sync::atomic::AtomicBool>,
        registry: Option<&ChildRegistry>,
    ) -> io::Result<Self> {
        if !home.is_absolute() || !executable.is_absolute() {
            return Err(invalid());
        }
        let mut tree = LaunchTree::reserve(runtime)?;
        let view = tree.path.join("loader/lib");
        if !valid_loader_path(&view) {
            let _ = tree.cleanup();
            return Err(invalid());
        }
        // Observe and connect through the pinned runtime directory descriptor.
        let socket = PathBuf::from(format!("/proc/self/fd/{}/asr.sock", tree.vold.as_raw_fd()));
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
        let mut command = Command::new(executable);
        command
            .env_clear()
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", runtime)
            .env("VOLD_ASR_LAUNCH_DIR", &tree.path)
            .env("LD_LIBRARY_PATH", &view)
            .current_dir(tree.path.join("cwd"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: umask is async-signal-safe and runs only in the child after fork.
        let customize = |command: &mut Command| unsafe {
            command.pre_exec(|| {
                libc::umask(0o177);
                Ok(())
            });
        };
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire))
            || std::time::Instant::now() >= deadline.0
            || authority.is_some_and(|a| !Self::claim_launch_authority(a))
        {
            let _ = tree.cleanup();
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "ASR launch cancelled",
            ));
        }
        let child = match registry {
            Some(registry) => Self::spawn_registered_custom(registry, &mut command, customize),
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
        let session = match AsrSession::connect_shared(child, &socket, deadline, cancel) {
            Ok(session) => session,
            Err(failure) => {
                if failure.reaped {
                    if !failure.unsafe_observation {
                        let _ = reclaim_failed_socket(&tree.vold, failure.observed);
                    }
                    let _ = tree.cleanup();
                } else {
                    // Do not release launch authority while a child may still run.
                    std::mem::forget(tree);
                }
                return Err(failure.error);
            }
        };
        let socket_id = session.socket_identity().ok_or_else(invalid)?;
        Ok(Self {
            session: Some(session),
            tree,
            socket,
            socket_id,
            cleaned: false,
        })
    }
    pub fn session(&mut self) -> Option<&mut AsrSession> {
        self.session.as_mut()
    }
    pub fn terminate(&mut self) -> io::Result<()> {
        if self.cleaned {
            return Ok(());
        }
        if let Some(session) = self.session.as_mut() {
            session.terminate()?;
        }
        self.session = None;
        match fs::symlink_metadata(&self.socket) {
            Ok(meta)
                if meta.file_type().is_socket() && (meta.dev(), meta.ino()) == self.socket_id =>
            {
                unlink(&self.tree.vold, OsStr::new("asr.sock"), false)?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(invalid()),
        }
        self.tree.cleanup()?;
        self.cleaned = true;
        Ok(())
    }
}
impl Drop for ManagedAsr {
    fn drop(&mut self) {
        if !self.cleaned {
            let _ = self.terminate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::PcmStore;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn retry_launcher_registers_and_reaps_its_child() {
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};
        let root =
            std::env::temp_dir().join(format!("vold-asr-registered-retry-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let script = root.join("asr");
        fs::write(&script, "#!/bin/sh\nexec /usr/bin/sleep 10\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let store = PcmStore::open(&root).unwrap();
        store.sweep().unwrap();
        let registry = ManagedAsr::new_child_registry();
        let worker_registry = registry.clone();
        let worker_root = root.clone();
        let worker = std::thread::spawn(move || {
            ManagedAsr::spawn_cancellable_registered(
                &worker_root,
                &worker_root,
                &script,
                Deadline(Instant::now() + Duration::from_secs(5)),
                &AtomicBool::new(false),
                &worker_registry,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let pid = loop {
            if let Some(child) = registry.lock().unwrap().1.first() {
                break child.lock().unwrap().id() as libc::pid_t;
            }
            assert!(
                Instant::now() < deadline,
                "retry never registered its child"
            );
            std::thread::sleep(Duration::from_millis(2));
        };
        ManagedAsr::close_and_reap(&registry, Instant::now() + Duration::from_secs(1)).unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert!(worker.join().unwrap().is_err());
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn child_publishes_owned_pidfd() {
        let mut sockets = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                    0,
                    sockets.as_mut_ptr(),
                )
            },
            0
        );
        let mut command = Command::new("/usr/bin/sleep");
        command.arg("10");
        unsafe {
            command.pre_exec(move || publish_child_pidfd(sockets[1]));
        }
        let mut child = command.spawn().unwrap();
        let handle = receive_child_pidfd(sockets[0]).unwrap();
        assert_eq!(
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    handle.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            },
            0
        );
        assert!(!child.wait().unwrap().success());
        unsafe {
            libc::close(sockets[0]);
            libc::close(sockets[1]);
        }
    }

    #[test]
    fn shutdown_is_bounded_during_pre_exec_stall() {
        use std::time::{Duration, Instant};
        let mut pipe = [0; 2];
        assert_eq!(
            unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) },
            0
        );
        let mut unrelated = Command::new("/usr/bin/sleep").arg("10").spawn().unwrap();
        let registry = ManagedAsr::new_child_registry();
        let worker_registry = registry.clone();
        let worker = std::thread::spawn(move || {
            let mut command = Command::new("/usr/bin/sleep");
            command.arg("10");
            ManagedAsr::spawn_registered_custom(&worker_registry, &mut command, |command| unsafe {
                command.pre_exec(move || {
                    let byte = [1u8];
                    libc::write(pipe[1], byte.as_ptr().cast(), 1);
                    libc::usleep(400_000);
                    Ok(())
                });
            })
        });
        let mut byte = [0u8];
        assert_eq!(
            unsafe { libc::read(pipe[0], byte.as_mut_ptr().cast(), 1) },
            1
        );
        let start = Instant::now();
        let result = ManagedAsr::close_and_reap(&registry, start + Duration::from_millis(100));
        let elapsed = start.elapsed();
        assert!(worker.join().unwrap().is_err());
        assert!(
            unrelated.try_wait().unwrap().is_none(),
            "unrelated process was stopped"
        );
        unrelated.kill().unwrap();
        unrelated.wait().unwrap();
        unsafe {
            libc::close(pipe[0]);
            libc::close(pipe[1]);
        }
        assert!(
            elapsed < Duration::from_millis(200),
            "shutdown took {elapsed:?}: {result:?}"
        );
        result.unwrap();
    }

    #[test]
    fn cleanup_unlocks_even_when_an_inherited_descriptor_remains_open() {
        let root = std::env::temp_dir().join(format!("vold-asr-lock-clone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let store = PcmStore::open(&root).unwrap();
        store.sweep().unwrap();
        let mut tree = LaunchTree::reserve(&root).unwrap();
        let inherited = tree.lock.as_ref().unwrap().try_clone().unwrap();
        tree.cleanup().unwrap();
        let separate = OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join("vold/asr-supervisor.lock"))
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(separate.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        drop(separate);
        drop(inherited);
        drop(tree);
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }
}
