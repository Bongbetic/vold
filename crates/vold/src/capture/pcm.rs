use super::PcmLease;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
fn private_dir(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.uid() != uid() || m.permissions().mode() & 0o7777 != 0o700 {
        return Err(invalid("runtime directory must be owned and private"));
    }
    Ok(())
}
fn ensure_dir(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    private_dir(path)
}
fn open_owned(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file()
        || m.uid() != uid()
        || m.nlink() != 1
        || m.permissions().mode() & 0o7777 != 0o600
    {
        return Err(invalid("PCM file is not an owned private regular file"));
    }
    Ok(file)
}

pub struct PcmStore {
    directory: PathBuf,
}
impl PcmStore {
    pub fn open(runtime: &Path) -> io::Result<Self> {
        private_dir(runtime)?;
        let vold = runtime.join("vold");
        ensure_dir(&vold)?;
        let directory = vold.join("tmp");
        ensure_dir(&directory)?;
        Ok(Self { directory })
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn create(
        &self,
        utterance_id: u64,
        samples: &[i16],
        duration: Duration,
    ) -> io::Result<PcmLease> {
        private_dir(&self.directory)?;
        let path = self.directory.join(format!("{utterance_id}.pcm"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let mut guard = Guard {
            path: path.clone(),
            file: Some(file),
        };
        let result = (|| {
            let file = guard.file.as_mut().expect("file present");
            for sample in samples {
                file.write_all(&sample.to_le_bytes())?;
            }
            file.flush()
        })();
        if let Err(e) = result {
            let _ = guard.cleanup();
            return Err(e);
        }
        Ok(PcmLease {
            utterance_id,
            path,
            post_vad_duration: duration,
            guard: Some(guard),
        })
    }
    pub fn sweep(&self) -> io::Result<()> {
        private_dir(&self.directory)?;
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(id) = name.strip_suffix(".pcm") else {
                continue;
            };
            if id.is_empty()
                || !id.bytes().all(|b| b.is_ascii_digit())
                || id.parse::<u64>().is_err()
                || id.parse::<u64>().unwrap().to_string() != id
            {
                continue;
            }
            let file = open_owned(&entry.path())?;
            Guard {
                path: entry.path(),
                file: Some(file),
            }
            .cleanup()?;
        }
        Ok(())
    }
}
pub(super) struct Guard {
    path: PathBuf,
    file: Option<File>,
}
impl Guard {
    pub(super) fn cleanup(&mut self) -> io::Result<()> {
        let Some(file) = self.file.as_mut() else {
            return Ok(());
        };
        let original = file.metadata()?;
        let mut remaining = original.len();
        file.seek(SeekFrom::Start(0))?;
        let zeros = [0u8; 8192];
        while remaining > 0 {
            let count = remaining.min(zeros.len() as u64) as usize;
            file.write_all(&zeros[..count])?;
            remaining -= count as u64;
        }
        file.sync_data()?;
        let current = fs::symlink_metadata(&self.path)?;
        if !current.is_file()
            || current.dev() != original.dev()
            || current.ino() != original.ino()
            || file.metadata()?.nlink() != 1
        {
            return Err(invalid("PCM path changed during lease"));
        }
        fs::remove_file(&self.path)?;
        self.file = None;
        Ok(())
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}
