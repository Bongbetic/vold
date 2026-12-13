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
    pub(super) profile: Profile,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Profile {
    Untrusted,
    Cpu,
    Cuda,
}

const LLAMA_NAMES: &[&str] = &[
    "qwen-cleanup",
    "llama-server",
    "libggml-base.so.0",
    "libggml-cpu.so.0",
    "libggml.so.0",
    "libllama-common.so.0",
    "libllama-server-impl.so",
    "libllama.so.0",
    "libmtmd.so.0",
];
const CUDA_REQUIRED: &[&str] = &[
    "qwen-cleanup",
    "llama-server",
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

fn cuda_document(base: &str, overlay: &str) -> Result<String, ModelError> {
    let extra = Manifest::parse(overlay)?;
    if !CUDA_REQUIRED
        .iter()
        .all(|name| extra.artifacts.iter().any(|a| a.name == *name))
    {
        return Err(ModelError::Verification);
    }
    let mut result = String::new();
    for block in base.split("[[artifacts]]").skip(1) {
        let row = format!("[[artifacts]]{block}");
        let parsed = Manifest::parse(&row)?;
        if !LLAMA_NAMES.contains(&parsed.artifacts[0].name.as_str()) {
            result.push_str(&row);
        }
    }
    result.push_str(overlay);
    Manifest::parse(&result)?;
    Ok(result)
}
impl Manifest {
    /// Return the exact embedded release document, only if the selected profile is complete.
    pub fn embedded_document(cuda: bool) -> Result<String, ModelError> {
        if cuda {
            Self::cuda_document()
        } else {
            Ok(include_str!("../../../../models/reference-models.toml").to_owned())
        }
    }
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
        Ok(Self {
            artifacts,
            profile: Profile::Untrusted,
        })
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
        let mut candidate = Self::parse(input)?;
        let reference = Self::parse(include_str!("../../../../models/reference-models.toml"))?;
        if super::transaction::same(&reference.artifacts, &candidate.artifacts) {
            candidate.profile = Profile::Cpu;
            return Ok(candidate);
        }
        if let Ok(document) = Self::cuda_document() {
            let reference = Self::parse(&document)?;
            if super::transaction::same(&reference.artifacts, &candidate.artifacts) {
                candidate.profile = Profile::Cuda;
                return Ok(candidate);
            }
        }
        Err(ModelError::Verification)
    }
    pub(super) fn cuda_document() -> Result<String, ModelError> {
        cuda_document(
            include_str!("../../../../models/reference-models.toml"),
            include_str!("../../../../models/qwen-cuda-overlay.toml"),
        )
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
    /// Select the separately pinned CUDA generation for a fresh home.
    pub fn initialize_cuda(home: &Path) -> Result<(), ModelError> {
        super::transaction::initialize_cuda(home)
    }
    /// Install the exact authenticated profile already selected for this home.
    pub fn install_selected_from_dir(&mut self, source: &Path) -> Result<(), ModelError> {
        if self.manifest.profile == Profile::Untrusted {
            return Err(ModelError::Verification);
        }
        let pins = &self.manifest.artifacts;
        super::transaction::install_selected(self, source, pins)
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
    /// Candidate-only equivalent verification with bounded parallel hashing.
    #[cfg(feature = "granite-candidate")]
    pub fn verified_generation_for_granite(&self) -> Result<super::VerifiedGeneration, ModelError> {
        super::transaction::verified_generation_for_granite(self)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_overlay() -> String {
        CUDA_REQUIRED.iter().map(|name| format!(
            "[[artifacts]]\nname = \"{name}\"\nfilename = \"{name}\"\nrevision = \"fixture\"\nruntime_version = \"fixture\"\nsha256 = \"{}\"\n",
            "11".repeat(32)
        )).collect()
    }

    #[test]
    fn cuda_overlay_requires_complete_set_and_preserves_other_pins() {
        let base = include_str!("../../../../models/reference-models.toml");
        let overlay = fixture_overlay();
        let document = cuda_document(base, &overlay).unwrap();
        let composed = Manifest::parse(&document).unwrap();
        let original = Manifest::parse(base).unwrap();
        for pin in original
            .artifacts
            .iter()
            .filter(|a| !LLAMA_NAMES.contains(&a.name.as_str()))
        {
            let kept = composed
                .artifacts
                .iter()
                .find(|a| a.name == pin.name)
                .unwrap();
            assert!(super::super::transaction::same(
                std::slice::from_ref(pin),
                std::slice::from_ref(kept)
            ));
        }
        assert_eq!(
            composed.artifacts.len(),
            original.artifacts.len() - LLAMA_NAMES.len() + CUDA_REQUIRED.len()
        );
        assert!(Manifest::production(&document).is_err());
        assert!(cuda_document(base, "[[artifacts]]\nname = \"partial\"\n").is_err());
        assert!(cuda_document(
            base,
            &overlay.replace("name = \"libggml-cuda.so.0\"", "name = \"missing\"")
        )
        .is_err());
        assert!(cuda_document(base, &(overlay.clone() + &overlay)).is_err());
    }
}
