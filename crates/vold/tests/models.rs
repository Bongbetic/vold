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
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("vold-models-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    let root = base.join("models");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("first.bin"), b"abc").unwrap();
    fs::write(root.join("second.bin"), b"def").unwrap();
    for name in ["first.bin", "second.bin"] {
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o600)).unwrap();
    }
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
    fs::remove_dir_all(base).unwrap();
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

#[test]
fn installs_exact_fixture_set_and_refuses_divergent_generations() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use vold::models::ModelProvisioner;
    let base = std::env::temp_dir().join(format!("vold-install-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    let source = base.join("source");
    let parent = base.join("private");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(source.join("first.bin"), b"abc").unwrap();
    fs::write(source.join("second.bin"), b"def").unwrap();
    let pins = Manifest::parse(FIXTURE).unwrap();
    let mut store = ModelStore::new(parent.join("models"), Manifest::parse(FIXTURE).unwrap());
    assert!(store
        .install_from_dir(&source, &pins.artifacts()[..1])
        .is_err());
    assert!(!parent.join("models").exists());
    fs::write(source.join("second.bin"), b"bad").unwrap();
    assert!(store.install_from_dir(&source, pins.artifacts()).is_err());
    assert!(!parent.join("models").exists());
    fs::write(source.join("second.bin"), b"def").unwrap();
    store.install_from_dir(&source, pins.artifacts()).unwrap();
    ModelProvisioner::verify(&store, pins.artifacts()).unwrap();
    assert_eq!(
        fs::metadata(parent.join("models")).unwrap().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(parent.join("models/first.bin"))
            .unwrap()
            .mode()
            & 0o777,
        0o600
    );
    store.install_from_dir(&source, pins.artifacts()).unwrap();
    fs::write(parent.join("models/foreign"), b"keep").unwrap();
    assert!(store.install_from_dir(&source, pins.artifacts()).is_err());
    assert_eq!(fs::read(parent.join("models/foreign")).unwrap(), b"keep");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn rejects_symlinks_special_files_and_preserves_existing_sentinels() {
    use std::os::unix::fs::PermissionsExt;
    use vold::models::ModelProvisioner;
    let base = std::env::temp_dir().join(format!("vold-links-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    let parent = base.join("private");
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let source = base.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("first.bin"), b"abc").unwrap();
    fs::write(base.join("sentinel"), b"def").unwrap();
    symlink(base.join("sentinel"), source.join("second.bin")).unwrap();
    let pins = Manifest::parse(FIXTURE).unwrap();
    let mut store = ModelStore::new(parent.join("models"), Manifest::parse(FIXTURE).unwrap());
    assert!(store.install_from_dir(&source, pins.artifacts()).is_err());
    assert!(!parent.join("models").exists());
    fs::remove_file(source.join("second.bin")).unwrap();
    let fifo =
        std::ffi::CString::new(source.join("second.bin").as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(store.install_from_dir(&source, pins.artifacts()).is_err());
    fs::remove_file(source.join("second.bin")).unwrap();
    fs::write(source.join("second.bin"), b"def").unwrap();
    symlink(&source, parent.join("models")).unwrap();
    assert!(store.install_from_dir(&source, pins.artifacts()).is_err());
    assert_eq!(fs::read(base.join("sentinel")).unwrap(), b"def");
    fs::remove_file(parent.join("models")).unwrap();
    symlink(&source, base.join("source-link")).unwrap();
    assert!(store
        .install_from_dir(&base.join("source-link"), pins.artifacts())
        .is_err());
    store.install_from_dir(&source, pins.artifacts()).unwrap();
    fs::remove_file(parent.join("models/first.bin")).unwrap();
    fs::hard_link(base.join("sentinel"), parent.join("models/first.bin")).unwrap();
    assert!(store.install_from_dir(&source, pins.artifacts()).is_err());
    assert_eq!(fs::read(base.join("sentinel")).unwrap(), b"def");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn concurrent_installers_serialize_and_reject_changed_pins() {
    use std::os::unix::fs::PermissionsExt;
    use vold::models::ModelProvisioner;
    let base = std::env::temp_dir().join(format!("vold-concurrent-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::create_dir(base.join("private")).unwrap();
    fs::set_permissions(base.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(base.join("source")).unwrap();
    fs::write(base.join("source/first.bin"), b"abc").unwrap();
    fs::write(base.join("source/second.bin"), b"def").unwrap();
    let mut threads = Vec::new();
    for _ in 0..4 {
        let base = base.clone();
        threads.push(std::thread::spawn(move || {
            let pins = Manifest::parse(FIXTURE).unwrap();
            let mut store = ModelStore::new(
                base.join("private/models"),
                Manifest::parse(FIXTURE).unwrap(),
            );
            store
                .install_from_dir(&base.join("source"), pins.artifacts())
                .unwrap();
            ModelProvisioner::verify(&store, pins.artifacts()).unwrap();
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
    let mut store = ModelStore::new(
        base.join("private/models"),
        Manifest::parse(FIXTURE).unwrap(),
    );
    let wrong =
        Manifest::parse(&FIXTURE.replace("revision = \"r1\"", "revision = \"changed\"")).unwrap();
    assert!(store
        .install_from_dir(&base.join("source"), wrong.artifacts())
        .is_err());
    assert!(ModelProvisioner::verify(&store, wrong.artifacts()).is_err());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn public_pin_identity_read_only_listing_and_aliases() {
    use std::os::unix::fs::PermissionsExt;
    use vold::models::{ModelArtifact, ModelProvisioner};
    let base = std::env::temp_dir().join(format!("vold-public-regressions-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    let source = base.join("source");
    let parent = base.join("private");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(source.join("first.bin"), b"abc").unwrap();
    fs::write(source.join("second.bin"), b"def").unwrap();
    let pins = Manifest::parse(FIXTURE).unwrap();
    let mut store = ModelStore::new(parent.join("models"), Manifest::parse(FIXTURE).unwrap());
    assert!(store.list().unwrap().iter().all(|s| !s.verified));
    assert!(store.verify().is_err());
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
    let clone_pin = |p: &ModelArtifact| ModelArtifact {
        name: p.name.clone(),
        revision: p.revision.clone(),
        path: p.path.clone(),
        sha256: p.sha256,
        runtime_version: p.runtime_version.clone(),
    };
    let mut supplied: Vec<_> = pins.artifacts().iter().map(clone_pin).collect();
    supplied[0].path = "first.bin/".into();
    assert!(store.install_from_dir(&source, &supplied).is_err());
    assert!(ModelProvisioner::verify(&store, &supplied).is_err());
    supplied[0] = clone_pin(&pins.artifacts()[1]);
    assert!(store.install_from_dir(&source, &supplied).is_err());
    assert!(ModelProvisioner::verify(&store, &supplied).is_err());
    assert!(store.install_from_dir(&parent, pins.artifacts()).is_err());
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
    store.install_from_dir(&source, pins.artifacts()).unwrap();
    assert!(store
        .install_from_dir(&parent.join("models"), pins.artifacts())
        .is_err());
    fs::write(parent.join("models/foreign"), b"keep").unwrap();
    assert!(store.list().unwrap().iter().all(|s| s.verified));
    assert!(store.verify().is_err());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn abandoned_stage_collision_survives_process_boundary() {
    use std::os::unix::fs::PermissionsExt;
    use vold::models::ModelProvisioner;
    if let Ok(base) = std::env::var("VOLD_COLLISION_CHILD") {
        let base = std::path::Path::new(&base);
        let abandoned = base
            .join("private")
            .join(format!(".vold-stage-{}-0", std::process::id()));
        fs::create_dir(&abandoned).unwrap();
        fs::write(abandoned.join("sentinel"), b"keep").unwrap();
        let pins = Manifest::parse(FIXTURE).unwrap();
        let mut store = ModelStore::new(
            base.join("private/models"),
            Manifest::parse(FIXTURE).unwrap(),
        );
        store
            .install_from_dir(&base.join("source"), pins.artifacts())
            .unwrap();
        store.verify().unwrap();
        assert_eq!(fs::read(abandoned.join("sentinel")).unwrap(), b"keep");
        return;
    }
    let base = std::env::temp_dir().join(format!("vold-collision-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::create_dir(base.join("private")).unwrap();
    fs::set_permissions(base.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(base.join("source")).unwrap();
    fs::write(base.join("source/first.bin"), b"abc").unwrap();
    fs::write(base.join("source/second.bin"), b"def").unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "abandoned_stage_collision_survives_process_boundary",
        ])
        .env("VOLD_COLLISION_CHILD", &base)
        .status()
        .unwrap();
    assert!(result.success());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn production_profile_is_exact_and_private_initialization_is_explicit() {
    use std::os::unix::fs::PermissionsExt;
    let candidate = include_str!("../../../models/reference-models.toml").to_owned();
    let manifest = Manifest::production(&candidate).unwrap();
    assert_eq!(manifest.artifacts().len(), 35);
    let missing_first = format!(
        "[[artifacts]]{}",
        candidate
            .split("[[artifacts]]")
            .skip(2)
            .collect::<Vec<_>>()
            .join("[[artifacts]]")
    );
    assert!(Manifest::production(&missing_first).is_err());
    assert!(Manifest::production(
        &candidate.replace("a6cc4e24ed264a93a17575dad416dacc4238497a", "changed")
    )
    .is_err());
    assert!(Manifest::production(&candidate.replace("bb1cc16e", "ab1cc16e")).is_err());
    assert!(Manifest::production(&candidate.replacen("[[artifacts]]", "[[other]]", 1)).is_err());
    let base = std::env::temp_dir().join(format!("vold-production-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ModelStore::production(&base).is_err());
    assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
    ModelStore::initialize(&base).unwrap();
    let store = ModelStore::production(&base).unwrap();
    assert_eq!(store.list().unwrap().len(), 35);
    assert!(store.list().unwrap().iter().all(|s| !s.verified));
    assert!(store.verify().is_err());
    assert_eq!(
        fs::metadata(base.join(".config/vold/models.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(base.join(".local/share/vold"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    fs::write(
        base.join(".config/vold/models.toml"),
        candidate.replace("bb1cc16e", "ab1cc16e"),
    )
    .unwrap();
    assert!(ModelStore::initialize(&base).is_err());
    assert!(ModelStore::production(&base).is_err());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn initialization_rejects_symlinked_parents_and_preserves_external_files() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("vold-init-links-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(base.join("outside")).unwrap();
    fs::write(base.join("outside/sentinel"), b"unchanged").unwrap();
    symlink(base.join("outside"), base.join(".config")).unwrap();
    assert!(ModelStore::initialize(&base).is_err());
    assert_eq!(
        fs::read(base.join("outside/sentinel")).unwrap(),
        b"unchanged"
    );
    assert_eq!(fs::read_dir(base.join("outside")).unwrap().count(), 1);
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn installed_server_is_private_and_executable() {
    use std::os::unix::fs::PermissionsExt;
    use vold::models::ModelProvisioner;
    let base = std::env::temp_dir().join(format!("vold-server-mode-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(base.join("source")).unwrap();
    fs::write(base.join("source/llama-server"), b"abc").unwrap();
    let input = FIXTURE
        .split("[[artifacts]]")
        .nth(1)
        .unwrap()
        .replace("first.bin", "llama-server");
    let pins = Manifest::parse(&format!("[[artifacts]]{input}")).unwrap();
    let mut store = ModelStore::new(
        base.join("models"),
        Manifest::parse(&format!("[[artifacts]]{input}")).unwrap(),
    );
    store
        .install_from_dir(&base.join("source"), pins.artifacts())
        .unwrap();
    assert_eq!(
        fs::metadata(base.join("models/llama-server"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    store.verify().unwrap();
    fs::set_permissions(
        base.join("models/llama-server"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert!(store.verify().is_err());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn staged_release_artifacts_install_offline_when_requested() {
    use std::os::unix::fs::PermissionsExt;
    use vold::models::ModelProvisioner;
    let Some(source) = std::env::var_os("VOLD_RELEASE_TEST_SOURCE") else {
        return;
    };
    let Some(home) = std::env::var_os("VOLD_RELEASE_TEST_HOME") else {
        panic!("missing test home")
    };
    let home = std::path::PathBuf::from(home);
    assert!(!home.exists());
    fs::create_dir(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
    ModelStore::initialize(&home).unwrap();
    let mut store = ModelStore::production(&home).unwrap();
    let pins = Manifest::production(include_str!("../../../models/reference-models.toml")).unwrap();
    store
        .install_from_dir(std::path::Path::new(&source), pins.artifacts())
        .unwrap();
    store.verify().unwrap();
    assert!(store.list().unwrap().iter().all(|status| status.verified));
    assert_eq!(
        fs::metadata(home.join(".local/share/vold/models/llama-server"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    fs::remove_dir_all(home).unwrap();
}
