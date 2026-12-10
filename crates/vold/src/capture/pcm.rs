use super::PcmLease;
use std::ffi::{CString, OsStr};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

#[cfg(test)]
thread_local! { static FAULTS: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) }; }
#[cfg(test)]
fn inject(points: &[&'static str]) {
    FAULTS.with(|faults| *faults.borrow_mut() = points.to_vec());
}
#[cfg(test)]
fn fault(point: &'static str) -> io::Result<()> {
    FAULTS.with(|faults| {
        let mut faults = faults.borrow_mut();
        if let Some(index) = faults.iter().position(|p| *p == point) {
            faults.remove(index);
            Err(io::Error::other(format!("injected {point}")))
        } else {
            Ok(())
        }
    })
}
#[cfg(not(test))]
fn fault(_: &'static str) -> io::Result<()> {
    Ok(())
}

/// A failed PCM write and rollback. The store retains cleanup authority.
pub struct PcmWriteError {
    utterance_id: u64,
    write_error: io::Error,
    cleanup_error: io::Error,
}
impl PcmWriteError {
    pub fn utterance_id(&self) -> u64 {
        self.utterance_id
    }
    pub fn write_error(&self) -> &io::Error {
        &self.write_error
    }
    pub fn cleanup_error(&self) -> &io::Error {
        &self.cleanup_error
    }
}
impl std::fmt::Debug for PcmWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PcmWriteError")
            .field("utterance_id", &self.utterance_id)
            .field("write_error", &self.write_error)
            .field("cleanup_error", &self.cleanup_error)
            .finish()
    }
}
impl std::fmt::Display for PcmWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PCM {} write failed: {}; cleanup failed: {}",
            self.utterance_id, self.write_error, self.cleanup_error
        )
    }
}
impl std::error::Error for PcmWriteError {}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
fn name(s: &OsStr) -> io::Result<CString> {
    CString::new(s.as_bytes()).map_err(|_| invalid("invalid filename"))
}
fn openat(dir: &File, name_: &OsStr, flags: i32, mode: u32) -> io::Result<File> {
    let name_ = name(name_)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name_.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            mode,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn unlinkat(dir: &File, name_: &OsStr) -> io::Result<()> {
    let name_ = name(name_)?;
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name_.as_ptr(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
fn check(file: &File, directory: bool, mode: u32) -> io::Result<()> {
    let m = file.metadata()?;
    if (if directory {
        !m.is_dir()
    } else {
        !m.is_file() || m.nlink() != 1
    }) || m.uid() != uid()
        || m.permissions().mode() & 0o7777 != mode
    {
        return Err(invalid("unsafe private object"));
    }
    Ok(())
}
fn dir(parent: &File, child: &str) -> io::Result<File> {
    let child = OsStr::new(child);
    let cname = name(child)?;
    if unsafe { libc::mkdirat(parent.as_raw_fd(), cname.as_ptr(), 0o700) } < 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    let result = openat(parent, child, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
    check(&result, true, 0o700)?;
    Ok(result)
}
fn attr(file: &File, nonce: Option<&[u8; 16]>) -> io::Result<[u8; 16]> {
    let key = c"user.vold.pcm";
    let mut result = [0u8; 16];
    if let Some(value) = nonce {
        if unsafe {
            libc::fsetxattr(
                file.as_raw_fd(),
                key.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                libc::XATTR_CREATE,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        result = *value;
    } else {
        let n = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                key.as_ptr(),
                result.as_mut_ptr().cast(),
                result.len(),
            )
        };
        if n != 16 {
            return Err(invalid("PCM marker missing or invalid"));
        }
    }
    Ok(result)
}
fn identity(file: &File) -> io::Result<(u64, u64)> {
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}
fn proof(file: &File, nonce: [u8; 16]) -> io::Result<[u8; 32]> {
    let (dev, ino) = identity(file)?;
    let mut result = [0; 32];
    result[..8].copy_from_slice(&dev.to_le_bytes());
    result[8..16].copy_from_slice(&ino.to_le_bytes());
    result[16..].copy_from_slice(&nonce);
    Ok(result)
}
fn verify(dir: &File, basename: &OsStr, file: &File, expected: &[u8; 32]) -> io::Result<()> {
    check(file, false, 0o600)?;
    if proof(file, attr(file, None)?)? != *expected {
        return Err(invalid("PCM ownership proof mismatch"));
    }
    let named = openat(dir, basename, libc::O_RDONLY | libc::O_NONBLOCK, 0)?;
    check(&named, false, 0o600)?;
    if identity(&named)? != identity(file)? {
        return Err(invalid("PCM path changed"));
    }
    Ok(())
}
struct StoreInner {
    tmp: File,
    records: File,
    _lock: File,
    started: AtomicU8,
}
pub struct PcmStore {
    directory: PathBuf,
    inner: Arc<StoreInner>,
    pending: Mutex<Option<Guard>>,
}
impl PcmStore {
    pub fn open(runtime: &Path) -> io::Result<Self> {
        if !runtime.is_absolute() {
            return Err(invalid("runtime directory must be absolute"));
        }
        let mut root = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
            .open("/")?;
        for component in runtime.components() {
            match component {
                std::path::Component::RootDir => (),
                std::path::Component::Normal(name) => {
                    root = openat(&root, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?
                }
                _ => return Err(invalid("unsafe runtime path")),
            }
        }
        check(&root, true, 0o700)?;
        let vold = dir(&root, "vold")?;
        let lock = openat(
            &vold,
            OsStr::new("pcm.lock"),
            libc::O_RDWR | libc::O_CREAT,
            0o600,
        )?;
        check(&lock, false, 0o600)?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let tmp = dir(&vold, "tmp")?;
        let records = dir(&vold, "pcm-records")?;
        Ok(Self {
            directory: runtime.join("vold/tmp"),
            inner: Arc::new(StoreInner {
                tmp,
                records,
                _lock: lock,
                started: AtomicU8::new(0),
            }),
            pending: Mutex::new(None),
        })
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn has_pending_cleanup(&self) -> bool {
        self.pending
            .lock()
            .map(|pending| pending.is_some())
            .unwrap_or(true)
    }
    pub fn retry_pending_cleanup(&self) -> io::Result<()> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("PCM cleanup lock poisoned"))?;
        Self::retry_slot(&mut pending)
    }
    fn retry_slot(pending: &mut Option<Guard>) -> io::Result<()> {
        if let Some(guard) = pending.as_mut() {
            guard.cleanup()?;
            *pending = None;
        }
        Ok(())
    }
    pub fn create(&self, id: u64, samples: &[i16], duration: Duration) -> io::Result<PcmLease> {
        if self.inner.started.load(Ordering::SeqCst) != 2 {
            return Err(invalid("startup sweep required"));
        }
        let mut pending_slot = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("PCM cleanup lock poisoned"))?;
        Self::retry_slot(&mut pending_slot)?;
        let filename = format!("{id}.pcm");
        let recordname = format!("{id}.rec");
        let file = openat(
            &self.inner.tmp,
            OsStr::new(&filename),
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )?;
        check(&file, false, 0o600)?;
        let mut nonce = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        attr(&file, Some(&nonce))?;
        file.sync_all()?;
        self.inner.tmp.sync_all()?;
        let expected = proof(&file, nonce)?;
        let pending = format!(
            ".pending-{id}-{}",
            nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let mut record = openat(
            &self.inner.records,
            OsStr::new(&pending),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )?;
        check(&record, false, 0o600)?;
        record.write_all(&expected)?;
        record.sync_all()?;
        let from = name(OsStr::new(&pending))?;
        let to = name(OsStr::new(&recordname))?;
        if unsafe {
            libc::renameat2(
                self.inner.records.as_raw_fd(),
                from.as_ptr(),
                self.inner.records.as_raw_fd(),
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        self.inner.records.sync_all()?;
        verify(&self.inner.tmp, OsStr::new(&filename), &file, &expected)?;
        let path = self.directory.join(&filename);
        let mut guard = Guard {
            inner: self.inner.clone(),
            filename,
            recordname,
            expected,
            stage: CleanupStage::PcmPresent,
            file: Some(file),
        };
        let result = (|| {
            let file = guard.file.as_mut().expect("file present");
            for sample in samples {
                file.write_all(&sample.to_le_bytes())?;
                fault("pcm_write")?;
            }
            file.flush()
        })();
        if let Err(write_error) = result {
            return match guard.cleanup() {
                Ok(()) => Err(write_error),
                Err(cleanup_error) => {
                    *pending_slot = Some(guard);
                    Err(io::Error::other(PcmWriteError {
                        utterance_id: id,
                        write_error,
                        cleanup_error,
                    }))
                }
            };
        }
        Ok(PcmLease {
            utterance_id: id,
            path,
            post_vad_duration: duration,
            guard: Some(guard),
        })
    }
    pub fn sweep(&self) -> io::Result<()> {
        if self
            .inner
            .started
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(invalid("sweep is startup only"));
        }
        let result = (|| -> io::Result<()> {
            let path = format!("/proc/self/fd/{}", self.inner.records.as_raw_fd());
            let mut first_error = None;
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                let name_ = entry.file_name();
                let Some(text) = name_.to_str() else { continue };
                let Some(id) = text
                    .strip_suffix(".rec")
                    .and_then(|s| s.parse::<u64>().ok())
                else {
                    continue;
                };
                if format!("{id}.rec") != text {
                    continue;
                }
                let result = (|| -> io::Result<()> {
                    let mut rec = openat(
                        &self.inner.records,
                        &name_,
                        libc::O_RDONLY | libc::O_NONBLOCK,
                        0,
                    )?;
                    check(&rec, false, 0o600)?;
                    let mut expected = [0; 32];
                    rec.read_exact(&mut expected)?;
                    let mut extra = [0; 1];
                    if rec.read(&mut extra)? != 0 {
                        return Err(invalid("invalid recovery record"));
                    }
                    let filename = format!("{id}.pcm");
                    let file = match openat(
                        &self.inner.tmp,
                        OsStr::new(&filename),
                        libc::O_RDWR | libc::O_NONBLOCK,
                        0,
                    ) {
                        Ok(file) => file,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            unlinkat(&self.inner.records, &name_)?;
                            self.inner.records.sync_all()?;
                            return Ok(());
                        }
                        Err(e) => return Err(e),
                    };
                    let mut guard = Guard {
                        inner: self.inner.clone(),
                        filename,
                        recordname: text.to_owned(),
                        expected,
                        stage: CleanupStage::PcmPresent,
                        file: Some(file),
                    };
                    guard.cleanup()
                })();
                if let Err(e) = result {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
            if let Some(e) = first_error {
                Err(e)
            } else {
                Ok(())
            }
        })();
        self.inner
            .started
            .store(if result.is_ok() { 2 } else { 0 }, Ordering::SeqCst);
        result
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CleanupStage {
    PcmPresent,
    PcmUnlinked,
    RecordUnlinked,
}
pub(super) struct Guard {
    inner: Arc<StoreInner>,
    filename: String,
    recordname: String,
    expected: [u8; 32],
    stage: CleanupStage,
    file: Option<File>,
}
impl Guard {
    pub(super) fn cleanup(&mut self) -> io::Result<()> {
        if self.stage == CleanupStage::PcmPresent {
            let file = self.file.as_mut().expect("PCM file held while linked");
            verify(
                &self.inner.tmp,
                OsStr::new(&self.filename),
                file,
                &self.expected,
            )?;
            let mut remaining = file.metadata()?.len();
            file.seek(SeekFrom::Start(0))?;
            let zeros = [0; 8192];
            while remaining > 0 {
                let n = remaining.min(zeros.len() as u64) as usize;
                file.write_all(&zeros[..n])?;
                remaining -= n as u64;
            }
            fault("pcm_sync")?;
            file.sync_data()?;
            verify(
                &self.inner.tmp,
                OsStr::new(&self.filename),
                file,
                &self.expected,
            )?;
            fault("pcm_unlink")?;
            unlinkat(&self.inner.tmp, OsStr::new(&self.filename))?;
            self.stage = CleanupStage::PcmUnlinked;
        }
        if self.stage == CleanupStage::PcmUnlinked {
            fault("tmp_sync")?;
            self.inner.tmp.sync_all()?;
            let mut record = openat(
                &self.inner.records,
                OsStr::new(&self.recordname),
                libc::O_RDONLY | libc::O_NONBLOCK,
                0,
            )?;
            check(&record, false, 0o600)?;
            let mut proof = [0u8; 32];
            record.read_exact(&mut proof)?;
            let mut extra = [0u8; 1];
            if proof != self.expected || record.read(&mut extra)? != 0 {
                return Err(invalid("PCM recovery record changed"));
            }
            fault("record_unlink")?;
            unlinkat(&self.inner.records, OsStr::new(&self.recordname))?;
            self.stage = CleanupStage::RecordUnlinked;
        }
        fault("record_sync")?;
        self.inner.records.sync_all()?;
        self.file = None;
        Ok(())
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

#[cfg(test)]
mod fault_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn fixture() -> (PathBuf, PcmStore) {
        let path = std::env::temp_dir().join(format!(
            "vold-pcm-fault-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let store = PcmStore::open(&path).unwrap();
        store.sweep().unwrap();
        (path, store)
    }
    #[test]
    fn failed_write_and_failed_scrub_return_retryable_authority() {
        let (path, store) = fixture();
        inject(&["pcm_write", "pcm_sync"]);
        let error = match store.create(20, &[7; 100], Duration::from_secs(1)) {
            Ok(_) => panic!("expected failure"),
            Err(e) => e,
        };
        assert!(error
            .get_ref()
            .unwrap()
            .downcast_ref::<PcmWriteError>()
            .is_some());
        assert!(store.has_pending_cleanup());
        assert!(store.directory().join("20.pcm").exists());
        store.retry_pending_cleanup().unwrap();
        assert!(!store.directory().join("20.pcm").exists());
        std::fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn cleanup_failures_keep_retry_authority() {
        for (id, point) in [
            "pcm_sync",
            "pcm_unlink",
            "tmp_sync",
            "record_unlink",
            "record_sync",
        ]
        .iter()
        .enumerate()
        {
            let (path, store) = fixture();
            let mut lease = store
                .create(id as u64, &[1, 2, 3], Duration::from_secs(1))
                .unwrap();
            let other = store.directory().join("sentinel");
            std::fs::write(&other, b"keep").unwrap();
            inject(&[point]);
            assert!(lease.cleanup().is_err(), "{point}");
            assert_eq!(std::fs::read(&other).unwrap(), b"keep");
            lease.cleanup().unwrap();
            assert!(!lease.worker_path().exists());
            std::fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn controller_exposes_retryable_failed_write() {
        use crate::capture::{
            Capture, CaptureController, CaptureError, CaptureSource, SourceError, SpeechDetector,
        };
        struct Source;
        impl CaptureSource for Source {
            fn start(&mut self) -> Result<(), SourceError> {
                Ok(())
            }
            fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
                Ok(vec![7; 2400])
            }
            fn cancel(&mut self) -> Result<(), SourceError> {
                Ok(())
            }
        }
        struct Vad;
        impl SpeechDetector for Vad {
            fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
                Ok(samples.to_vec())
            }
        }
        let (path, store) = fixture();
        let mut controller = CaptureController::new(Source, Vad, store);
        controller.start(31).unwrap();
        inject(&["pcm_write", "pcm_sync"]);
        let error = match controller.finish(31) {
            Err(CaptureError::Storage(error)) => error,
            _ => panic!("expected storage failure"),
        };
        assert!(error
            .get_ref()
            .unwrap()
            .downcast_ref::<PcmWriteError>()
            .is_some());
        assert!(controller.has_pending_cleanup());
        controller.retry_pending_cleanup().unwrap();
        assert!(!path.join("vold/tmp/31.pcm").exists());
        std::fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn store_retains_failed_cleanup_even_if_error_is_dropped() {
        let (path, store) = fixture();
        let sentinel = store.directory().join("unrelated");
        std::fs::write(&sentinel, b"keep").unwrap();
        let mut live = store
            .create(98, &[123, 456], Duration::from_secs(1))
            .unwrap();
        inject(&["pcm_write", "pcm_sync", "pcm_sync", "pcm_sync", "pcm_sync"]);
        let error = match store.create(99, &[7; 100], Duration::from_secs(1)) {
            Ok(_) => panic!("expected failure"),
            Err(error) => error,
        };
        drop(error);
        let mut reader = File::open(store.directory().join("99.pcm")).unwrap();
        assert!(store.has_pending_cleanup());
        assert!(store.create(100, &[1], Duration::from_secs(1)).is_err());
        assert!(!store.directory().join("100.pcm").exists());
        assert!(store.retry_pending_cleanup().is_err());
        assert!(store.has_pending_cleanup());
        assert!(store.retry_pending_cleanup().is_err());
        assert!(store.has_pending_cleanup());
        store.retry_pending_cleanup().unwrap();
        assert!(!store.has_pending_cleanup());
        assert!(!store.directory().join("99.pcm").exists());
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, [0, 0]);
        assert_eq!(std::fs::read(live.worker_path()).unwrap(), [123, 0, 200, 1]);
        live.cleanup().unwrap();
        assert_eq!(std::fs::read(sentinel).unwrap(), b"keep");
        std::fs::remove_dir_all(path).unwrap();
    }
}
