//! Boundary validation for the shared model artifact contract.
//!
//! This does not authenticate metadata or verify file contents. Callers must do
//! both before making any installation visible.
use crate::models::ModelArtifact;
use std::collections::HashSet;
use std::path::Component;

/// Reject incomplete metadata and names that cannot safely identify one local file.
pub fn validate_artifacts(artifacts: &[ModelArtifact]) -> Result<(), &'static str> {
    if artifacts.is_empty() {
        return Err("no model artifacts specified");
    }
    let mut names = HashSet::new();
    let mut paths = HashSet::new();
    for artifact in artifacts {
        if artifact.path.as_os_str().as_encoded_bytes().contains(&0)
            || artifact.name.trim().is_empty()
            || artifact.revision.trim().is_empty()
            || artifact.runtime_version.trim().is_empty()
        {
            return Err("incomplete model artifact metadata");
        }
        let mut components = artifact.path.components();
        let filename = match (components.next(), components.next()) {
            (Some(Component::Normal(filename)), None) if artifact.path.as_os_str() == filename => {
                filename
            }
            _ => return Err("model artifact path must be a single filename"),
        };
        if !names.insert(&artifact.name) || !paths.insert(filename) {
            return Err("duplicate model artifact name or filename");
        }
    }
    Ok(())
}
