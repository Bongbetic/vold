//! Parsing and read-only verification. Parsed manifests are not authentication.
use super::{validation::validate_artifacts, ModelArtifact};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelError {
    Verification,
    Io,
    /// Publication succeeded, but syncing the parent failed; durability is uncertain.
    PublishedSync,
}
impl ModelError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Verification => "MODEL_VERIFY_FAILED",
            Self::Io => "MODEL_IO_ERROR",
            Self::PublishedSync => "MODEL_PUBLISHED_SYNC_FAILED",
        }
    }
    pub fn exit_code(self) -> vold_contract::ExitCode {
        match self {
            Self::Verification => vold_contract::ExitCode::ModelVerifyFailed,
            Self::Io | Self::PublishedSync => vold_contract::ExitCode::General,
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
    pub(super) artifacts: Vec<ModelArtifact>,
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
        Self::read_production(&file)
    }
    pub(super) fn read_production(file: &File) -> Result<Self, ModelError> {
        let mut bytes = Vec::new();
        file.take((MAX_MANIFEST_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| ModelError::Io)?;
        let input = std::str::from_utf8(&bytes).map_err(|_| ModelError::Verification)?;
        Self::production(input)
    }
    /// Accept only the complete independent release profile, regardless of row order.
    pub fn production(input: &str) -> Result<Self, ModelError> {
        let candidate = Self::parse(input)?;
        let reference = Self::parse(include_str!("../../../../models/reference-models.toml"))?;
        if super::transaction::same(&reference.artifacts, &candidate.artifacts) {
            Ok(candidate)
        } else {
            Err(ModelError::Verification)
        }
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

/// Per-file result only; call `ModelStore::verify` for exact whole-generation validity.
pub struct ModelStatus<'a> {
    pub artifact: &'a ModelArtifact,
    pub verified: bool,
}
pub struct ModelStore {
    pub(super) root: PathBuf,
    pub(super) manifest: Manifest,
}
impl ModelStore {
    /// The caller must independently trust the supplied pins. Production callers must use `Manifest::production`.
    pub fn new(root: impl Into<PathBuf>, manifest: Manifest) -> Self {
        Self {
            root: root.into(),
            manifest,
        }
    }
    /// Explicitly create private per-user paths and the independent release manifest.
    pub fn initialize(home: &Path) -> Result<(), ModelError> {
        super::transaction::initialize(home)
    }
    /// Open an initialized per-user store without creating or changing any files.
    pub fn production(home: &Path) -> Result<Self, ModelError> {
        super::transaction::production(home)
    }
    /// Lists every expected pin, including missing files; this does not validate inventory.
    pub fn list(&self) -> Result<Vec<ModelStatus<'_>>, ModelError> {
        super::transaction::list(self)
    }
    /// Check all of this store's pins and retain the checked files and shared lock.
    pub fn verified_generation(&self) -> Result<super::VerifiedGeneration, ModelError> {
        super::transaction::verified_generation(self)
    }
    pub fn verify(&self) -> Result<(), ModelError> {
        super::ModelProvisioner::verify(self, &self.manifest.artifacts)
    }
}
pub(super) fn hash_file(mut file: &File, artifact: &ModelArtifact) -> Result<bool, ModelError> {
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
