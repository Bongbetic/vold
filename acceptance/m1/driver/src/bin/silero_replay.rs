//! Source-bound production Silero eligibility replay; no audio or text logging.
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::FileExt,
    },
    path::Path,
};
use vold::{capture::silero::SileroVad, models::ModelStore, pipeline::private_result_stream};

fn hash_fd(file: &File) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    let mut offset = 0;
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read_at(&mut buf, offset)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        offset += n as u64;
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [home, fd, pcm] = args.as_slice() else {
        return Err("invalid arguments".into());
    };
    if !Path::new(home).is_absolute() || !Path::new(pcm).is_absolute() {
        return Err("absolute path required".into());
    }
    let fd: i32 = fd.to_str().ok_or("invalid fd")?.parse()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err("invalid fd".into());
    }
    let mut output = private_result_stream(unsafe { File::from_raw_fd(fd) })?;
    let generation = ModelStore::production(Path::new(home))?.verified_generation()?;
    let runtime = generation
        .artifact_fd(OsStr::new("libonnxruntime.so.1.22.0"))
        .ok_or("missing runtime")?;
    let model = generation
        .artifact_fd(OsStr::new("silero_vad-v5.1.2.onnx"))
        .ok_or("missing model")?;
    let runtime_hash = hash_fd(&File::from(runtime.try_clone_to_owned()?))?;
    let model_hash = hash_fd(&File::from(model.try_clone_to_owned()?))?;
    let mut vad = SileroVad::open(
        &format!("/proc/self/fd/{}", runtime.as_raw_fd()),
        &format!("/proc/self/fd/{}", model.as_raw_fd()),
    )?;
    let input = File::open(pcm)?;
    if !input.metadata()?.is_file() {
        return Err("invalid PCM".into());
    }
    let mut bytes = Vec::new();
    input.take(3_840_001).read_to_end(&mut bytes)?;
    if bytes.len() > 3_840_000 || bytes.len() % 2 != 0 {
        bytes.fill(0);
        return Err("invalid PCM".into());
    }
    let input_hash = format!("{:x}", Sha256::digest(&bytes));
    let mut samples: Vec<i16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|v| i16::from_le_bytes(*v))
        .collect();
    bytes.fill(0);
    let speech = vad.speech_samples(&samples);
    samples.fill(0);
    let mut speech = speech?;
    let count = speech.len();
    speech.fill(0);
    let exe_hash = hash_fd(&File::open("/proc/self/exe")?)?;
    serde_json::to_writer(
        &mut output,
        &serde_json::json!({"kind":"verified_silero_replay", "samples":count, "input_sha256":input_hash, "executable_sha256":exe_hash, "model_sha256":model_hash, "runtime_sha256":runtime_hash}),
    )?;
    output.write_all(b"\n")?;
    Ok(())
}
fn main() {
    if run().is_err() {
        eprintln!("eligibility replay failed");
        std::process::exit(1);
    }
}
