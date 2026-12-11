//! Private paced production coordinator runner for reference measurement.
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::File,
    io::{self, BufRead, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use vold::{
    capture::CaptureSource,
    cleanup::{CommandFailure, Entry, Profile},
    models::ModelStore,
    pipeline::{
        private_result_stream, DaemonPipeline, FixtureCapture, PipelineNotice, StageCancellation,
        StageOutcome, StartOutcome,
    },
    supervision::Deadline,
};

fn start_failure_label(outcome: StartOutcome) -> Option<&'static str> {
    match outcome {
        StartOutcome::Recording => None,
        StartOutcome::Busy => Some("busy"),
        StartOutcome::MicUnavailable => Some("mic_unavailable"),
        StartOutcome::CudaUnavailable => Some("cuda_unavailable"),
        StartOutcome::AsrTimeout => Some("asr_timeout"),
        StartOutcome::AsrCrashed => Some("asr_crashed"),
        StartOutcome::AsrFailed => Some("asr_failed"),
    }
}

fn pcm_duration(samples: usize) -> Option<Duration> {
    if samples > 120 * 16_000 {
        return None;
    }
    Some(Duration::from_nanos(
        (samples as u64).checked_mul(1_000_000_000)? / 16_000,
    ))
}
fn deadline() -> Deadline {
    Deadline(Instant::now() + Duration::from_secs(10))
}
fn monotonic_ns() -> io::Result<u128> {
    let mut stamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut stamp) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stamp.tv_sec as u128 * 1_000_000_000 + stamp.tv_nsec as u128)
}
fn socket_snapshot(runtime: &Path) -> serde_json::Value {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let state = |name: &str| -> Option<serde_json::Value> {
        let m = std::fs::symlink_metadata(runtime.join("vold").join(name)).ok()?;
        Some(
            serde_json::json!({"socket":m.file_type().is_socket(),"mode":m.mode() & 0o7777,"uid":m.uid(),"dev":m.dev(),"ino":m.ino()}),
        )
    };
    serde_json::json!({"asr":state("asr.sock"),"llm":state("llm.sock")})
}
fn worker_snapshot(asr: &std::fs::Metadata, llama: &std::fs::Metadata) -> serde_json::Value {
    let mut pending = vec![std::process::id()];
    let mut seen = HashSet::new();
    let mut ambiguous = HashSet::new();
    let mut workers = serde_json::json!({"asr":null,"llm":null});
    while let Some(pid) = pending.pop() {
        if !seen.insert(pid) {
            continue;
        }
        let base = PathBuf::from(format!("/proc/{pid}"));
        if let Ok(tasks) = std::fs::read_dir(base.join("task")) {
            for task in tasks.flatten() {
                if let Ok(children) = std::fs::read_to_string(task.path().join("children")) {
                    pending.extend(
                        children
                            .split_whitespace()
                            .filter_map(|child| child.parse::<u32>().ok()),
                    );
                }
            }
        }
        if pid == std::process::id() {
            continue;
        }
        let Ok(exe) = std::fs::metadata(base.join("exe")) else {
            continue;
        };
        let role = if (exe.dev(), exe.ino()) == (asr.dev(), asr.ino()) {
            "asr"
        } else if (exe.dev(), exe.ino()) == (llama.dev(), llama.ino()) {
            "llm"
        } else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(base.join("stat")) else {
            continue;
        };
        let Some(ticks) = stat
            .rsplit_once(')')
            .and_then(|(_, fields)| fields.split_whitespace().nth(19))
            .and_then(|value| value.parse::<u64>().ok())
        else {
            continue;
        };
        if ambiguous.contains(role) {
            continue;
        }
        if !workers[role].is_null() {
            workers[role] = serde_json::Value::Null;
            ambiguous.insert(role);
            continue;
        }
        workers[role] = serde_json::json!({"pid":pid,"start_ticks":ticks,"exe_dev":exe.dev(),"exe_ino":exe.ino()});
    }
    workers
}
fn observed_cold_unload(observation: &serde_json::Value) -> bool {
    let prior = &observation["prior"];
    let before = &observation["before"];
    let after = &observation["after"];
    let previous_is_recent = observation["elapsed_before_ms"]
        .as_u64()
        .is_some_and(|ms| ms < 600_000);
    let timing_ok = match observation["kind"].as_str() {
        Some("controlled_cold") => observation["explicit_returned"].as_bool() == Some(true),
        Some("actual_idle") => observation["idle_elapsed_ms"]
            .as_u64()
            .is_some_and(|ms| ms >= 600_000),
        _ => false,
    };
    let ready_socket = |value: &serde_json::Value| {
        value["socket"].as_bool() == Some(true)
            && value["mode"].as_u64() == Some(0o600)
            && value["uid"].as_u64() == Some(unsafe { libc::geteuid() } as u64)
            && value["ino"].as_u64().is_some_and(|ino| ino > 0)
    };
    prior["status"] == "delivered"
        && prior["fallback_reason"].is_null()
        && previous_is_recent
        && timing_ok
        && observation["cold_notice"].as_bool() == Some(true)
        && prior["terminal_sockets"] == before["sockets"]
        && prior["terminal_workers"] == before["workers"]
        && ready_socket(&before["sockets"]["asr"])
        && ready_socket(&before["sockets"]["llm"])
        && !before["workers"]["asr"].is_null()
        && !before["workers"]["llm"].is_null()
        && before["workers"]["asr"] == after["workers"]["asr"]
        && before["sockets"]["asr"] == after["sockets"]["asr"]
        && after["workers"]["llm"].is_null()
        && after["sockets"]["llm"].is_null()
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [home, runtime, worker, fd, profile, dictionary] = args.as_slice() else {
        return Err("invalid arguments".into());
    };
    if [home, runtime, worker, dictionary]
        .iter()
        .any(|p| !Path::new(p).is_absolute())
    {
        return Err("absolute paths required".into());
    }
    let fd: i32 = fd.to_str().ok_or("invalid fd")?.parse()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err("invalid fd".into());
    }
    let mut out = private_result_stream(unsafe { File::from_raw_fd(fd) })?;
    let profile = match profile.to_str() {
        Some("default") => Profile::Default,
        Some("code") => Profile::Code,
        Some("prompt") => Profile::Prompt,
        Some("document") => Profile::Document,
        _ => return Err("invalid profile".into()),
    };
    let dictionary_data = std::fs::read(dictionary)?;
    if dictionary_data.len() > 1_000_000 {
        return Err("dictionary too large".into());
    }
    let rows: Vec<(String, String)> = serde_json::from_slice(&dictionary_data)?;
    if rows.len() > 1000
        || rows
            .iter()
            .any(|(a, b)| a.is_empty() || b.is_empty() || a.len() > 1024 || b.len() > 1024)
    {
        return Err("invalid dictionary".into());
    }
    let entries = rows
        .into_iter()
        .map(|(a, b)| Entry::replacement(&a, &b))
        .collect();
    let asr_metadata = std::fs::metadata(worker)?;
    let generation = ModelStore::production(Path::new(home))?.verified_generation()?;
    let llama_fd = generation
        .artifact_fd(OsStr::new("llama-server"))
        .ok_or("missing server")?;
    let llama_metadata = std::fs::metadata(format!("/proc/self/fd/{}", llama_fd.as_raw_fd()))?;
    let runtime = Path::new(runtime);
    let mut daemon = DaemonPipeline::open_reference(
        Path::new(home),
        runtime,
        Path::new(worker),
        FixtureCapture::default(),
        profile,
        entries,
        deadline(),
    )?;
    let mut last_id = None;
    let mut last_terminal: Option<Instant> = None;
    let mut prime_id: Option<u64> = None;
    let mut prior_terminal: Option<serde_json::Value> = None;
    let mut input = io::BufReader::new(io::stdin().lock());
    loop {
        let mut frame = Vec::new();
        let n = (&mut input).take(16_385).read_until(b'\n', &mut frame)?;
        if n == 0 {
            break;
        }
        if n > 16_384 || frame.last() != Some(&b'\n') {
            return Err("invalid frame".into());
        }
        let request: serde_json::Value = serde_json::from_slice(&frame)?;
        let id = request["id"].as_u64().ok_or("invalid id")?;
        if last_id.is_some_and(|last| id <= last) {
            return Err("invalid order".into());
        }
        last_id = Some(id);
        let path = PathBuf::from(request["pcm_path"].as_str().ok_or("invalid input")?);
        if !path.is_absolute() {
            return Err("invalid input".into());
        }
        let mode = request["mode"].as_str().ok_or("invalid mode")?;
        if mode != "dictation" && mode != "command" {
            return Err("invalid mode".into());
        }
        let cohort = request["cohort"].as_str().ok_or("invalid cohort")?;
        let cold_before = if matches!(cohort, "controlled_cold" | "actual_idle") {
            Some(
                serde_json::json!({"sockets":socket_snapshot(runtime),"workers":worker_snapshot(&asr_metadata, &llama_metadata)}),
            )
        } else {
            None
        };
        let before_monotonic_ns = monotonic_ns()?;
        let elapsed_before_ms = last_terminal.map(|previous| previous.elapsed().as_millis());
        let mut idle_elapsed_ms = None;
        let mut unload_called = false;
        match cohort {
            "prime" | "warm" => (),
            "controlled_cold" => {
                prime_id = None;
                if last_terminal.is_none() {
                    return Err("missing prior utterance".into());
                }
                daemon.idle_unload(deadline())?;
                unload_called = true;
            }
            "actual_idle" => {
                prime_id = None;
                let previous = last_terminal.ok_or("missing prior utterance")?;
                while previous.elapsed() < Duration::from_secs(600) {
                    daemon.tick(Instant::now(), deadline())?;
                    std::thread::sleep(Duration::from_millis(100));
                }
                daemon.tick(Instant::now(), deadline())?;
                idle_elapsed_ms = Some(previous.elapsed().as_millis());
            }
            _ => return Err("invalid cohort".into()),
        }
        daemon.tick(Instant::now(), deadline())?;
        let after_idle = socket_snapshot(runtime);
        let workers_before = worker_snapshot(&asr_metadata, &llama_metadata);
        let pretrigger_ns = monotonic_ns()?;
        daemon.take_notices();
        let mut bytes = Vec::new();
        File::open(&path)?.take(3_840_001).read_to_end(&mut bytes)?;
        if bytes.len() > 3_840_000 || bytes.len() % 2 != 0 {
            bytes.fill(0);
            return Err("invalid PCM".into());
        }
        let mut samples: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|a| i16::from_le_bytes(*a))
            .collect();
        bytes.fill(0);
        let requested_samples = samples.len();
        let pace = pcm_duration(requested_samples).ok_or("invalid PCM")?;
        daemon
            .source_mut()
            .set_samples(std::mem::take(&mut samples))
            .map_err(|_| "fixture error")?;
        let trigger = Instant::now();
        let started = daemon.start(id, deadline())?;
        let cold_notice = daemon
            .take_notices()
            .contains(&PipelineNotice::ColdWarmup(id));
        let warm_observation = serde_json::json!({"prime_id":prime_id,"sockets":after_idle,"workers":workers_before,"cold_notice":cold_notice});
        let unload_observation = cold_before.map(|before| serde_json::json!({"kind":cohort,"prior":prior_terminal,"before":before,
            "after":{"sockets":after_idle,"workers":workers_before},"elapsed_before_ms":elapsed_before_ms,
            "before_monotonic_ns":before_monotonic_ns,"idle_elapsed_ms":idle_elapsed_ms,"explicit_returned":unload_called,"cold_notice":cold_notice}));
        let unload_confirmed = unload_observation
            .as_ref()
            .map(observed_cold_unload)
            .unwrap_or(false);
        if let Some(status) = start_failure_label(started) {
            // The fixture source owns the buffered PCM even when capture never starts.
            daemon
                .source_mut()
                .start()
                .map_err(|_| "fixture cleanup failed")?;
            daemon
                .source_mut()
                .cancel()
                .map_err(|_| "fixture cleanup failed")?;
            prime_id = None;
            prior_terminal = None;
            last_terminal = None;
            let record = serde_json::json!({"utterance_id":id,"status":status,"raw_asr":null,"text":null,"fallback_reason":null,
                "total_chunks":0,"fallback_chunks":0,"post_vad_ms":0,"stop_to_stage2_done_us":null,"chunk_durations_us":null,
                "capture_completed":false,"capture_observed":false,"requested_samples":requested_samples,"paced_capture_us":0,
                "mode":mode,"cohort":cohort,"idle_elapsed_ms":idle_elapsed_ms,"unload_api_called":unload_called,
                "unload_confirmed":null,"socket_after_idle":after_idle,"warm_observation":warm_observation,
                "pretrigger_monotonic_ns":pretrigger_ns,"stop_monotonic_ns":null,"terminal_monotonic_ns":monotonic_ns()?});
            serde_json::to_writer(&mut out, &record)?;
            out.write_all(b"\n")?;
            out.flush()?;
            continue;
        }
        let capture_start = Instant::now();
        let mut terminal = None;
        while capture_start.elapsed() < pace {
            daemon.tick(Instant::now(), deadline())?;
            if let Some((terminal_id, outcome)) = daemon.take_terminal() {
                if terminal_id != id {
                    return Err("terminal mismatch".into());
                }
                terminal = Some(outcome);
                break;
            }
            std::thread::sleep(
                pace.saturating_sub(capture_start.elapsed())
                    .min(Duration::from_millis(50)),
            );
        }
        let stopped = Instant::now();
        let stop_ns = monotonic_ns()?;
        let capture_completed = terminal.is_none();
        let outcome = match terminal {
            Some(value) => value,
            None if mode == "command" => daemon.finish_command(
                id,
                request["source"].as_str(),
                &StageCancellation::default(),
            )?,
            None => daemon.finish_dictation(id, &StageCancellation::default())?,
        };
        let ended = Instant::now();
        let terminal_ns = monotonic_ns()?;
        last_terminal = Some(ended);
        let timing = daemon.stage_timing().unwrap_or_default();
        let (status, fallback_reason, raw_asr, text) = match outcome {
            StageOutcome::Delivered {
                utterance_id,
                fallback_reason,
            } if utterance_id == id => {
                let (raw_id, raw) = daemon.take_raw_asr().ok_or("missing ASR")?;
                let (text_id, text) = daemon.take_completion().ok_or("missing output")?;
                if raw_id != id || text_id != id {
                    return Err("result mismatch".into());
                }
                ("delivered", fallback_reason, Some(raw), Some(text))
            }
            StageOutcome::Cancelled => ("cancelled", None, None, None),
            StageOutcome::NoSpeech => ("no_speech", None, None, None),
            StageOutcome::DeviceDisconnected => ("device_disconnected", None, None, None),
            StageOutcome::AsrTimeout => ("asr_timeout", None, None, None),
            StageOutcome::CudaUnavailable => ("cuda_unavailable", None, None, None),
            StageOutcome::AsrCrashed => ("asr_crashed", None, None, None),
            StageOutcome::AsrFailed => ("asr_failed", None, None, None),
            StageOutcome::CleanupFailed => ("cleanup_failed", None, None, None),
            StageOutcome::CommandFailed(reason) => (
                match reason {
                    CommandFailure::Unavailable => "command_unavailable",
                    CommandFailure::Timeout => "command_timeout",
                    CommandFailure::Truncated => "command_truncated",
                    CommandFailure::InvalidOutput => "command_invalid_output",
                    CommandFailure::SelectionTooLarge => "command_selection_too_large",
                    CommandFailure::Cancelled => "cancelled",
                },
                None,
                None,
                None,
            ),
            StageOutcome::Delivered { .. } => return Err("result mismatch".into()),
        };
        let stage2_us = timing
            .stage2_done
            .and_then(|t| t.checked_duration_since(stopped))
            .map(|d| d.as_micros());
        let chunks = daemon
            .stage_chunk_durations()
            .map(|values| values.iter().map(|d| d.as_micros()).collect::<Vec<_>>());
        let terminal_sockets = socket_snapshot(runtime);
        let terminal_workers = worker_snapshot(&asr_metadata, &llama_metadata);
        prior_terminal = Some(
            serde_json::json!({"utterance_id":id,"status":status,"fallback_reason":fallback_reason,
            "terminal_sockets":terminal_sockets,"terminal_workers":terminal_workers}),
        );
        if cohort == "prime" {
            prime_id = if status == "delivered" && fallback_reason.is_none() {
                Some(id)
            } else {
                None
            };
        }
        let record = serde_json::json!({"utterance_id":id,"status":status,"raw_asr":raw_asr,"text":text,"fallback_reason":fallback_reason,"total_chunks":timing.total_chunks,"fallback_chunks":timing.fallback_chunks,"post_vad_ms":timing.post_vad.as_millis(),"asr_ms":timing.asr.as_millis(),"cleanup_ms":timing.cleanup.as_millis(),"stop_to_stage2_done_us":stage2_us,"chunk_durations_us":chunks,"stop_to_terminal_ms":ended.duration_since(stopped).as_millis(),"trigger_to_terminal_ms":ended.duration_since(trigger).as_millis(),"capture_completed":capture_completed,"requested_samples":requested_samples,"paced_capture_us":stopped.duration_since(capture_start).as_micros(),"mode":mode,"cohort":cohort,"idle_elapsed_ms":idle_elapsed_ms,"unload_api_called":unload_called,"unload_confirmed":unload_confirmed,"unload_observation":unload_observation,"socket_after_idle":after_idle,"warm_observation":warm_observation,"terminal_sockets":terminal_sockets,"terminal_workers":terminal_workers,"pretrigger_monotonic_ns":pretrigger_ns,"stop_monotonic_ns":stop_ns,"terminal_monotonic_ns":terminal_ns});
        serde_json::to_writer(&mut out, &record)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    daemon.shutdown()?;
    Ok(())
}
fn main() {
    if run().is_err() {
        eprintln!("paced reference failed");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cold_unload_needs_retained_worker_and_reaped_llama() {
        let socket = serde_json::json!({"socket":true,"mode":0o600,"uid":unsafe { libc::geteuid() },"dev":1,"ino":2});
        let workers = serde_json::json!({"asr":{"pid":11,"start_ticks":10,"exe_dev":1,"exe_ino":10},"llm":{"pid":12,"start_ticks":11,"exe_dev":1,"exe_ino":11}});
        let sockets = serde_json::json!({"asr":socket,"llm":socket});
        let mut evidence = serde_json::json!({"kind":"controlled_cold","prior":{"status":"delivered","fallback_reason":null,"terminal_sockets":sockets,"terminal_workers":workers},
            "before":{"sockets":sockets,"workers":workers},"after":{"sockets":{"asr":socket,"llm":null},"workers":{"asr":workers["asr"],"llm":null}},
            "elapsed_before_ms":100,"explicit_returned":true,"cold_notice":true});
        assert!(observed_cold_unload(&evidence));
        evidence["after"]["workers"]["asr"]["pid"] = serde_json::json!(99);
        assert!(!observed_cold_unload(&evidence));
        evidence["after"]["workers"]["asr"] = workers["asr"].clone();
        evidence["kind"] = serde_json::json!("actual_idle");
        evidence["idle_elapsed_ms"] = serde_json::json!(600_000);
        assert!(observed_cold_unload(&evidence));
        evidence["idle_elapsed_ms"] = serde_json::json!(599_999);
        assert!(!observed_cold_unload(&evidence));
    }
    #[test]
    fn worker_identity_includes_children_spawned_by_other_threads() {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut child = std::process::Command::new("/usr/bin/sleep")
                .arg("10")
                .spawn()
                .unwrap();
            ready_tx.send(child.id()).unwrap();
            let _ = stop_rx.recv();
            child.kill().unwrap();
            child.wait().unwrap();
        });
        let pid = ready_rx.recv().unwrap();
        let asr = std::fs::metadata("/usr/bin/sleep").unwrap();
        let llama = std::fs::metadata("/usr/bin/true").unwrap();
        let observed = worker_snapshot(&asr, &llama);
        stop_tx.send(()).unwrap();
        thread.join().unwrap();
        assert_eq!(observed["asr"]["pid"].as_u64(), Some(pid as u64));
        assert!(observed["asr"]["start_ticks"]
            .as_u64()
            .is_some_and(|value| value > 0));
        assert!(observed["llm"].is_null());
    }
    #[test]
    fn startup_failure_codes_are_distinct_and_recording_is_not_failure() {
        assert_eq!(start_failure_label(StartOutcome::Recording), None);
        assert_eq!(start_failure_label(StartOutcome::Busy), Some("busy"));
        assert_eq!(
            start_failure_label(StartOutcome::MicUnavailable),
            Some("mic_unavailable")
        );
        assert_eq!(
            start_failure_label(StartOutcome::CudaUnavailable),
            Some("cuda_unavailable")
        );
        assert_eq!(
            start_failure_label(StartOutcome::AsrTimeout),
            Some("asr_timeout")
        );
        assert_eq!(
            start_failure_label(StartOutcome::AsrCrashed),
            Some("asr_crashed")
        );
        assert_eq!(
            start_failure_label(StartOutcome::AsrFailed),
            Some("asr_failed")
        );
    }
    #[test]
    fn pcm_duration_uses_actual_16khz_sample_count() {
        assert_eq!(pcm_duration(1600), Some(Duration::from_millis(100)));
        assert_eq!(pcm_duration(80_000), Some(Duration::from_secs(5)));
        assert_eq!(
            pcm_duration(1),
            Some(Duration::from_micros(62) + Duration::from_nanos(500))
        );
        assert_eq!(pcm_duration(120 * 16_000 + 1), None);
    }
}
