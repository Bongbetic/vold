//! Private, local access to the production cleanup boundary for M1 checks.
use std::{
    fs::File,
    io::{self, BufRead, Write},
    os::fd::FromRawFd,
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use vold::{
    capture::{PcmLease, PcmStore},
    cleanup::{Cleanup, CleanupPipeline, CommandRequest, LlmAvailability, Profile},
    pipeline::{
        private_result_stream, MemoryDestination, StageAsr, StageCancellation, StageOutcome,
        StagePipeline,
    },
    supervision::{AsrControl, AsrOutcome, Deadline},
};

struct InjectedAsr(String);
impl StageAsr for InjectedAsr {
    fn exited(&mut self) -> io::Result<bool> {
        Ok(false)
    }
    fn warmup(&mut self, _: Deadline, _: u64) -> io::Result<AsrControl> {
        Ok(AsrControl::Ready)
    }
    fn unload(&mut self, _: Deadline) -> io::Result<AsrControl> {
        Ok(AsrControl::Ready)
    }
    fn transcribe(
        &mut self,
        mut lease: PcmLease,
        _: Deadline,
        _: &AtomicBool,
    ) -> io::Result<AsrOutcome> {
        let utterance_id = lease.utterance_id();
        lease.cleanup()?;
        Ok(AsrOutcome::Text {
            utterance_id,
            text: self.0.clone(),
        })
    }
    fn terminate(&mut self) -> io::Result<()> {
        Ok(())
    }
}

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
            "disabled" | "stage_disabled" => LlmAvailability::Disabled,
            "unavailable" | "command_unavailable" | "stage_unavailable" => {
                LlmAvailability::Unavailable
            }
            "ready" | "stage_ready" => LlmAvailability::Ready,
            _ => return Err("invalid mode".into()),
        };
        let socket = value["socket"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/nonexistent/vold.sock"));
        let ms = value["duration_ms"].as_u64().ok_or("invalid duration")?;
        if ms > 120_000 {
            return Err("invalid duration".into());
        }
        let deadline = Deadline(Instant::now() + Duration::from_secs(10));
        let result = if matches!(mode, "stage_unavailable" | "stage_ready" | "stage_disabled") {
            let runtime = value["runtime"].as_str().ok_or("missing runtime")?;
            if !std::path::Path::new(runtime).is_absolute() || !socket.is_absolute() {
                return Err("invalid runtime".into());
            }
            let store = PcmStore::open(std::path::Path::new(runtime))?;
            store.sweep()?;
            let sample_count = (ms as usize).saturating_mul(16);
            let mut samples = vec![1i16; sample_count];
            let lease = store.create(id, &samples, Duration::from_millis(ms))?;
            samples.fill(0);
            let mut stage = StagePipeline::new(
                InjectedAsr(text.to_owned()),
                MemoryDestination::default(),
                profile,
                vec![],
                socket,
            );
            let outcome =
                stage.dictate(lease, availability, deadline, &StageCancellation::default())?;
            let StageOutcome::Delivered {
                utterance_id,
                fallback_reason,
            } = outcome
            else {
                return Err("stage failed".into());
            };
            let output = stage
                .destination()
                .completions
                .last()
                .ok_or("missing stage output")?;
            if output.0 != utterance_id {
                return Err("stage output mismatch".into());
            }
            serde_json::json!({"id": id, "text": output.1, "total_chunks": stage.timing().total_chunks,
                               "fallback_chunks": stage.timing().fallback_chunks, "fallback_reason": fallback_reason,
                               "stage2_us_observed": stage.timing().stage2_done.is_some(), "asr_adapter": "injected"})
        } else {
            let mut cleanup = CleanupPipeline::new(
                profile,
                vec![],
                socket,
                availability,
                Duration::from_millis(ms),
            );
            if mode == "command_unavailable" {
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
            }
        };
        serde_json::to_writer(&mut out, &result)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    Ok(())
}
