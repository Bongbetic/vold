//! Local first-install transaction. Directory descriptors remain pinned throughout.
use super::{
    manifest::{hash_file, ModelError, ModelStatus, ModelStore},
    ModelArtifact, ModelProvisioner,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    ffi::{CString, OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, Write},
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd},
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
fn private_file_mode(file: &File, mode: u32) -> Result<(), ModelError> {
    let m = file.metadata().map_err(|_| ModelError::Io)?;
    if !m.is_file()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o7777 != mode
        || m.nlink() != 1
    {
        return Err(ModelError::Verification);
    }
    Ok(())
}
fn private_file(file: &File) -> Result<(), ModelError> {
    private_file_mode(file, 0o600)
}
fn artifact_mode(pin: &ModelArtifact) -> u32 {
    if pin.path == Path::new("llama-server") {
        0o700
    } else {
        0o600
    }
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

// Only application-owned directories are private; pre-existing XDG parents may be 0755,
// but must be user-owned and not writable by other users.
fn owned_dir(dir: &File) -> Result<(), ModelError> {
    let m = dir.metadata().map_err(|_| ModelError::Io)?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o022 != 0 {
        return Err(ModelError::Verification);
    }
    Ok(())
}
type DirectorySync<'a> = &'a dyn Fn(&File) -> std::io::Result<()>;

fn child_dir(
    parent: &File,
    name: &str,
    sync_dir: Option<DirectorySync<'_>>,
    private: bool,
) -> Result<File, ModelError> {
    let name = OsStr::new(name);
    if sync_dir.is_some() {
        let n = c(name)?;
        if unsafe { libc::mkdirat(parent.as_raw_fd(), n.as_ptr(), 0o700) } != 0
            && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(ModelError::Io);
        }
    }
    let dir = openat(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
        .map_err(|_| ModelError::Verification)?;
    if private {
        private_dir(&dir)?;
    } else {
        owned_dir(&dir)?;
    }
    // An existing entry may be from an earlier attempt whose sync failed.
    if let Some(sync) = sync_dir {
        sync(parent).map_err(|_| ModelError::Io)?;
    }
    Ok(dir)
}
fn roots(home: &Path, sync_dir: Option<DirectorySync<'_>>) -> Result<(File, File), ModelError> {
    if !home.is_absolute() {
        return Err(ModelError::Verification);
    }
    let home = directory(home)?;
    owned_dir(&home)?;
    let config = child_dir(&home, ".config", sync_dir, false)?;
    let config = child_dir(&config, "vold", sync_dir, true)?;
    let local = child_dir(&home, ".local", sync_dir, false)?;
    let share = child_dir(&local, "share", sync_dir, false)?;
    let data = child_dir(&share, "vold", sync_dir, true)?;
    Ok((config, data))
}
pub(super) fn initialize(home: &Path) -> Result<(), ModelError> {
    initialize_with_sync(home, File::sync_all)
}
pub(super) fn initialize_cuda(home: &Path) -> Result<(), ModelError> {
    let document = super::Manifest::cuda_document()?;
    initialize_profile(
        home,
        File::sync_all,
        &document,
        super::manifest::Profile::Cuda,
    )
}

fn initialize_with_sync(
    home: &Path,
    sync_dir: impl Fn(&File) -> std::io::Result<()>,
) -> Result<(), ModelError> {
    initialize_profile(
        home,
        sync_dir,
        include_str!("../../../../models/reference-models.toml"),
        super::manifest::Profile::Cpu,
    )
}

fn initialize_profile(
    home: &Path,
    sync_dir: impl Fn(&File) -> std::io::Result<()>,
    document: &str,
    profile: super::manifest::Profile,
) -> Result<(), ModelError> {
    let (config, _) = roots(home, Some(&sync_dir))?;
    let name = OsStr::new("models.toml");
    let sync_published_manifest = |file: File| {
        if read_manifest(&file)?.profile != profile {
            return Err(ModelError::Verification);
        }
        file.sync_all().map_err(|_| ModelError::PublishedSync)?;
        sync_dir(&config).map_err(|_| ModelError::PublishedSync)
    };
    match openat(&config, name, libc::O_RDONLY | libc::O_NONBLOCK, 0) {
        Ok(file) => return sync_published_manifest(file),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(ModelError::Verification),
    }
    let mut reserved = None;
    for _ in 0..128 {
        let stage = format!(
            ".models-tmp-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        match openat(
            &config,
            OsStr::new(&stage),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        ) {
            Ok(file) => {
                reserved = Some((stage, file));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(ModelError::Io),
        }
    }
    let (stage, mut file) = reserved.ok_or(ModelError::Io)?;
    let stage_name = c(OsStr::new(&stage))?;
    let result = (|| {
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .map_err(|_| ModelError::Io)?;
        file.write_all(document.as_bytes())
            .map_err(|_| ModelError::Io)?;
        file.sync_all().map_err(|_| ModelError::Io)?;
        let target = c(name)?;
        if unsafe {
            libc::renameat2(
                config.as_raw_fd(),
                stage_name.as_ptr(),
                config.as_raw_fd(),
                target.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } != 0
            && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(ModelError::Io);
        }
        let published = openat(&config, name, libc::O_RDONLY | libc::O_NONBLOCK, 0)
            .map_err(|_| ModelError::Verification)?;
        sync_published_manifest(published)
    })();
    unsafe {
        libc::unlinkat(config.as_raw_fd(), stage_name.as_ptr(), 0);
    }
    result
}
pub(super) fn production(home: &Path) -> Result<ModelStore, ModelError> {
    let (config, _) = roots(home, None)?;
    let file = openat(
        &config,
        OsStr::new("models.toml"),
        libc::O_RDONLY | libc::O_NONBLOCK,
        0,
    )
    .map_err(|_| ModelError::Verification)?;
    Ok(ModelStore::new(
        home.join(".local/share/vold/models"),
        read_manifest(&file)?,
    ))
}

fn read_manifest(file: &File) -> Result<super::Manifest, ModelError> {
    private_file(file)?;
    super::Manifest::read_production(file)
}

struct Lock(File);
impl Lock {
    fn take(parent: &File, exclusive: bool) -> Result<Self, ModelError> {
        // Every participant locks the same already-open private parent inode.
        let file = parent.try_clone().map_err(|_| ModelError::Io)?;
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
pub(super) fn same(a: &[ModelArtifact], b: &[ModelArtifact]) -> bool {
    super::validation::validate_artifacts(b).is_ok()
        && a.len() == b.len()
        && a.iter().all(|x| {
            b.iter().any(|y| {
                x.name == y.name
                    && x.revision == y.revision
                    && x.path.as_os_str().as_bytes() == y.path.as_os_str().as_bytes()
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
/// Pins exactly the requested, verified descriptors and the shared installer
/// lock. A worker cannot borrow a descriptor outside its verified set.
pub struct VerifiedAssets {
    files: Vec<(OsString, File)>,
    _directory: File,
    _lock: Lock,
    profile: super::manifest::Profile,
}

impl VerifiedAssets {
    pub(crate) fn is_cuda(&self) -> bool {
        self.profile == super::manifest::Profile::Cuda
    }
    /// The guard does not prevent in-place writes by nonparticipating processes.
    pub fn artifact_fd(&self, filename: &OsStr) -> Option<BorrowedFd<'_>> {
        self.files
            .iter()
            .find(|(name, _)| name == filename)
            .map(|(_, file)| file.as_fd())
    }
}

/// Only a complete verification produces a generation.
pub struct VerifiedGeneration(VerifiedAssets);

impl VerifiedGeneration {
    #[cfg(test)]
    pub(crate) fn fixture_cuda(&mut self) {
        self.0.profile = super::manifest::Profile::Cuda;
    }
    pub fn artifact_fd(&self, filename: &OsStr) -> Option<BorrowedFd<'_>> {
        self.0.artifact_fd(filename)
    }
    pub fn into_assets(self) -> VerifiedAssets {
        self.0
    }
}

impl ModelStore {
    pub(crate) fn is_cuda(&self) -> bool {
        self.manifest.profile == super::manifest::Profile::Cuda
    }

    #[cfg(feature = "native-capture")]
    pub(crate) fn verified_vad(&self) -> Result<VerifiedAssets, ModelError> {
        self.verified_assets(&["libonnxruntime.so.1.22.0", "silero_vad-v5.1.2.onnx"])
    }

    /// Require a complete private inventory but only hash and retain bytes this
    /// consumer will load. Missing, empty or repeated requests fail closed.
    pub fn verified_assets(&self, names: &[&str]) -> Result<VerifiedAssets, ModelError> {
        self.verify_selection(Some(names))
    }

    fn verify_selection(&self, names: Option<&[&str]>) -> Result<VerifiedAssets, ModelError> {
        let (parent, name) = parent(self)?;
        let lock = Lock::take(&parent, false)?;
        let dir = generation(&parent, name)?;
        let files = open_exact_files_parallel(&dir, &self.manifest.artifacts, names)?;
        Ok(VerifiedAssets {
            files,
            _directory: dir,
            _lock: lock,
            profile: self.manifest.profile,
        })
    }
}

pub(super) fn verified_generation(store: &ModelStore) -> Result<VerifiedGeneration, ModelError> {
    store.verify_selection(None).map(VerifiedGeneration)
}

#[cfg(feature = "granite-candidate")]
pub(super) fn verified_generation_for_granite(
    store: &ModelStore,
) -> Result<VerifiedGeneration, ModelError> {
    verified_generation(store)
}

pub(super) fn install_selected(
    store: &ModelStore,
    source: &Path,
    artifacts: &[ModelArtifact],
) -> Result<(), ModelError> {
    install_inner(store, source, artifacts, |_| {})
}

fn open_exact_files(
    dir: &File,
    pins: &[ModelArtifact],
) -> Result<Vec<(OsString, File)>, ModelError> {
    check_inventory(dir, pins)?;
    let mut files = Vec::with_capacity(pins.len());
    for pin in pins {
        let mut file = openat(
            dir,
            pin.path.as_os_str(),
            libc::O_RDONLY | libc::O_NONBLOCK,
            0,
        )
        .map_err(|_| ModelError::Verification)?;
        private_file_mode(&file, artifact_mode(pin))?;
        if !hash_file(&file, pin)? {
            return Err(ModelError::Verification);
        }
        file.rewind().map_err(|_| ModelError::Io)?;
        files.push((pin.path.as_os_str().to_owned(), file));
    }
    Ok(files)
}
fn check_inventory(dir: &File, pins: &[ModelArtifact]) -> Result<(), ModelError> {
    // procfs exposes this already-open descriptor, not a user-supplied pathname.
    let mut names = HashSet::new();
    for entry in
        fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd())).map_err(|_| ModelError::Io)?
    {
        names.insert(entry.map_err(|_| ModelError::Io)?.file_name());
    }
    if names.len() != pins.len() || !pins.iter().all(|p| names.contains(p.path.as_os_str())) {
        return Err(ModelError::Verification);
    }
    Ok(())
}

fn open_exact_files_parallel(
    dir: &File,
    pins: &[ModelArtifact],
    names: Option<&[&str]>,
) -> Result<Vec<(OsString, File)>, ModelError> {
    check_inventory(dir, pins)?;
    let mut pending = Vec::with_capacity(pins.len());
    for (index, pin) in pins.iter().enumerate() {
        let file = openat(
            dir,
            pin.path.as_os_str(),
            libc::O_RDONLY | libc::O_NONBLOCK,
            0,
        )
        .map_err(|_| ModelError::Verification)?;
        private_file_mode(&file, artifact_mode(pin))?;
        if names.is_some_and(|wanted| {
            !wanted
                .iter()
                .any(|name| pin.path.as_os_str() == OsStr::new(name))
        }) {
            continue;
        }
        let size = file.metadata().map_err(|_| ModelError::Io)?.len();
        pending.push((size, index, pin, file));
    }
    let expected = names.map_or(pins.len(), |wanted| wanted.len());
    if pending.is_empty() || pending.len() != expected {
        return Err(ModelError::Verification);
    }
    pending.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(4)
        .min(pending.len());
    let mut groups: Vec<Vec<_>> = (0..workers).map(|_| Vec::new()).collect();
    let mut bytes = vec![0u128; workers];
    for item in pending {
        let i = (0..workers)
            .min_by_key(|&i| (bytes[i], i))
            .ok_or(ModelError::Verification)?;
        bytes[i] += item.0 as u128;
        groups[i].push(item);
    }
    let mut results = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        let mut failed = false;
        for group in groups {
            match std::thread::Builder::new().spawn_scoped(scope, move || {
                let mut completed = Vec::with_capacity(group.len());
                for (_, index, pin, mut file) in group {
                    if !hash_file(&file, pin)? {
                        return Err(ModelError::Verification);
                    }
                    file.rewind().map_err(|_| ModelError::Io)?;
                    completed.push((index, pin.path.as_os_str().to_owned(), file));
                }
                Ok::<_, ModelError>(completed)
            }) {
                Ok(h) => handles.push(h),
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        let mut completed = Vec::new();
        for h in handles {
            match h.join() {
                Ok(Ok(mut group)) => completed.append(&mut group),
                _ => failed = true,
            }
        }
        if failed {
            Err(ModelError::Verification)
        } else {
            Ok(completed)
        }
    })?;
    if results.len() != expected {
        return Err(ModelError::Verification);
    }
    results.sort_by_key(|(index, _, _)| *index);
    Ok(results
        .into_iter()
        .map(|(_, name, file)| (name, file))
        .collect())
}
pub(super) fn list(store: &ModelStore) -> Result<Vec<ModelStatus<'_>>, ModelError> {
    let (parent, name) = parent(store)?;
    let _lock = Lock::take(&parent, false)?;
    let dir = match openat(&parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0) {
        Ok(dir) => {
            private_dir(&dir)?;
            Some(dir)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(ModelError::Verification),
    };
    store
        .manifest
        .artifacts
        .iter()
        .map(|artifact| {
            let verified = match dir.as_ref().map(|dir| {
                openat(
                    dir,
                    artifact.path.as_os_str(),
                    libc::O_RDONLY | libc::O_NONBLOCK,
                    0,
                )
            }) {
                Some(Ok(file)) if private_file_mode(&file, artifact_mode(artifact)).is_ok() => {
                    hash_file(&file, artifact)?
                }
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
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(artifact_mode(
            pin,
        )))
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
        self.verified_generation().map(drop)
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
    let source_meta = source.metadata().map_err(|_| ModelError::Io)?;
    let parent_meta = parent.metadata().map_err(|_| ModelError::Io)?;
    if (source_meta.dev(), source_meta.ino()) == (parent_meta.dev(), parent_meta.ino()) {
        return Err(ModelError::Verification);
    }
    let _lock = Lock::take(&parent, true)?;
    match generation(&parent, name) {
        Ok(dir) => {
            let m = dir.metadata().map_err(|_| ModelError::Io)?;
            if (source_meta.dev(), source_meta.ino()) == (m.dev(), m.ino()) {
                return Err(ModelError::Verification);
            }
            open_exact_files(&dir, &store.manifest.artifacts)?;
            return parent.sync_all().map_err(|_| ModelError::Io);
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
    let mut reserved = None;
    for _ in 0..128 {
        let name = CString::new(format!(
            ".vold-stage-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ))
        .map_err(|_| ModelError::Io)?;
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } == 0 {
            reserved = Some(name);
            break;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists {
            return Err(ModelError::Io);
        }
    }
    let stage_name = reserved.ok_or(ModelError::Io)?;
    let dir = match openat(
        &parent,
        OsStr::from_bytes(stage_name.as_bytes()),
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
    ) {
        Ok(dir) => dir,
        Err(_) => {
            unsafe {
                libc::unlinkat(parent.as_raw_fd(), stage_name.as_ptr(), libc::AT_REMOVEDIR);
            }
            return Err(ModelError::Io);
        }
    };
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
    for artifact in &store.manifest.artifacts {
        copy_file(&source, &stage.dir, artifact, &mut stage.files)?;
    }
    open_exact_files(&stage.dir, &store.manifest.artifacts)?;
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
    parent.sync_all().map_err(|_| ModelError::PublishedSync)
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
    fn startup_worker_can_only_access_its_own_verified_files() {
        let root = std::env::temp_dir().join(format!("vold-subset-{}", std::process::id()));
        let path = root.join("models");
        fs::create_dir_all(&path).unwrap();
        for dir in [&root, &path] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let manifest =
            MANIFEST.to_owned() + &MANIFEST.replace("one", "two").replace("fixture", "other");
        for name in ["one", "two"] {
            fs::write(path.join(name), b"abc").unwrap();
            fs::set_permissions(path.join(name), fs::Permissions::from_mode(0o600)).unwrap();
        }
        let store = ModelStore::new(path.clone(), Manifest::parse(&manifest).unwrap());
        for bad in [&[][..], &["missing"], &["one", "one"], &["one/"]] {
            assert!(store.verified_assets(bad).is_err());
        }
        let worker = store.verified_assets(&["one"]).unwrap();
        assert!(worker.artifact_fd(OsStr::new("one")).is_some());
        assert!(worker.artifact_fd(OsStr::new("two")).is_none());
        fs::write(path.join("one"), b"bad").unwrap();
        assert!(store.verified_assets(&["one"]).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn startup_verifies_only_vad_bytes_but_checks_whole_inventory() {
        let root = std::env::temp_dir().join(format!("vold-vad-{}", std::process::id()));
        let path = root.join("models");
        fs::create_dir_all(&path).unwrap();
        for dir in [&root, &path] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut manifest = String::new();
        let names = [
            "libonnxruntime.so.1.22.0",
            "silero_vad-v5.1.2.onnx",
            "worker",
        ];
        for name in names {
            manifest.push_str(&MANIFEST.replace("fixture", name).replace("one", name));
            fs::write(path.join(name), b"abc").unwrap();
            fs::set_permissions(path.join(name), fs::Permissions::from_mode(0o600)).unwrap();
        }
        let store = ModelStore::new(path.clone(), Manifest::parse(&manifest).unwrap());
        store.verified_generation().unwrap();
        fs::write(path.join("worker"), b"bad").unwrap();
        assert!(store.verified_generation().is_err());
        let vad = store
            .verified_vad()
            .expect("worker bytes are verified by workers");
        assert!(vad.artifact_fd(OsStr::new("worker")).is_none());
        for name in &names[..2] {
            let fd = vad.artifact_fd(OsStr::new(name)).unwrap();
            assert_eq!(
                fs::read(format!("/proc/self/fd/{}", fd.as_raw_fd())).unwrap(),
                b"abc"
            );
            fs::write(path.join(name), b"bad").unwrap();
            assert!(store.verified_vad().is_err());
            fs::write(path.join(name), b"abc").unwrap();
        }
        fs::write(path.join("extra"), b"abc").unwrap();
        assert!(store.verified_vad().is_err());
        fs::remove_file(path.join("extra")).unwrap();
        fs::set_permissions(path.join("worker"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.verified_vad().is_err());
        drop(vad);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn profile_selection_rejects_existing_other_profile() {
        let home =
            std::env::temp_dir().join(format!("vold-profile-mismatch-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        initialize(&home).unwrap();
        let path = home.join(".config/vold/models.toml");
        let before = fs::read(&path).unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        assert_eq!(
            initialize_profile(
                &home,
                File::sync_all,
                "unused",
                super::super::manifest::Profile::Cuda
            ),
            Err(ModelError::Verification)
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        fs::remove_dir_all(home).unwrap();
    }
    #[test]
    fn initialization_retries_failed_ancestor_and_manifest_syncs() {
        for (fail_at, expected, published) in [
            (".local/share", ModelError::Io, false),
            (".config/vold", ModelError::PublishedSync, true),
        ] {
            let home = std::env::temp_dir()
                .join(format!("vold-init-sync-{}-{published}", std::process::id()));
            fs::create_dir(&home).unwrap();
            let manifest = home.join(".config/vold/models.toml");
            let sync_path =
                |file: &File| fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
            assert_eq!(
                initialize_with_sync(&home, |file| {
                    if sync_path(file) == home.join(fail_at) {
                        Err(std::io::Error::from_raw_os_error(libc::EIO))
                    } else {
                        file.sync_all()
                    }
                }),
                Err(expected),
            );
            assert_eq!(manifest.exists(), published);
            let inode = fs::metadata(&manifest).ok().map(|m| m.ino());

            let synced = std::cell::RefCell::new(Vec::new());
            initialize_with_sync(&home, |file| {
                synced.borrow_mut().push(sync_path(file));
                file.sync_all()
            })
            .unwrap();

            let synced = synced.into_inner();
            assert_eq!(
                synced,
                [
                    home.clone(),
                    home.join(".config"),
                    home.clone(),
                    home.join(".local"),
                    home.join(".local/share"),
                    home.join(".config/vold"),
                ],
            );
            if let Some(inode) = inode {
                assert_eq!(fs::metadata(&manifest).unwrap().ino(), inode);
            }
            assert!(production(&home).is_ok());
            assert_eq!(fs::read_dir(home.join(".config/vold")).unwrap().count(), 1);
            fs::remove_dir_all(home).unwrap();
        }
    }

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
