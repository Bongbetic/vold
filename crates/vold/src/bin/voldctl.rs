use std::{ffi::OsString, path::Path};
use vold::models::{Manifest, ModelError, ModelStore};

fn models(args: &[OsString], home: &Path) -> Result<(), ModelError> {
    if args[0] == "install" {
        if args.get(1).is_some_and(|arg| arg == "--cuda-qwen-1.5b") {
            ModelStore::initialize_cuda(home)?;
        } else {
            ModelStore::initialize(home)?;
        }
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
            let source = if args[1] == "--cuda-qwen-1.5b" {
                &args[3]
            } else {
                &args[2]
            };
            store.install_selected_from_dir(Path::new(source))
        }
        _ => unreachable!(),
    }
}
fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let manifest = match args.as_slice() {
        [head, command] if head == "models" && command == "manifest" => Some(false),
        [head, command, profile]
            if head == "models" && command == "manifest" && profile == "--cuda-qwen-1.5b" =>
        {
            Some(true)
        }
        _ => None,
    };
    if let Some(cuda) = manifest {
        match Manifest::embedded_document(cuda) {
            Ok(document) => print!("{document}"),
            Err(error) => {
                eprintln!("{}", error.code());
                std::process::exit(error.exit_code() as i32);
            }
        }
        return;
    }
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
        [head, command, profile, option, source]
            if head == "models"
                && command == "install"
                && profile == "--cuda-qwen-1.5b"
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
