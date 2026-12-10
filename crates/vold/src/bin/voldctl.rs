use std::{ffi::OsString, path::Path};
use vold::models::{Manifest, ModelError, ModelProvisioner, ModelStore};

fn models(args: &[OsString], home: &Path) -> Result<(), ModelError> {
    if args[0] == "install" {
        ModelStore::initialize(home)?;
    }
    let mut store = ModelStore::production(home)?;
    match args[0].to_str() {
        Some("list") => {
            for item in store.list()? {
                println!(
                    "{}\t{}",
                    item.artifact.path.display(),
                    if item.verified {
                        "verified"
                    } else {
                        "unverified"
                    }
                );
            }
            Ok(())
        }
        Some("verify") => store.verify(),
        Some("install") => {
            let pins =
                Manifest::production(include_str!("../../../../models/reference-models.toml"))?;
            store.install_from_dir(Path::new(&args[2]), pins.artifacts())
        }
        _ => unreachable!(),
    }
}
fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let valid = match args.as_slice() {
        [head, command] if head == "models" && (command == "list" || command == "verify") => true,
        [head, command, option, source]
            if head == "models"
                && command == "install"
                && option == "--from-dir"
                && !source.is_empty() =>
        {
            true
        }
        _ => false,
    };
    if !valid {
        eprintln!("voldctl: invalid arguments");
        std::process::exit(2);
    }
    let Some(home) = std::env::var_os("HOME") else {
        eprintln!("MODEL_VERIFY_FAILED");
        std::process::exit(8);
    };
    if !Path::new(&home).is_absolute() {
        eprintln!("MODEL_VERIFY_FAILED");
        std::process::exit(8);
    }
    if let Err(error) = models(&args[1..], Path::new(&home)) {
        eprintln!("{}", error.code());
        std::process::exit(error.exit_code() as i32);
    }
}
