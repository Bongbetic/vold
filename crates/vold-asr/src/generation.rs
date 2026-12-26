//! Read-only access to the held, independently pinned production generation.
use crate::ProviderError;
use std::{
    ffi::OsStr,
    fs::File,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};
#[cfg(test)]
use vold::models::VerifiedGeneration;
use vold::models::{ModelStore, VerifiedAssets};

pub(crate) const NATIVE_LIBRARIES: &[&str] = &[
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

/// Keeps the verified files and shared installer lock alive for every borrowed path.
pub struct ProductionGeneration {
    guard: VerifiedAssets,
}
impl ProductionGeneration {
    pub fn production(home: &Path) -> Result<Self, ProviderError> {
        if !home.is_absolute() {
            return Err(ProviderError::CudaInitFailed);
        }
        let store = ModelStore::production(home).map_err(|_| {
            crate::diagnostic("generation_store", 0);
            ProviderError::CudaInitFailed
        })?;
        let mut required = NATIVE_LIBRARIES.to_vec();
        required.extend([
            "encoder.fp16.onnx",
            "decoder.fp16.onnx",
            "joiner.fp16.onnx",
            "tokens.txt",
        ]);
        let guard = store.verified_assets(&required).map_err(|_| {
            crate::diagnostic("generation_verify", 0);
            ProviderError::CudaInitFailed
        })?;
        Ok(Self { guard })
    }
    #[cfg(feature = "granite-candidate")]
    pub(crate) fn granite(home: &Path) -> Result<Self, ProviderError> {
        if !home.is_absolute() {
            return Err(ProviderError::CudaInitFailed);
        }
        let store = ModelStore::production(home).map_err(|_| ProviderError::CudaInitFailed)?;
        let guard = store
            .verified_generation_for_granite()
            .map(|generation| generation.into_assets())
            .map_err(|_| ProviderError::CudaInitFailed)?;
        Ok(Self { guard })
    }
    #[cfg(test)]
    fn from_verified(guard: VerifiedGeneration) -> Self {
        Self {
            guard: guard.into_assets(),
        }
    }
    /// Only use the path while this guard is alive. The descriptor pins an inode,
    /// not its bytes against an unrelated same-UID writer.
    pub fn path(&self, name: &str) -> Result<PathBuf, ProviderError> {
        let fd = self
            .guard
            .artifact_fd(OsStr::new(name))
            .ok_or(ProviderError::CudaInitFailed)?;
        let path = PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
        File::open(&path).map_err(|_| ProviderError::CudaInitFailed)?;
        Ok(path)
    }
    /// Populate only an initially empty private loader directory with pinned names.
    pub fn populate_native_view(&self, dir: &Path) -> Result<(), ProviderError> {
        self.populate_view(dir, NATIVE_LIBRARIES)
    }
    fn populate_view(&self, dir: &Path, names: &[&str]) -> Result<(), ProviderError> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let fail = || ProviderError::CudaInitFailed;
        let dir = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(dir)
            .map_err(|_| fail())?;
        let meta = dir.metadata().map_err(|_| fail())?;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o7777 != 0o700 {
            return Err(fail());
        }
        let location = format!("/proc/self/fd/{}", dir.as_raw_fd());
        if std::fs::read_dir(&location)
            .map_err(|_| fail())?
            .next()
            .is_some()
        {
            return Err(fail());
        }
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            if name.contains('/') || name.is_empty() {
                return Err(fail());
            }
            let target = self.path(name)?;
            let target = std::ffi::CString::new(target.as_os_str().as_encoded_bytes())
                .map_err(|_| fail())?;
            let filename = std::ffi::CString::new(*name).map_err(|_| fail())?;
            entries.push((filename, target));
        }
        let mut created: Vec<&std::ffi::CString> = Vec::new();
        for (name, target) in &entries {
            if unsafe { libc::symlinkat(target.as_ptr(), dir.as_raw_fd(), name.as_ptr()) } != 0 {
                for name in created {
                    unsafe {
                        libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0);
                    }
                }
                return Err(fail());
            }
            created.push(name);
        }
        Ok(())
    }
    /// Reopening procfs creates an independent offset, unlike duplicating the fd.
    pub fn open(&self, name: &str) -> Result<File, ProviderError> {
        File::open(self.path(name)?).map_err(|_| ProviderError::CudaInitFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use vold::models::{Manifest, ModelStore};

    const FIXTURE: &str = r#"
[[artifacts]]
name = "graph"
revision = "r1"
filename = "encoder.fp16.onnx"
runtime_version = "1"
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
[[artifacts]]
name = "tokens"
revision = "r1"
filename = "tokens.txt"
runtime_version = "1"
sha256 = "cb8379ac2098aa165029e3938a51da0bcecfc008fd6795f401178647f96c5b34"
"#;
    #[test]
    fn production_rejects_incorrect_manifest() {
        let root =
            std::env::temp_dir().join(format!("vold-asr-wrong-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for path in [&root, &root.join(".config"), &root.join(".config/vold")] {
            std::fs::create_dir(path).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let manifest = root.join(".config/vold/models.toml");
        std::fs::write(&manifest, FIXTURE).unwrap();
        std::fs::set_permissions(&manifest, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(ProductionGeneration::production(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn loader_view_uses_held_descriptors_and_preflights_inventory() {
        let root = std::env::temp_dir().join(format!("vold-asr-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for p in [&root, &root.join("models"), &root.join("loader")] {
            std::fs::create_dir(p).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        for (name, bytes) in [("encoder.fp16.onnx", b"abc"), ("tokens.txt", b"def")] {
            let path = root.join("models").join(name);
            std::fs::write(&path, bytes).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let store = ModelStore::new(root.join("models"), Manifest::parse(FIXTURE).unwrap());
        let generation = ProductionGeneration::from_verified(store.verified_generation().unwrap());
        assert!(generation
            .populate_view(&root.join("loader"), &["tokens.txt", "absent"])
            .is_err());
        assert_eq!(std::fs::read_dir(root.join("loader")).unwrap().count(), 0);
        generation
            .populate_view(&root.join("loader"), &["tokens.txt"])
            .unwrap();
        std::fs::rename(root.join("models"), root.join("original")).unwrap();
        std::fs::create_dir(root.join("models")).unwrap();
        std::fs::write(root.join("models/tokens.txt"), b"replacement").unwrap();
        assert_eq!(
            std::fs::read(root.join("loader/tokens.txt")).unwrap(),
            b"def"
        );
        drop(generation);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn held_descriptors_survive_replacement_and_token_reads_are_independent() {
        let root = std::env::temp_dir().join(format!("vold-asr-generation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for path in [&root, &root.join("models")] {
            std::fs::create_dir(path).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        for (name, bytes) in [("encoder.fp16.onnx", b"abc"), ("tokens.txt", b"def")] {
            let path = root.join("models").join(name);
            std::fs::write(&path, bytes).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let store = ModelStore::new(root.join("models"), Manifest::parse(FIXTURE).unwrap());
        let generation = ProductionGeneration::from_verified(store.verified_generation().unwrap());
        std::fs::rename(root.join("models"), root.join("old-models")).unwrap();
        std::fs::create_dir(root.join("models")).unwrap();
        std::fs::write(root.join("models/encoder.fp16.onnx"), b"different").unwrap();
        assert_eq!(
            std::fs::read(generation.path("encoder.fp16.onnx").unwrap()).unwrap(),
            b"abc"
        );
        for _ in 0..2 {
            let mut data = Vec::new();
            generation
                .open("tokens.txt")
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            assert_eq!(data, b"def");
        }
        assert!(generation.path("missing").is_err());
        assert!(ModelStore::production(&root).is_err());
        drop(generation);
        std::fs::remove_dir_all(root).unwrap();
    }
}
