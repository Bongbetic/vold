//! Parsing and read-only verification. Parsed manifests are not authentication.
use super::{validation::validate_artifacts, ModelArtifact};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelError {
    Verification,
    Io,
}
impl ModelError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Verification => "MODEL_VERIFY_FAILED",
            Self::Io => "MODEL_IO_ERROR",
        }
    }
    pub fn exit_code(self) -> vold_contract::ExitCode {
        match self {
            Self::Verification => vold_contract::ExitCode::ModelVerifyFailed,
            Self::Io => vold_contract::ExitCode::General,
        }
    }
}
impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for ModelError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    artifacts: Vec<Row>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    name: String,
    revision: String,
    filename: String,
    runtime_version: String,
    sha256: String,
}

pub struct Manifest {
    artifacts: Vec<ModelArtifact>,
}
impl Manifest {
    /// Parse an independently trusted manifest. This does not establish provenance.
    pub fn parse(input: &str) -> Result<Self, ModelError> {
        if input.len() > MAX_MANIFEST_BYTES {
            return Err(ModelError::Verification);
        }
        let doc: Document = toml::from_str(input).map_err(|_| ModelError::Verification)?;
        let mut artifacts = Vec::with_capacity(doc.artifacts.len());
        for row in doc.artifacts {
            let hex = row.sha256.as_bytes();
            if hex.len() != 64 || !hex.iter().all(u8::is_ascii_hexdigit) {
                return Err(ModelError::Verification);
            }
            let mut hash = [0; 32];
            for (i, byte) in hash.iter_mut().enumerate() {
                *byte = (hex_value(hex[i * 2]) << 4) | hex_value(hex[i * 2 + 1]);
            }
            artifacts.push(ModelArtifact {
                name: row.name,
                revision: row.revision,
                path: PathBuf::from(row.filename),
                sha256: hash,
                runtime_version: row.runtime_version,
            });
        }
        validate_artifacts(&artifacts).map_err(|_| ModelError::Verification)?;
        Ok(Self { artifacts })
    }
    /// Read one bounded manifest snapshot without following a final symlink.
    pub fn load_production(path: &Path) -> Result<Self, ModelError> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .map_err(|_| ModelError::Verification)?;
        if !file.metadata().map_err(|_| ModelError::Io)?.is_file() {
            return Err(ModelError::Verification);
        }
        let mut bytes = Vec::new();
        file.take((MAX_MANIFEST_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| ModelError::Io)?;
        let input = std::str::from_utf8(&bytes).map_err(|_| ModelError::Verification)?;
        Self::production(input)
    }
    /// The release reference inventory is incomplete; no production manifest can yet be accepted.
    pub fn production(input: &str) -> Result<Self, ModelError> {
        let _ = Self::parse(input)?;
        Err(ModelError::Verification)
    }
    pub fn artifacts(&self) -> &[ModelArtifact] {
        &self.artifacts
    }
}
fn hex_value(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        _ => b - b'A' + 10,
    }
}

pub struct ModelStatus<'a> {
    pub artifact: &'a ModelArtifact,
    pub verified: bool,
}
pub struct ModelStore {
    root: PathBuf,
    manifest: Manifest,
}
impl ModelStore {
    /// The caller must independently trust the supplied pins. Production callers must use `Manifest::production`.
    pub fn new(root: impl Into<PathBuf>, manifest: Manifest) -> Self {
        Self {
            root: root.into(),
            manifest,
        }
    }
    pub fn list(&self) -> Result<Vec<ModelStatus<'_>>, ModelError> {
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&self.root)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    ModelError::Verification
                } else {
                    ModelError::Io
                }
            })?;
        self.manifest
            .artifacts
            .iter()
            .map(|artifact| {
                Ok(ModelStatus {
                    artifact,
                    verified: check(&dir, artifact)?,
                })
            })
            .collect()
    }
    pub fn verify(&self) -> Result<(), ModelError> {
        if self.list()?.iter().all(|item| item.verified) {
            Ok(())
        } else {
            Err(ModelError::Verification)
        }
    }
}
fn check(dir: &File, artifact: &ModelArtifact) -> Result<bool, ModelError> {
    let name =
        CString::new(artifact.path.as_os_str().as_bytes()).map_err(|_| ModelError::Verification)?;
    // Open relative to the pinned directory, without following a final symlink or blocking on a FIFO.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Ok(false);
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    if !file.metadata().map_err(|_| ModelError::Io)?.is_file() {
        return Ok(false);
    }
    let mut digest = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = file.read(&mut buffer).map_err(|_| ModelError::Io)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    Ok(digest.finalize().as_slice() == artifact.sha256)
}
