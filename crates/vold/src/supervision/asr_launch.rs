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
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "unsafe ASR runtime")
}
fn open_child(parent: &File, name: &OsStr) -> io::Result<File> {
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
fn private(dir: &File) -> io::Result<()> {
    let m = dir.metadata()?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o7777 != 0o700 {
        return Err(invalid());
    }
    Ok(())
}
fn absolute_dir(path: &Path) -> io::Result<File> {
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
fn create(parent: &File, name: &OsStr) -> io::Result<File> {
    let name_c = CString::new(name.as_bytes()).map_err(|_| invalid())?;
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name_c.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let dir = open_child(parent, name)?;
    private(&dir)?;
    Ok(dir)
}
fn unlink(parent: &File, name: &OsStr, directory: bool) -> io::Result<()> {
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
fn verify_child(parent: &File, name: &OsStr, expected: &File) -> io::Result<()> {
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
        Ok(())
    }
}
/// Owns the selected child and its private launch tree until the child is reaped.
pub struct ManagedAsr {
    session: Option<AsrSession>,
    tree: LaunchTree,
    socket: PathBuf,
    socket_id: (u64, u64),
    cleaned: bool,
}
impl ManagedAsr {
    pub fn spawn(
        home: &Path,
        runtime: &Path,
        executable: &Path,
        deadline: Deadline,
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
        let socket = runtime.join("vold/asr.sock");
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
        let child = match Command::new(executable)
            .env_clear()
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", runtime)
            .env("VOLD_ASR_LAUNCH_DIR", &tree.path)
            .env("LD_LIBRARY_PATH", &view)
            .current_dir(tree.path.join("cwd"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                let _ = tree.cleanup();
                return Err(e);
            }
        };
        let session = match AsrSession::connect(child, &socket, deadline) {
            Ok(session) => session,
            Err(e) => {
                let _ = tree.cleanup();
                return Err(e);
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
