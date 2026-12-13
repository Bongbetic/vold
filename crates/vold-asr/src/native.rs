//! Native runtime identity checks.
use crate::ProviderError;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Identity {
    device: u64,
    inode: u64,
}

fn check_pinned_maps(
    maps: &str,
    expected: &HashMap<String, Identity>,
    required: &HashSet<Identity>,
) -> Result<(), ProviderError> {
    let mut seen = HashSet::new();
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let _address = fields.next().ok_or(ProviderError::CudaInitFailed)?;
        let _permissions = fields.next().ok_or(ProviderError::CudaInitFailed)?;
        let _offset = fields.next().ok_or(ProviderError::CudaInitFailed)?;
        let dev = fields.next().ok_or(ProviderError::CudaInitFailed)?;
        let inode = fields
            .next()
            .ok_or(ProviderError::CudaInitFailed)?
            .parse::<u64>()
            .map_err(|_| ProviderError::CudaInitFailed)?;
        let Some(path) = fields.next() else { continue };
        let Some((major, minor)) = dev.split_once(':') else {
            return Err(ProviderError::CudaInitFailed);
        };
        let major = u32::from_str_radix(major, 16).map_err(|_| ProviderError::CudaInitFailed)?;
        let minor = u32::from_str_radix(minor, 16).map_err(|_| ProviderError::CudaInitFailed)?;
        let identity = Identity {
            device: libc::makedev(major, minor),
            inode,
        };
        if required.contains(&identity) {
            seen.insert(identity);
        }
        if let Some(name) = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
        {
            if let Some(pin) = expected.get(name) {
                if *pin != identity {
                    return Err(ProviderError::CudaInitFailed);
                }
            }
        }
    }
    if !required.is_subset(&seen) {
        return Err(ProviderError::CudaInitFailed);
    }
    Ok(())
}

fn check_cuda_provider_maps(
    maps: &str,
    expected: &HashMap<String, Identity>,
    required: &HashSet<Identity>,
) -> Result<(), ProviderError> {
    let provider = expected
        .get("libonnxruntime_providers_cuda.so")
        .ok_or(ProviderError::CudaInitFailed)?;
    let mut with_provider = required.clone();
    with_provider.insert(*provider);
    check_pinned_maps(maps, expected, &with_provider)
}

use crate::generation::{ProductionGeneration, NATIVE_LIBRARIES};
use libloading::os::unix::Library;
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

// Preload dependency leaves before consumers. Keep these handles for the process
// lifetime, even when a later initialization step fails.
const LOAD_ORDER: &[&str] = &[
    "libnvJitLink.so.12",
    "libnvrtc-builtins.so.12.8",
    "libnvrtc-builtins.alt.so.12.8",
    "libnvrtc.so.12",
    "libnvrtc.alt.so.12",
    "libcudart.so.12",
    "libcublasLt.so.12",
    "libcublas.so.12",
    "libcufft.so.11",
    "libcurand.so.10",
    "libcudnn_graph.so.9",
    "libcudnn_ops.so.9",
    "libcudnn_adv.so.9",
    "libcudnn_cnn.so.9",
    "libcudnn_engines_precompiled.so.9",
    "libcudnn_engines_runtime_compiled.so.9",
    "libcudnn_heuristic.so.9",
    "libcudnn.so.9",
    "libonnxruntime.so.1.22.0",
    "libonnxruntime_providers_shared.so",
];
fn load_native(path: &Path) -> Result<Library, ProviderError> {
    if !path.is_absolute() {
        return Err(ProviderError::CudaInitFailed);
    }
    unsafe { Library::open(Some(path), libc::RTLD_NOW | libc::RTLD_GLOBAL) }
        .map_err(|_| ProviderError::CudaInitFailed)
}
pub(crate) struct NativeRuntime {
    pub(crate) generation: Option<ProductionGeneration>,
    home: PathBuf,
    view: PathBuf,
    handles: Vec<Library>,
    expected: HashMap<String, Identity>,
    required: HashSet<Identity>,
    ready: bool,
    granite: bool,
}
impl NativeRuntime {
    fn initialize(home: &Path, view: &Path, granite: bool) -> Self {
        let mut this = Self {
            generation: None,
            home: home.into(),
            view: view.into(),
            handles: Vec::new(),
            expected: HashMap::new(),
            required: HashSet::new(),
            ready: false,
            granite,
        };
        let result = (|| -> Result<(), ProviderError> {
            #[cfg(feature = "granite-candidate")]
            let generation = if granite {
                ProductionGeneration::granite(home)?
            } else {
                ProductionGeneration::production(home)?
            };
            #[cfg(not(feature = "granite-candidate"))]
            let generation = ProductionGeneration::production(home)?;
            for (index, name) in NATIVE_LIBRARIES.iter().enumerate() {
                let path = generation
                    .path(name)
                    .inspect_err(|_| crate::diagnostic("artifact_path", index + 1))?;
                let meta = std::fs::metadata(path).map_err(|_| {
                    crate::diagnostic("artifact_metadata", index + 1);
                    ProviderError::CudaInitFailed
                })?;
                let id = Identity {
                    device: meta.dev(),
                    inode: meta.ino(),
                };
                if this.expected.values().any(|other| *other == id) {
                    crate::diagnostic("artifact_duplicate", index + 1);
                    return Err(ProviderError::CudaInitFailed);
                }
                this.expected.insert((*name).into(), id);
            }
            generation
                .populate_native_view(view)
                .inspect_err(|_| crate::diagnostic("native_view", 0))?;
            this.generation = Some(generation);
            this.verify_at(0)?;
            for (index, name) in LOAD_ORDER.iter().enumerate() {
                let path = view.join(name);
                let lib = load_native(&path)
                    .inspect_err(|_| crate::diagnostic("native_load", index + 1))?;
                this.handles.push(lib);
                this.required.insert(
                    *this
                        .expected
                        .get(*name)
                        .ok_or(ProviderError::CudaInitFailed)?,
                );
                this.verify_at(index + 1)?;
            }
            Ok(())
        })();
        this.ready = result.is_ok();
        this
    }
    pub(crate) fn verify(&self) -> Result<(), ProviderError> {
        self.verify_at(0)
    }
    pub(crate) fn verify_candidate(&self) -> Result<(), ProviderError> {
        let maps = std::fs::read_to_string("/proc/self/maps").map_err(|_| {
            crate::diagnostic("maps_read", 0);
            ProviderError::CudaInitFailed
        })?;
        check_cuda_provider_maps(&maps, &self.expected, &self.required)
            .inspect_err(|_| crate::diagnostic("maps_cuda_provider", 0))?;
        verify_system_mappings(&maps, &self.expected)
            .inspect_err(|_| crate::diagnostic("maps_system", 0))
    }

    fn verify_at(&self, component: usize) -> Result<(), ProviderError> {
        let maps = std::fs::read_to_string("/proc/self/maps").map_err(|_| {
            crate::diagnostic("maps_read", component);
            ProviderError::CudaInitFailed
        })?;
        check_pinned_maps(&maps, &self.expected, &self.required)
            .inspect_err(|_| crate::diagnostic("maps_pinned", component))?;
        verify_system_mappings(&maps, &self.expected)
            .inspect_err(|_| crate::diagnostic("maps_system", component))
    }
}
fn verify_system_mappings(
    maps: &str,
    pinned: &HashMap<String, Identity>,
) -> Result<(), ProviderError> {
    let exe = std::fs::metadata("/proc/self/exe").map_err(|_| ProviderError::CudaInitFailed)?;
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let _address = fields.next().ok_or(ProviderError::CudaInitFailed)?;
        let perms = fields.next().ok_or(ProviderError::CudaInitFailed)?;
        let _offset = fields.next();
        let dev = fields.next().ok_or(ProviderError::CudaInitFailed)?;
        let inode = fields
            .next()
            .ok_or(ProviderError::CudaInitFailed)?
            .parse::<u64>()
            .map_err(|_| ProviderError::CudaInitFailed)?;
        let Some(path) = fields.next() else { continue };
        if !perms.contains('x') || !path.starts_with('/') {
            continue;
        }
        let (a, b) = dev.split_once(':').ok_or(ProviderError::CudaInitFailed)?;
        let id = Identity {
            device: libc::makedev(
                u32::from_str_radix(a, 16).map_err(|_| ProviderError::CudaInitFailed)?,
                u32::from_str_radix(b, 16).map_err(|_| ProviderError::CudaInitFailed)?,
            ),
            inode,
        };
        if id
            == (Identity {
                device: exe.dev(),
                inode: exe.ino(),
            })
            || pinned.values().any(|pin| *pin == id)
        {
            continue;
        }
        let path = Path::new(path);
        let canonical = std::fs::canonicalize(path).map_err(|_| ProviderError::CudaInitFailed)?;
        if !canonical.starts_with("/usr/lib") {
            return Err(ProviderError::CudaInitFailed);
        }
        let meta = std::fs::metadata(&canonical).map_err(|_| ProviderError::CudaInitFailed)?;
        if !meta.is_file()
            || meta.uid() != 0
            || meta.mode() & 0o022 != 0
            || meta.dev() != id.device
            || meta.ino() != id.inode
        {
            return Err(ProviderError::CudaInitFailed);
        }
        for ancestor in canonical.ancestors().skip(1) {
            let meta = std::fs::metadata(ancestor).map_err(|_| ProviderError::CudaInitFailed)?;
            if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
                return Err(ProviderError::CudaInitFailed);
            }
        }
    }
    Ok(())
}
pub(crate) fn runtime(home: &Path, view: &Path) -> Result<&'static NativeRuntime, ProviderError> {
    runtime_with(home, view, false)
}
#[cfg(feature = "granite-candidate")]
pub(crate) fn granite_runtime(
    home: &Path,
    view: &Path,
) -> Result<&'static NativeRuntime, ProviderError> {
    runtime_with(home, view, true)
}
fn runtime_with(
    home: &Path,
    view: &Path,
    granite: bool,
) -> Result<&'static NativeRuntime, ProviderError> {
    static RUNTIME: OnceLock<NativeRuntime> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| NativeRuntime::initialize(home, view, granite));
    if !runtime.ready || runtime.home != home || runtime.view != view || runtime.granite != granite
    {
        return Err(ProviderError::CudaInitFailed);
    }
    runtime.verify()?;
    Ok(runtime)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subprocess_loads_sonameless_library_through_descriptor_view() {
        use std::os::{
            fd::AsRawFd,
            unix::fs::{symlink, MetadataExt},
        };
        if let Some(root) = std::env::var_os("VOLD_LOADER_TEST_ROOT") {
            let root = PathBuf::from(root);
            let file = std::fs::File::open(root.join("fixture.so")).unwrap();
            let metadata = file.metadata().unwrap();
            symlink(
                format!("/proc/self/fd/{}", file.as_raw_fd()),
                root.join("view/fixture.so"),
            )
            .unwrap();
            let loaded = load_native(&root.join("view/fixture.so")).unwrap();
            let f: libloading::os::unix::Symbol<unsafe extern "C" fn() -> i32> =
                unsafe { loaded.get(b"answer\0") }.unwrap();
            assert_eq!(unsafe { f() }, 42);
            let by_name =
                unsafe { Library::open(Some("fixture.so"), libc::RTLD_NOW | libc::RTLD_GLOBAL) }
                    .unwrap();
            let again: libloading::os::unix::Symbol<unsafe extern "C" fn() -> i32> =
                unsafe { by_name.get(b"answer\0") }.unwrap();
            assert_eq!(unsafe { again() }, 42);
            let id = Identity {
                device: metadata.dev(),
                inode: metadata.ino(),
            };
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
            assert!(check_pinned_maps(
                &maps,
                &HashMap::from([("fixture.so".into(), id)]),
                &HashSet::from([id])
            )
            .is_ok());
            return;
        }
        let root = std::env::temp_dir().join(format!("vold-native-dso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("view")).unwrap();
        std::fs::write(root.join("fixture.c"), "int answer(void) { return 42; }\n").unwrap();
        let status = std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(root.join("fixture.so"))
            .arg(root.join("fixture.c"))
            .status()
            .unwrap();
        assert!(status.success());
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native::tests::subprocess_loads_sonameless_library_through_descriptor_view",
            ])
            .env_clear()
            .env("VOLD_LOADER_TEST_ROOT", &root)
            .env("LD_LIBRARY_PATH", root.join("view"))
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cuda_provider_must_be_mapped_before_readiness() {
        assert!(NATIVE_LIBRARIES.contains(&"libonnxruntime_providers_cuda.so"));
        assert!(!LOAD_ORDER.contains(&"libonnxruntime_providers_cuda.so"));
        let provider = Identity {
            device: libc::makedev(8, 1),
            inode: 202,
        };
        let core = Identity {
            device: libc::makedev(8, 1),
            inode: 101,
        };
        let expected = HashMap::from([
            ("libonnxruntime_providers_cuda.so".to_owned(), provider),
            ("core.so".to_owned(), core),
        ]);
        let required = HashSet::from([core]);
        let before = "100-200 r-xp 0 08:01 101 /private/core.so\n";
        let after =
            format!("{before}200-300 r-xp 0 08:01 202 /private/libonnxruntime_providers_cuda.so\n");
        assert!(check_cuda_provider_maps(before, &expected, &required).is_err());
        assert!(check_cuda_provider_maps(&after, &expected, &required).is_ok());
        assert!(check_cuda_provider_maps(
            &after.replace("08:01 202", "08:01 303"),
            &expected,
            &required
        )
        .is_err());
        let extra =
            format!("{after}300-400 r-xp 0 08:01 404 /other/libonnxruntime_providers_cuda.so\n");
        assert!(check_cuda_provider_maps(&extra, &expected, &required).is_err());
    }
    #[test]
    fn accepts_exact_mappings_and_rejects_missing_or_substituted_identity() {
        let one = Identity {
            device: libc::makedev(8, 1),
            inode: 101,
        };
        let two = Identity {
            device: libc::makedev(8, 1),
            inode: 202,
        };
        let expected = HashMap::from([("liba.so".into(), one), ("libb.so".into(), two)]);
        let required = HashSet::from([one, two]);
        let good = "100-200 r-xp 0 08:01 101 /private/liba.so\n200-300 r-xp 0 08:01 202 /private/libb.so\n";
        assert!(check_pinned_maps(good, &expected, &required).is_ok());
        assert!(check_pinned_maps(good.lines().next().unwrap(), &expected, &required).is_err());
        assert!(check_pinned_maps(
            &good.replace("08:01 202", "08:01 303"),
            &expected,
            &required
        )
        .is_err());
        assert!(check_pinned_maps(
            &format!("{good}300-400 r-xp 0 08:01 404 /other/liba.so\n"),
            &expected,
            &required
        )
        .is_err());
    }
}
