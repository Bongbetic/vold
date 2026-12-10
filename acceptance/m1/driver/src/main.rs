//! Private, local access to the production cleanup boundary for M1 checks.
use std::{
    fs::File,
    io::{self, BufRead, Write},
    os::fd::FromRawFd,
    path::PathBuf,
    time::{Duration, Instant},
};
use vold::{
    cleanup::{Cleanup, CleanupPipeline, CommandRequest, LlmAvailability, Profile},
    pipeline::private_result_stream,
    supervision::Deadline,
};

fn main() {
    if run().is_err() {
        eprintln!("acceptance driver failed");
        std::process::exit(1);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [fd] = args.as_slice() else {
        return Err("invalid arguments".into());
    };
    let fd: i32 = fd.parse()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err("invalid descriptor".into());
    }
    let mut out = private_result_stream(unsafe { File::from_raw_fd(fd) })?;
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.len() > 1_000_000 {
            return Err("oversized input".into());
        }
        let value: serde_json::Value = serde_json::from_str(&line)?;
        let id = value["id"].as_u64().ok_or("invalid id")?;
        let text = value["text"].as_str().ok_or("invalid input")?;
        let profile = match value["profile"].as_str() {
            Some("default") => Profile::Default,
            Some("code") => Profile::Code,
            Some("prompt") => Profile::Prompt,
            Some("document") => Profile::Document,
            _ => return Err("invalid profile".into()),
        };
        let mode = value["mode"].as_str().ok_or("invalid mode")?;
        let availability = match mode {
            "disabled" => LlmAvailability::Disabled,
            "unavailable" | "command_unavailable" => LlmAvailability::Unavailable,
            "ready" => LlmAvailability::Ready,
            _ => return Err("invalid mode".into()),
        };
        let socket = value["socket"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/nonexistent/vold.sock"));
        let ms = value["duration_ms"].as_u64().ok_or("invalid duration")?;
        let mut cleanup = CleanupPipeline::new(
            profile,
            vec![],
            socket,
            availability,
            Duration::from_millis(ms),
        );
        let deadline = Deadline(Instant::now() + Duration::from_secs(10));
        let result = if mode == "command_unavailable" {
            let command = cleanup
                .run_command(
                    CommandRequest::Draft {
                        utterance_id: id,
                        instruction: text,
                    },
                    deadline,
                )
                .map_err(|_| "command failed")?;
            serde_json::json!({"id":id,"command_unavailable":matches!(command, Err(vold::cleanup::CommandFailure::Unavailable))})
        } else {
            let result = cleanup
                .clean_dictation(id, text, deadline)
                .map_err(|_| "cleanup failed")?;
            serde_json::json!({"id":id,"text":result.text(),"total_chunks":result.total_chunks(),"fallback_chunks":result.fallback_chunks(),"fallback_reason":result.first_fallback_reason()})
        };
        serde_json::to_writer(&mut out, &result)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    Ok(())
}
