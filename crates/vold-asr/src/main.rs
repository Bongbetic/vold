fn main() {
    if vold_asr::validate_launch().is_err() {
        eprintln!("vold-asr: invalid launch");
        std::process::exit(1);
    }
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        eprintln!("vold-asr: runtime directory unavailable");
        std::process::exit(1);
    };
    if vold_asr::serve(std::path::Path::new(&runtime), vold_asr::Unavailable).is_err() {
        eprintln!("vold-asr: transport failed");
        std::process::exit(1);
    }
}
