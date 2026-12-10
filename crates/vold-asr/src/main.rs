fn main() {
    if vold_asr::validate_launch().is_err() {
        eprintln!("vold-asr: invalid launch");
        std::process::exit(1);
    }
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        eprintln!("vold-asr: runtime directory unavailable");
        std::process::exit(1);
    };
    let home = std::env::var_os("HOME").expect("validated home");
    let launch = std::env::var_os("VOLD_ASR_LAUNCH_DIR").expect("validated launch");
    let Ok(adapter) = vold_asr::production::Production::new(
        home.into(),
        std::path::PathBuf::from(launch).join("loader/lib"),
    ) else {
        eprintln!("vold-asr: invalid launch");
        std::process::exit(1);
    };
    if vold_asr::serve(std::path::Path::new(&runtime), adapter).is_err() {
        eprintln!("vold-asr: transport failed");
        std::process::exit(1);
    }
}
