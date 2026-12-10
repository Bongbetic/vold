use std::{
    os::unix::ffi::OsStrExt,
    path::{Component, Path},
};

/// A singleton loader search directory, validated before spawning the ASR worker.
pub fn valid_loader_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        && !path
            .as_os_str()
            .as_bytes()
            .iter()
            .any(|byte| matches!(byte, b':' | b';' | b'$' | 0))
}
