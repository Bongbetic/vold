use std::fs;
use std::os::unix::fs::symlink;
use vold::models::{Manifest, ModelError, ModelStore};

const FIXTURE: &str = r#"
[[artifacts]]
name = "first"
revision = "r1"
filename = "first.bin"
runtime_version = "1.0"
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
[[artifacts]]
name = "second"
revision = "r2"
filename = "second.bin"
runtime_version = "1.0"
sha256 = "cb8379ac2098aa165029e3938a51da0bcecfc008fd6795f401178647f96c5b34"
"#;

#[test]
fn fixture_manifest_verify_and_list() {
    let root = std::env::temp_dir().join(format!("vold-models-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir(&root).unwrap();
    fs::write(root.join("first.bin"), b"abc").unwrap();
    fs::write(root.join("second.bin"), b"def").unwrap();
    let manifest = Manifest::parse(FIXTURE).unwrap();
    let store = ModelStore::new(&root, manifest);
    assert!(store.verify().is_ok());
    assert!(store.list().unwrap().iter().all(|item| item.verified));
    fs::write(root.join("second.bin"), b"bad").unwrap();
    assert_eq!(store.verify(), Err(ModelError::Verification));
    let list = store.list().unwrap();
    assert!(list[0].verified && !list[1].verified);
    fs::remove_file(root.join("first.bin")).unwrap();
    assert_eq!(store.verify(), Err(ModelError::Verification));
    symlink(root.join("second.bin"), root.join("first.bin")).unwrap();
    assert_eq!(store.verify(), Err(ModelError::Verification));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejects_invalid_manifest_and_incomplete_production_profile() {
    for input in [
        FIXTURE.replace("ba7816", "zz7816"),
        FIXTURE.replace("first.bin", "../bad"),
        FIXTURE.replace("name = \"second\"", "name = \"first\""),
        FIXTURE.replace("revision = \"r1\"", "unknown = 1"),
        "not toml = [".into(),
    ] {
        assert!(Manifest::parse(&input).is_err());
    }
    assert!(Manifest::production(FIXTURE).is_err());
    assert!(Manifest::parse(&"x".repeat(1024 * 1024 + 1)).is_err());
    assert_eq!(ModelError::Verification.code(), "MODEL_VERIFY_FAILED");
    assert_eq!(ModelError::Verification.exit_code() as i32, 8);
}
