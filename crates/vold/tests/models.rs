#[path = "../src/models/validation.rs"]
mod validation;

use std::path::PathBuf;
use validation::validate_artifacts;
mod models {
    pub use vold::models::ModelArtifact;
}
use models::ModelArtifact;

fn artifact(path: &str) -> ModelArtifact {
    ModelArtifact {
        name: "fixture".into(),
        revision: "revision-1".into(),
        path: PathBuf::from(path),
        sha256: [1; 32],
        runtime_version: "1.0".into(),
    }
}

#[test]
fn accepts_a_complete_unique_set_of_local_filenames() {
    let mut second = artifact("second.onnx");
    second.name = "second".into();
    assert!(validate_artifacts(&[artifact("first.onnx"), second]).is_ok());
}

#[test]
fn rejects_unsafe_or_ambiguous_artifact_sets() {
    for path in [
        "",
        ".",
        "..",
        "../outside",
        "/absolute",
        "sub/file",
        "sub/../file",
    ] {
        assert!(validate_artifacts(&[artifact(path)]).is_err(), "{path:?}");
    }
    assert!(validate_artifacts(&[]).is_err());
    assert!(validate_artifacts(&[artifact("same"), artifact("same")]).is_err());
    let mut second = artifact("different");
    second.name = "fixture".into();
    assert!(validate_artifacts(&[artifact("first"), second]).is_err());
}

#[test]
fn rejects_incomplete_metadata() {
    let mut missing = artifact("model.onnx");
    missing.revision.clear();
    assert!(validate_artifacts(&[missing]).is_err());
    let mut missing = artifact("model.onnx");
    missing.runtime_version = "  ".into();
    assert!(validate_artifacts(&[missing]).is_err());
    let mut missing = artifact("model.onnx");
    missing.name.clear();
    assert!(validate_artifacts(&[missing]).is_err());
}
