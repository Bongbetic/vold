//! Local first-install transaction. Directory descriptors remain pinned throughout.
use super::{
    manifest::{hash_file, ModelError, ModelStatus, ModelStore},
    ModelArtifact, ModelProvisioner,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    ffi::{CString, OsStr},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
};

static SERIAL: AtomicU64 = AtomicU64::new(0);
fn c(s: &OsStr) -> Result<CString, ModelError> {
    CString::new(s.as_bytes()).map_err(|_| ModelError::Verification)
}
fn openat(dir: &File, name: &OsStr, flags: i32, mode: u32) -> Result<File, std::io::Error> {
    let name = CString::new(name.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    // Each returned descriptor is independently owned by File.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            mode,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
fn directory(path: &Path) -> Result<File, ModelError> {
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open(if path.is_absolute() { "/" } else { "." })
        .map_err(|_| ModelError::Io)?;
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => (),
            Component::Normal(name) => {
                dir = openat(&dir, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
                    .map_err(|_| ModelError::Verification)?
            }
            _ => return Err(ModelError::Verification),
        }
    }
    Ok(dir)
}
fn private_dir(dir: &File) -> Result<(), ModelError> {
    let m = dir.metadata().map_err(|_| ModelError::Io)?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o7777 != 0o700 {
        return Err(ModelError::Verification);
    }
    Ok(())
}
fn private_file(file: &File) -> Result<(), ModelError> {
    let m = file.metadata().map_err(|_| ModelError::Io)?;
    if !m.is_file()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o7777 != 0o600
        || m.nlink() != 1
    {
        return Err(ModelError::Verification);
    }
    Ok(())
}
fn parent(store: &ModelStore) -> Result<(File, &OsStr), ModelError> {
    let name = store.root.file_name().ok_or(ModelError::Verification)?;
    let path = store.root.parent().ok_or(ModelError::Verification)?;
    let dir = directory(if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    })?;
    private_dir(&dir)?;
    Ok((dir, name))
}
struct Lock(File);
impl Lock {
    fn take(parent: &File, exclusive: bool) -> Result<Self, ModelError> {
        let name = OsStr::new(".vold-models.lock");
        let file = match openat(
            parent,
            name,
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
            0o600,
        ) {
            Ok(file) => {
                file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
                    .map_err(|_| ModelError::Io)?;
                file
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                openat(parent, name, libc::O_RDWR | libc::O_NONBLOCK, 0)
                    .map_err(|_| ModelError::Verification)?
            }
            Err(_) => return Err(ModelError::Io),
        };
        private_file(&file)?;
        if unsafe {
            libc::flock(
                file.as_raw_fd(),
                if exclusive {
                    libc::LOCK_EX
                } else {
                    libc::LOCK_SH
                },
            )
        } != 0
        {
            return Err(ModelError::Io);
        }
        Ok(Self(file))
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
fn same(a: &[ModelArtifact], b: &[ModelArtifact]) -> bool {
    a.len() == b.len()
        && a.iter().all(|x| {
            b.iter().any(|y| {
                x.name == y.name
                    && x.revision == y.revision
                    && x.path == y.path
                    && x.sha256 == y.sha256
                    && x.runtime_version == y.runtime_version
            })
        })
}
fn generation(parent: &File, name: &OsStr) -> Result<File, ModelError> {
    let dir = openat(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
        .map_err(|_| ModelError::Verification)?;
    private_dir(&dir)?;
    Ok(dir)
}
fn exact(dir: &File, pins: &[ModelArtifact]) -> Result<bool, ModelError> {
    // procfs exposes this already-open descriptor, not a user-supplied pathname.
    let mut names = HashSet::new();
    for entry in
        fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd())).map_err(|_| ModelError::Io)?
    {
        names.insert(entry.map_err(|_| ModelError::Io)?.file_name());
    }
    if names.len() != pins.len() || !pins.iter().all(|p| names.contains(p.path.as_os_str())) {
        return Ok(false);
    }
    for pin in pins {
        let file = match openat(
            dir,
            pin.path.as_os_str(),
            libc::O_RDONLY | libc::O_NONBLOCK,
            0,
        ) {
            Ok(f) => f,
            Err(_) => return Ok(false),
        };
        if private_file(&file).is_err() || !hash_file(file, pin)? {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(super) fn list(store: &ModelStore) -> Result<Vec<ModelStatus<'_>>, ModelError> {
    let (parent, name) = parent(store)?;
    let _lock = Lock::take(&parent, false)?;
    let dir = generation(&parent, name)?;
    store
        .manifest
        .artifacts
        .iter()
        .map(|artifact| {
            let verified = match openat(
                &dir,
                artifact.path.as_os_str(),
                libc::O_RDONLY | libc::O_NONBLOCK,
                0,
            ) {
                Ok(file) if private_file(&file).is_ok() => hash_file(file, artifact)?,
                _ => false,
            };
            Ok(ModelStatus { artifact, verified })
        })
        .collect()
}
fn copy_file(
    source: &File,
    stage: &File,
    pin: &ModelArtifact,
    files: &mut Vec<CString>,
) -> Result<(), ModelError> {
    let mut input = openat(
        source,
        pin.path.as_os_str(),
        libc::O_RDONLY | libc::O_NONBLOCK,
        0,
    )
    .map_err(|_| ModelError::Verification)?;
    if !input.metadata().map_err(|_| ModelError::Io)?.is_file() {
        return Err(ModelError::Verification);
    }
    let mut output = openat(
        stage,
        pin.path.as_os_str(),
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )
    .map_err(|_| ModelError::Io)?;
    files.push(c(pin.path.as_os_str())?);
    output
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .map_err(|_| ModelError::Io)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = input.read(&mut buffer).map_err(|_| ModelError::Io)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n]).map_err(|_| ModelError::Io)?;
        hash.update(&buffer[..n]);
    }
    if hash.finalize().as_slice() != pin.sha256 {
        return Err(ModelError::Verification);
    }
    output.sync_all().map_err(|_| ModelError::Io)
}
struct Stage<'a> {
    parent: &'a File,
    name: CString,
    dir: File,
    files: Vec<CString>,
    published: bool,
}
impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        for name in &self.files {
            unsafe {
                libc::unlinkat(self.dir.as_raw_fd(), name.as_ptr(), 0);
            }
        }
        unsafe {
            libc::unlinkat(
                self.parent.as_raw_fd(),
                self.name.as_ptr(),
                libc::AT_REMOVEDIR,
            );
        }
    }
}
impl ModelProvisioner for ModelStore {
    type Error = ModelError;
    fn install_from_dir(
        &mut self,
        source: &Path,
        artifacts: &[ModelArtifact],
    ) -> Result<(), ModelError> {
        install_inner(self, source, artifacts, |_| {})
    }

    fn verify(&self, artifacts: &[ModelArtifact]) -> Result<(), ModelError> {
        if !same(&self.manifest.artifacts, artifacts) {
            return Err(ModelError::Verification);
        }
        let (parent, name) = parent(self)?;
        let _lock = Lock::take(&parent, false)?;
        let dir = generation(&parent, name)?;
        if exact(&dir, artifacts)? {
            Ok(())
        } else {
            Err(ModelError::Verification)
        }
    }
}

fn install_inner(
    store: &ModelStore,
    source: &Path,
    artifacts: &[ModelArtifact],
    hook: impl Fn(bool),
) -> Result<(), ModelError> {
    if !same(&store.manifest.artifacts, artifacts) {
        return Err(ModelError::Verification);
    }
    let source = directory(source)?;
    let (parent, name) = parent(store)?;
    let _lock = Lock::take(&parent, true)?;
    match generation(&parent, name) {
        Ok(dir) => {
            return if exact(&dir, artifacts)? {
                parent.sync_all().map_err(|_| ModelError::Io)
            } else {
                Err(ModelError::Verification)
            }
        }
        Err(_) => {
            let n = c(name)?;
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            if unsafe {
                libc::fstatat(
                    parent.as_raw_fd(),
                    n.as_ptr(),
                    stat.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } == 0
            {
                return Err(ModelError::Verification);
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::NotFound {
                return Err(ModelError::Io);
            }
        }
    }
    let stage_name = CString::new(format!(
        ".vold-stage-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ))
    .map_err(|_| ModelError::Io)?;
    if unsafe { libc::mkdirat(parent.as_raw_fd(), stage_name.as_ptr(), 0o700) } != 0 {
        return Err(ModelError::Io);
    }
    let dir = openat(
        &parent,
        OsStr::from_bytes(stage_name.as_bytes()),
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
    )
    .map_err(|_| ModelError::Io)?;
    let mut stage = Stage {
        parent: &parent,
        name: stage_name,
        dir,
        files: Vec::new(),
        published: false,
    };
    stage
        .dir
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(|_| ModelError::Io)?;
    for artifact in artifacts {
        copy_file(&source, &stage.dir, artifact, &mut stage.files)?;
    }
    if !exact(&stage.dir, artifacts)? {
        return Err(ModelError::Verification);
    }
    stage.dir.sync_all().map_err(|_| ModelError::Io)?;
    hook(false);
    let target = c(name)?;
    if unsafe {
        libc::renameat2(
            parent.as_raw_fd(),
            stage.name.as_ptr(),
            parent.as_raw_fd(),
            target.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(ModelError::Io);
    }
    stage.published = true;
    hook(true);
    parent.sync_all().map_err(|_| ModelError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Manifest;
    use std::os::unix::fs::PermissionsExt;
    const MANIFEST: &str = r#"[[artifacts]]
name = "fixture"
revision = "r1"
filename = "one"
runtime_version = "1"
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
"#;
    #[test]
    fn interrupted_install_keeps_generation_complete() {
        if let Ok(base) = std::env::var("VOLD_TRANSACTION_CHILD") {
            let after = std::env::var("VOLD_TRANSACTION_AFTER").unwrap() == "yes";
            let root = Path::new(&base);
            let pins = Manifest::parse(MANIFEST).unwrap();
            let store = ModelStore::new(
                root.join("private/models"),
                Manifest::parse(MANIFEST).unwrap(),
            );
            let _ = install_inner(
                &store,
                &root.join("source"),
                pins.artifacts(),
                |published| {
                    if published == after {
                        std::process::exit(77);
                    }
                },
            );
            panic!("interruption hook was not reached");
        }
        for after in [false, true] {
            let base =
                std::env::temp_dir().join(format!("vold-crash-{}-{after}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir(&base).unwrap();
            fs::create_dir(base.join("private")).unwrap();
            fs::set_permissions(base.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
            fs::create_dir(base.join("source")).unwrap();
            fs::write(base.join("source/one"), b"abc").unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "models::transaction::tests::interrupted_install_keeps_generation_complete",
                ])
                .env("VOLD_TRANSACTION_CHILD", &base)
                .env("VOLD_TRANSACTION_AFTER", if after { "yes" } else { "no" })
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(77));
            let mut store = ModelStore::new(
                base.join("private/models"),
                Manifest::parse(MANIFEST).unwrap(),
            );
            let pins = Manifest::parse(MANIFEST).unwrap();
            assert_eq!(base.join("private/models").exists(), after);
            if after {
                ModelProvisioner::verify(&store, pins.artifacts()).unwrap();
            }
            store
                .install_from_dir(&base.join("source"), pins.artifacts())
                .unwrap();
            ModelProvisioner::verify(&store, pins.artifacts()).unwrap();
            if !after {
                assert!(fs::read_dir(base.join("private")).unwrap().any(|e| e
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".vold-stage-")));
            }
            fs::remove_dir_all(base).unwrap();
        }
    }
}
