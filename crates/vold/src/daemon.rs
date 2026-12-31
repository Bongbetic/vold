//! Full M2 desktop daemon coordinator tying together `session`, `policy`, `delivery`, `ipc`, and `store`.
use crate::cleanup::Profile;
use crate::config::VoldConfig;
use crate::delivery::{
    chunk_text, classify_offer, execute_pre_paste_action_for_target, has_text_mime,
    is_secret_offer, ClipboardAdapter, ClipboardClass, ClipboardSnapshot, DeliveryError,
    DirectTyper, PasteShortcut, PasteTarget, PendingRestoreManager, SourceOwnership,
    MAX_DIRECT_TYPE_CHUNK_CHARS,
};
use crate::ipc::{ControlHandler, EventSink};
use crate::policy::{
    AuthorizedEffect, CommandClipboardProbe, PolicyEngine, PolicyError, PreStagingContext,
    TargetDestination, UtterancePolicy,
};
use crate::session::{SessionCache, SessionUpdate};
use crate::store::{HistoryRecord, SqliteStore, VoldStore};
use serde::Serialize;
use serde_json::json;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;
use vold_contract::{
    CommandMode, ControlRequest, ControlRequestWire, ControlResponse, ControlResponseWire,
    DictAction, Event, EventWire, ExitCode, FallbackReason, HistoryAction, Mode, NoticeCode,
    Outcome, SnippetAction, State,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessedUtterance {
    pub raw_asr: String,
    pub final_text: String,
    pub fallback_used: bool,
    pub fallback_reason: Option<FallbackReason>,
    pub fallback_chunks: u32,
    pub total_chunks: u32,
}

#[derive(Clone, Debug)]
struct StagedDispatch {
    utterance_id: u64,
    mode: Mode,
    profile: Profile,
    app_id: Option<String>,
    is_xwayland: bool,
    sensitive: bool,
    source_id: u64,
    snapshot: ClipboardSnapshot,
    text: String,
    raw_asr: String,
    shortcut: PasteShortcut,
    fallback_used: bool,
    fallback_reason: Option<FallbackReason>,
    fallback_chunks: u32,
    total_chunks: u32,
}

#[derive(Clone, Debug)]
struct CommandClipSession {
    original_snapshot: ClipboardSnapshot,
    initial_text_bytes: Vec<u8>,
}

fn profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Default => "default",
        Profile::Code => "code",
        Profile::Prompt => "prompt",
        Profile::Document => "document",
    }
}

const MAX_RECENT_OUTCOMES: usize = 20;

/// Strictly redacted outcome entry for the dashboard (`R4`: zero transcript/title/app text).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RedactedOutcomeRecord {
    pub utterance_id: Option<u64>,
    pub mode: Option<Mode>,
    pub outcome: Outcome,
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing: Option<AttemptTiming>,
    pub fallback_used: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AttemptTiming {
    pub capture_ms: u64,
    pub post_vad_ms: Option<u64>,
    pub mel_frames: Option<u64>,
    pub expected_encoder_frames: Option<u64>,
    pub asr_ms: Option<u64>,
    pub cleanup_ms: Option<u64>,
}

#[derive(Default)]
struct GpuCache {
    pending: Option<std::sync::mpsc::Receiver<(Instant, Option<serde_json::Value>)>>,
    sample: Option<(Instant, serde_json::Value)>,
    last_start: Option<Instant>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl GpuCache {
    fn get(&mut self) -> Option<serde_json::Value> {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            let _ = self.worker.take().unwrap().join();
        }
        let mut worker = None;
        let result = self.get_with(Instant::now(), || {
            let (tx, rx) = std::sync::mpsc::channel();
            worker = Some(std::thread::spawn(move || {
                let value = query_gpu_vram_once();
                let _ = tx.send((Instant::now(), value));
            }));
            rx
        });
        if let Some(worker) = worker {
            if let Some(previous) = self.worker.replace(worker) {
                let _ = previous.join();
            }
        }
        result
    }

    fn get_with(
        &mut self,
        now: Instant,
        start: impl FnOnce() -> std::sync::mpsc::Receiver<(Instant, Option<serde_json::Value>)>,
    ) -> Option<serde_json::Value> {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((collected, value)) => {
                    self.sample = value.map(|v| (collected, v));
                    self.pending = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.pending = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => (),
            }
        }
        if self.pending.is_none()
            && self
                .last_start
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(5))
        {
            self.pending = Some(start());
            self.last_start = Some(now);
        }
        self.sample
            .as_ref()
            .filter(|(t, _)| now.saturating_duration_since(*t) < Duration::from_secs(15))
            .map(|(_, v)| v.clone())
    }
}

impl Drop for GpuCache {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn query_gpu_vram_once() -> Option<serde_json::Value> {
    let mut command = Command::new("nvidia-smi");
    command.args([
        "--query-gpu=name,memory.used,memory.total",
        "--format=csv,noheader,nounits",
    ]);
    let output = gpu_probe_output(command)?;
    let line = String::from_utf8_lossy(&output)
        .lines()
        .next()?
        .trim()
        .to_string();
    let mut parts = line.split(',').map(str::trim);
    Some(
        json!({"name": parts.next()?.to_string(), "used_mib": parts.next()?.parse::<u64>().ok()?, "total_mib": parts.next()?.parse::<u64>().ok()?}),
    )
}

fn gpu_probe_output(mut command: Command) -> Option<Vec<u8>> {
    use std::io::{ErrorKind, Read};
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let group = child.id() as libc::pid_t;
    let mut pipe = child.stdout.take()?;
    let flags = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL) };
    let configured = flags >= 0
        && unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0;
    let start = Instant::now();
    let mut output = Vec::new();
    let mut status = None;
    let mut eof = false;
    if configured {
        loop {
            if start.elapsed() >= Duration::from_secs(1) {
                break;
            }
            if status.is_none() {
                match child.try_wait() {
                    Ok(s) => status = s,
                    Err(_) => break,
                }
            }
            if !eof {
                let mut buf = [0u8; 1024];
                match pipe.read(&mut buf) {
                    Ok(0) => eof = true,
                    Ok(n) if output.len() + n <= 8192 => output.extend_from_slice(&buf[..n]),
                    Ok(_) => break,
                    Err(e)
                        if e.kind() == ErrorKind::WouldBlock
                            || e.kind() == ErrorKind::Interrupted =>
                    {
                        ()
                    }
                    Err(_) => break,
                }
            }
            if eof && status.is_some() {
                return status.filter(|s| s.success()).map(|_| output);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    unsafe {
        libc::kill(-group, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

#[cfg(test)]
mod gpu_probe_tests {
    use super::*;
    #[test]
    fn shutdown_reaps_pending_gpu_probe() {
        use std::os::unix::fs::PermissionsExt;
        if let Some(marker) = std::env::var_os("VOLD_GPU_SHUTDOWN_MARKER") {
            let mut cache = GpuCache::default();
            cache.get();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !std::path::Path::new(&marker).exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(std::path::Path::new(&marker).exists());
            drop(cache);
            return;
        }
        let dir = std::env::temp_dir().join(format!("vold-gpu-shutdown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let probe = dir.join("nvidia-smi");
        std::fs::write(
            &probe,
            "#!/bin/sh\necho $$ > \"$VOLD_GPU_SHUTDOWN_MARKER\"\nexec /bin/sleep 4\n",
        )
        .unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let marker = dir.join("pid");
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "daemon::gpu_probe_tests::shutdown_reaps_pending_gpu_probe",
            ])
            .env("VOLD_GPU_SHUTDOWN_MARKER", &marker)
            .env("PATH", &dir)
            .status()
            .unwrap();
        assert!(status.success());
        let pid: i32 = std::fs::read_to_string(&marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        if alive {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
        assert!(!alive, "probe survived cache shutdown");
    }

    #[test]
    fn delayed_gpu_sample_expires_at_collection_time() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send((
            Instant::now() - Duration::from_secs(16),
            Some(json!({"used_mib": 1})),
        ))
        .unwrap();
        let mut cache = GpuCache {
            pending: Some(rx),
            sample: None,
            last_start: Some(Instant::now()),
            worker: None,
        };
        assert!(cache.get().is_none());
    }

    #[test]
    fn deterministic_cache_single_flight_and_expiry() {
        let base = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut rx = Some(rx);
        let starts = std::cell::Cell::new(0);
        let mut cache = GpuCache::default();
        assert!(cache
            .get_with(base, || {
                starts.set(starts.get() + 1);
                rx.take().unwrap()
            })
            .is_none());
        for n in 1..10 {
            assert!(cache
                .get_with(base + Duration::from_secs(n), || panic!(
                    "overlapping probe"
                ))
                .is_none());
        }
        assert_eq!(starts.get(), 1);
        tx.send((base, Some(json!({"used_mib": 1})))).unwrap();
        let (_tx2, rx2) = std::sync::mpsc::channel();
        assert!(cache
            .get_with(base + Duration::from_secs(10), || rx2)
            .is_some());
        assert!(cache
            .get_with(base + Duration::from_secs(15), || panic!("probe pending"))
            .is_none());
    }

    #[test]
    fn probe_output_boundary_is_enforced() {
        for (size, accepted) in [(8192, true), (8193, false)] {
            let mut command = Command::new("sh");
            let pid_path =
                std::env::temp_dir().join(format!("vold-gpu-cap-{}-{size}", std::process::id()));
            command.args([
                "-c",
                &format!("echo $$ > \"$1\"; head -c {size} /dev/zero"),
                "probe",
            ]);
            command.arg(&pid_path);
            let result = gpu_probe_output(command);
            assert_eq!(result.as_ref().map(Vec::len), accepted.then_some(size));
            let pid: libc::pid_t = std::fs::read_to_string(&pid_path)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "probe was not reaped");
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
            std::fs::remove_file(pid_path).unwrap();
        }
    }

    #[test]
    fn inherited_stdout_cannot_hold_probe_open() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 2 & exit 0"]);
        let start = Instant::now();
        let _ = gpu_probe_output(command);
        assert!(start.elapsed() < Duration::from_millis(1500));
    }
}

fn ok_response(state: State, utterance_id: Option<u64>) -> ControlResponse {
    ok_data_response(state, utterance_id, None)
}

fn ok_data_response(
    state: State,
    utterance_id: Option<u64>,
    data: Option<serde_json::Value>,
) -> ControlResponse {
    ControlResponse::try_from(ControlResponseWire::Success {
        ok: true,
        state,
        utterance_id,
        data,
    })
    .expect("valid success response")
}

fn err_response(code: &str, exit_code: ExitCode, message: &str) -> ControlResponse {
    ControlResponse::try_from(ControlResponseWire::Error {
        ok: false,
        code: code.to_string(),
        exit_code: exit_code as u8,
        message: message.to_string(),
    })
    .expect("valid error response")
}

fn outcome_code(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::NoTargetWindow => "NO_TARGET_WINDOW",
        Outcome::PrivacyBlocked => "PRIVACY_BLOCKED",
        Outcome::CommandEmptyClipboard => "COMMAND_EMPTY_CLIPBOARD",
        Outcome::CommandNonTextClipboard => "COMMAND_NON_TEXT_CLIPBOARD",
        Outcome::CommandBlockedSensitiveClipboard => "COMMAND_BLOCKED_SENSITIVE_CLIPBOARD",
        Outcome::SelectionTooLarge => "SELECTION_TOO_LARGE",
        Outcome::CommandAbortedClipboardChanged => "COMMAND_ABORTED_CLIPBOARD_CHANGED",
        Outcome::LlmUnavailable => "LLM_UNAVAILABLE",
        Outcome::PartialTypingCancelled => "PARTIAL_TYPING_CANCELLED",
        _ => "ERROR",
    }
}

fn exit_from_u8(code: u8) -> ExitCode {
    match code {
        4 => ExitCode::Busy,
        5 => ExitCode::AlreadyCommitted,
        6 => ExitCode::PartialTypingCancelled,
        7 => ExitCode::PrivacyBlocked,
        8 => ExitCode::ModelVerifyFailed,
        _ => ExitCode::General,
    }
}

fn extract_plain_text_bytes(snapshot: &ClipboardSnapshot) -> Option<Vec<u8>> {
    for mime in ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"] {
        if let Some(p) = snapshot.payloads.iter().find(|p| p.mime == mime) {
            return Some(p.bytes.clone());
        }
    }
    None
}

fn title_marker_transition(old: &str, new: &str) -> bool {
    fn base_ok(s: &str) -> bool {
        !s.trim().is_empty()
            && !s.chars().any(char::is_control)
            && !s.starts_with('*')
            && !s.ends_with('*')
    }
    fn marked(base: &str, candidate: &str) -> bool {
        base_ok(base)
            && (candidate.strip_prefix('*') == Some(base)
                || candidate.strip_suffix(" *") == Some(base))
    }
    marked(old, new) || marked(new, old)
}

fn learning_transition(
    before: &crate::session::SessionSnapshot,
    after: &crate::session::SessionSnapshot,
) -> bool {
    if before.focused_layer.is_some() || after.focused_layer.is_some() {
        return false;
    }
    let mut expected = before.clone();
    if before.focused_window != after.focused_window && before.mapped_layers != after.mapped_layers
    {
        return false;
    }
    if before.focused_window != after.focused_window {
        let (Some(old), Some(new)) = (&before.focused_window, &after.focused_window) else {
            return false;
        };
        let (Some(a), Some(b)) = (&old.title, &new.title) else {
            return false;
        };
        if old.pid.is_none()
            || old.app_id.as_deref().is_none_or(str::is_empty)
            || old.output.as_deref().is_none_or(str::is_empty)
            || old.is_xwayland
            || !title_marker_transition(a, b)
        {
            return false;
        }
        let mut same = old.clone();
        same.title = new.title.clone();
        if same != *new {
            return false;
        }
        expected.focused_window = Some(new.clone());
    }
    if expected.mapped_layers != after.mapped_layers {
        let mut matches = expected
            .mapped_layers
            .iter()
            .enumerate()
            .filter(|(_, layer)| {
                layer.namespace == "vold-overlay"
                    && before
                        .focused_window
                        .as_ref()
                        .and_then(|w| w.output.as_deref())
                        == Some(layer.output.as_str())
                    && layer.interactivity == vold_contract::LayerInteractivity::None
            });
        let Some((index, _)) = matches.next() else {
            return false;
        };
        if matches.next().is_some() {
            return false;
        }
        expected.mapped_layers.remove(index);
    }
    expected == *after
}

// This state is deliberately volatile and never serialized or logged.
#[derive(Clone)]
struct LearningCandidate {
    text: String,
    window: crate::session::WindowInfo,
    /// `None` (T2): no primary offer existed at paste time; any new text
    /// primary selection after paste qualifies, subject to alignment proof.
    offer: Option<crate::delivery::PrimaryOffer>,
    created_at: Instant,
}

/// Content-free Teach outcome codes (T1) with a one-line next action each.
/// Never carries selection or learned text (docs/design.md, R4).
fn teach_next_action(code: &str) -> &'static str {
    match code {
        "disabled" => "Learning is off — enable it in Settings, then Learn again",
        "unavailable_no_candidate" => "Dictate and paste a correction first, then Learn",
        "unavailable_no_primary_at_paste" => "Select the corrected passage now and Learn again",
        "expired" => "Teach again within 60 seconds of the paste",
        "context_window" => "Return to the window you dictated into, then Learn again",
        "context_focus_verify" => "Refocus the passage window, then Learn again",
        "context_deadline" => "Retry Learn; the desktop was too slow to verify in time",
        "selection_missing" => "Select the corrected passage again",
        "selection_stale_generation" => "Select the corrected passage again",
        "selection_secret_or_nontext" => "Select plain text (not a secret or non-text item)",
        "selection_read_failed" => "Select the corrected passage again and retry",
        "unsupported_control" => "Use Dictionary for this correction",
        "ambiguous" => "Use Dictionary for this correction, or select a tighter passage",
        "unsupported_too_many_edits" => "Use Dictionary for this correction",
        "storage" => "Retry Learn; the correction could not be saved",
        "saved" => "",
        "undone" => "",
        _ => "",
    }
}

/// Fail closed if the selected passage cannot be aligned without guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CorrectionError {
    Ambiguous,
    Unsupported,
}

#[derive(Debug, PartialEq, Eq)]
struct Edit {
    old: std::ops::Range<usize>,
    new: std::ops::Range<usize>,
}

// Only look for the next shared word within the allowed replacement length.
// Match from both ends below to reject competing boundaries, even around repeats.
// This keeps a large selection linear in length and stores only the changed spans.
fn edit_spans(old: &[String], new: &[String]) -> Result<Vec<Edit>, CorrectionError> {
    let mut edits = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            i += 1;
            j += 1;
            continue;
        }
        if i == 0 || j == 0 {
            return Err(CorrectionError::Ambiguous);
        }
        if edits.len() == crate::store::MAX_TEACH_EDITS {
            return Err(CorrectionError::Unsupported);
        }
        let a = &old[i..old.len().min(i + 9)];
        let b = &new[j..new.len().min(j + 9)];
        let (Some(x), Some(y)) = (
            a.iter().position(|w| b.contains(w)),
            b.iter().position(|w| a.contains(w)),
        ) else {
            return Err(if a.len() == 9 || b.len() == 9 {
                CorrectionError::Unsupported
            } else {
                CorrectionError::Ambiguous
            });
        };
        if x == 0 || y == 0 || a[x] != b[y] || a[x].is_empty() || old[i - 1].is_empty() {
            return Err(CorrectionError::Ambiguous);
        }
        edits.push(Edit {
            old: i..i + x,
            new: j..j + y,
        });
        i += x;
        j += y;
    }
    if i != old.len() || j != new.len() || edits.is_empty() {
        return Err(CorrectionError::Ambiguous);
    }
    Ok(edits)
}

fn correction_phrases(
    original: &str,
    selected: &str,
) -> Result<Vec<(String, String)>, CorrectionError> {
    let old: Vec<&str> = original.split_whitespace().collect();
    let new: Vec<&str> = selected.split_whitespace().collect();
    // Ignore cosmetic punctuation and capitalization of the outside anchors.
    // Inside the passage a case change can itself be a lesson.
    fn keys(words: &[&str]) -> Vec<String> {
        words
            .iter()
            .enumerate()
            .map(|(i, word)| {
                let token: String = word
                    .trim_matches(|c: char| {
                        !c.is_alphanumeric() && !unicode_normalization::char::is_combining_mark(c)
                    })
                    .nfkc()
                    .collect();
                if i == 0 || i + 1 == words.len() {
                    token.to_lowercase()
                } else {
                    token
                }
            })
            .collect()
    }
    let mut old_keys = keys(&old);
    let mut new_keys = keys(&new);
    let edits = edit_spans(&old_keys, &new_keys)?;
    let first = &edits[0];
    let last = edits.last().expect("at least one edit");
    // A common word like "the" can still be part of a unique unchanged run.
    let left = &old_keys[first.old.start.saturating_sub(8)..first.old.start];
    let right = &old_keys[last.old.end..old_keys.len().min(last.old.end + 8)];
    for context in [left, right] {
        if !context.iter().any(|w| w.chars().any(char::is_alphanumeric))
            || [&old_keys, &new_keys].iter().any(|keys| {
                keys.windows(context.len())
                    .filter(|w| *w == context)
                    .take(2)
                    .count()
                    != 1
            })
        {
            return Err(CorrectionError::Ambiguous);
        }
    }
    old_keys.reverse();
    new_keys.reverse();
    let backwards = edit_spans(&old_keys, &new_keys)?;
    if edits.len() != backwards.len()
        || edits.iter().zip(backwards.iter().rev()).any(|(f, b)| {
            f.old != (old.len() - b.old.end..old.len() - b.old.start)
                || f.new != (new.len() - b.new.end..new.len() - b.new.start)
        })
    {
        return Err(CorrectionError::Ambiguous);
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for edit in edits {
        let (spoken, replacement) = phrase_pair(&old[edit.old], &new[edit.new])?;
        let key = crate::store::normalize_key(&spoken).map_err(|_| CorrectionError::Unsupported)?;
        if let Some((prior, value)) = pairs
            .iter()
            .find(|(src, _)| crate::store::normalize_key(src).ok().as_ref() == Some(&key))
        {
            if value != &replacement || prior != &spoken {
                return Err(CorrectionError::Ambiguous);
            }
        } else {
            pairs.push((spoken, replacement));
        }
    }
    Ok(pairs)
}

fn phrase_pair(a: &[&str], b: &[&str]) -> Result<(String, String), CorrectionError> {
    if a.iter()
        .chain(b)
        .any(|word| crate::store::normalize_key(word).is_err())
    {
        return Err(CorrectionError::Unsupported);
    }
    let spoken = a.join(" ");
    let replacement = b.join(" ");
    let bounds = |s: &str| -> Option<(usize, usize)> {
        let core =
            |c: char| c.is_alphanumeric() || unicode_normalization::char::is_combining_mark(c);
        let start = s.char_indices().find(|(_, c)| core(*c))?.0;
        let (end, ch) = s.char_indices().rev().find(|(_, c)| core(*c))?;
        Some((start, end + ch.len_utf8()))
    };
    let (sa, sb) = bounds(&spoken).ok_or(CorrectionError::Unsupported)?;
    let (ra, rb) = bounds(&replacement).ok_or(CorrectionError::Unsupported)?;
    if spoken[..sa] != replacement[..ra] || spoken[sb..] != replacement[rb..] {
        return Err(CorrectionError::Unsupported);
    }
    let spoken = spoken[sa..sb].to_owned();
    let replacement = replacement[ra..rb].to_owned();
    if spoken.len() > 128 || replacement.len() > 128 {
        return Err(CorrectionError::Unsupported);
    }
    Ok((spoken, replacement))
}

pub struct DesktopDaemon<C, T, E> {
    pub config: VoldConfig,
    pub policy: PolicyEngine,
    pub session: SessionCache,
    pub clipboard: C,
    pub typer: T,
    pub events: E,
    pub store: SqliteStore,
    pub pending_restore: PendingRestoreManager,
    learning_candidate: Option<LearningCandidate>,
    learning_expired: bool,
    last_teach: Option<&'static str>,
    teach_last_code: Option<&'static str>,
    teach_attempts: u64,
    teach_context_deadline_count: u64,
    teach_candidate_absent_reason: Option<&'static str>,
    learned_applied_last_utterance: std::cell::Cell<bool>,
    partial_segments_emitted: u64,
    partial_dropped: u64,
    partial_skipped_cold: u64,
    partial_queue: crate::pipeline::PartialQueue,
    live_partial_utterance: Option<u64>,
    live_partial_last_segment: Option<u32>,
    live_partial_text: String,
    last_loop_at: Option<Instant>,
    stall_count: u64,
    last_stall_ms: u64,
    learned_snapshot: std::cell::Cell<Option<u64>>,
    learned_revoked: std::cell::Cell<Option<u64>>,
    staged: Option<StagedDispatch>,
    cmd_clip: Option<CommandClipSession>,
    attached_session: Option<(String, String, Option<String>)>,
    attach_dirty: bool,
    breaker_resets: u64,
    breaker_reset_dirty: bool,
    command_copied_at: Option<Instant>,
    cold_warmup_active: bool,
    worker_notice: Option<NoticeCode>,
    rejected_seq: u64,
    config_path: Option<PathBuf>,
    recent_outcomes: VecDeque<RedactedOutcomeRecord>,
    active_started_at: Option<(u64, Mode, Instant)>,
    gpu_cache: GpuCache,
    instance_id: String,
    pub worker_state: (&'static str, &'static str, u64),
    pub model_profile: Option<&'static str>,
    pub reset_pending: bool,
    pub last_failure: Option<&'static str>,
    pub clipboard_ready: bool,
    warned_uid: Option<u64>,
    capture_unavailable: bool,
    pub legacy_limit: Option<u64>,
    active_limit: u64,
    attempt_timing: Option<AttemptTiming>,
}

impl<C, T, E> DesktopDaemon<C, T, E>
where
    C: ClipboardAdapter,
    T: DirectTyper,
    E: EventSink,
{
    pub fn new(
        config: VoldConfig,
        session: SessionCache,
        clipboard: C,
        typer: T,
        events: E,
        store: SqliteStore,
    ) -> Result<Self, PolicyError> {
        let policy = PolicyEngine::new(config.to_policy_config())?;
        Ok(Self {
            config,
            policy,
            session,
            clipboard,
            typer,
            events,
            store,
            pending_restore: PendingRestoreManager::new(),
            learning_candidate: None,
            learning_expired: false,
            last_teach: None,
            teach_last_code: None,
            teach_attempts: 0,
            teach_context_deadline_count: 0,
            teach_candidate_absent_reason: None,
            learned_applied_last_utterance: std::cell::Cell::new(false),
            partial_segments_emitted: 0,
            partial_dropped: 0,
            partial_skipped_cold: 0,
            partial_queue: crate::pipeline::PartialQueue::new(false),
            live_partial_utterance: None,
            live_partial_last_segment: None,
            live_partial_text: String::new(),
            last_loop_at: None,
            stall_count: 0,
            last_stall_ms: 0,
            learned_snapshot: std::cell::Cell::new(None),
            learned_revoked: std::cell::Cell::new(None),
            staged: None,
            cmd_clip: None,
            attached_session: None,
            attach_dirty: false,
            breaker_resets: 0,
            breaker_reset_dirty: false,
            command_copied_at: None,
            cold_warmup_active: false,
            worker_notice: None,
            rejected_seq: 1_000_000,
            config_path: None,
            recent_outcomes: VecDeque::with_capacity(MAX_RECENT_OUTCOMES),
            active_started_at: None,
            gpu_cache: GpuCache::default(),
            instance_id: format!(
                "{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ),
            worker_state: ("unknown", "unknown", 0),
            model_profile: None,
            reset_pending: false,
            last_failure: None,
            clipboard_ready: true,
            warned_uid: None,
            capture_unavailable: false,
            legacy_limit: None,
            active_limit: 0,
            attempt_timing: None,
        })
    }

    fn passive_health(&self) -> serde_json::Value {
        let (asr, cleanup, retry_ms) = self.worker_state;
        let capture = match self.state() {
            State::ListeningPtt
            | State::ListeningToggle
            | State::ListeningCmdDraft
            | State::ListeningCmdClip => "recording",
            _ if self.capture_unavailable => "unavailable",
            _ if matches!(asr, "ready" | "cold" | "warming") => "ready",
            _ => "unknown",
        };
        json!({
            "instance_id": self.instance_id,
            "session": self.session.is_connected() && self.clipboard_ready,
            "phase": self.state(),
            "elapsed_ms": self.active_started_at.map_or(0, |(_,_,start)|start.elapsed().as_millis() as u64),
            "capture": capture, "asr": asr,
            "cleanup": if self.config.cleanup_llm.enabled { cleanup } else { "disabled" },
            "retry_ms": retry_ms, "last_failure": self.last_failure,
            "reset_count": self.breaker_resets, "reset_pending": self.reset_pending || self.breaker_reset_dirty,
            "model_profile": self.model_profile,
            "learning_enabled": self.config.learning.enabled,
            "last_teach": self.last_teach(), "can_undo": self.can_undo(),
            "teach_last_code": self.teach_last_code,
            "teach_next_action": self.teach_last_code.map(teach_next_action),
            "teach_candidate": if self.learning_expired && self.learning_candidate.is_none() { "expired" } else if self.learning_candidate.is_some() { "available" } else { "none" },
            "teach_candidate_absent_reason": if self.learning_candidate.is_some() { None } else { self.teach_candidate_absent_reason },
            "teach_attempts": self.teach_attempts,
            "teach_context_deadline_count": self.teach_context_deadline_count,
            "teach_dictionary_fallback": matches!(self.teach_last_code, Some("ambiguous" | "unsupported_control" | "unsupported_too_many_edits")),
            "learned_pairs": self.store.learned_count().unwrap_or(0),
            "learned_applied_last_utterance": self.learned_applied_last_utterance.get(),
            "live_transcript_enabled": self.config.live_transcript.enabled,
            "partial_segments_emitted": self.partial_segments_emitted,
            "partial_dropped": self.partial_dropped,
            "partial_skipped_cold": self.partial_skipped_cold,
            "stall_count": self.stall_count,
            "last_stall_ms": self.last_stall_ms,
            "protocol": match self.clipboard.protocol() {
                vold_contract::DataControlProtocol::ExtDataControlV1 => "ext-data-control-v1",
                _ => "zwlr_data_control_v1",
            }
        })
    }

    pub fn capture_elapsed(&self, now: Instant) -> Duration {
        self.active_started_at
            .map_or(Duration::ZERO, |(_, _, start)| {
                now.saturating_duration_since(start)
            })
    }

    pub fn recording_limit(&self) -> u32 {
        self.active_limit as u32
    }
    pub fn mark_capture_end(&mut self, now: Instant) {
        self.attempt_timing = Some(AttemptTiming {
            capture_ms: self.capture_elapsed(now).as_millis() as u64,
            ..Default::default()
        });
    }
    pub fn record_stage_timing(&mut self, t: crate::pipeline::StageTiming) {
        if let Some(m) = self.attempt_timing.as_mut() {
            if !t.post_vad.is_zero() {
                m.post_vad_ms = Some(t.post_vad.as_millis() as u64);
                let frames = t.post_vad.as_millis() as u64 / 10 + 1;
                m.mel_frames = Some(frames);
                m.expected_encoder_frames = Some(frames.div_ceil(8));
            }
            m.asr_ms = (!t.asr.is_zero()).then_some(t.asr.as_millis() as u64);
            m.cleanup_ms = (!t.cleanup.is_zero()).then_some(t.cleanup.as_millis() as u64);
        }
    }
    /// T3.4 stall detector: detection/evidence only, never self-kills.
    pub fn note_loop_iteration(&mut self, now: Instant) {
        if let Some(prev) = self.last_loop_at {
            let gap_ms = now.saturating_duration_since(prev).as_millis() as u64;
            if gap_ms > 500 {
                self.stall_count = self.stall_count.saturating_add(1);
                self.last_stall_ms = (gap_ms / 100) * 100;
            }
        }
        self.last_loop_at = Some(now);
    }

    pub fn tick_capture_limit(&mut self, now: Instant) {
        self.note_loop_iteration(now);
        if !matches!(
            self.state(),
            State::ListeningPtt
                | State::ListeningToggle
                | State::ListeningCmdDraft
                | State::ListeningCmdClip
        ) {
            return;
        }
        let Some(uid) = self.policy.active_utterance_id() else {
            return;
        };
        let remaining =
            Duration::from_secs(self.active_limit).saturating_sub(self.capture_elapsed(now));
        if remaining.is_zero() {
            self.stop_recording();
        } else if self.capture_elapsed(now)
            >= Duration::from_secs(self.active_limit.saturating_sub(15).max(1))
            && self.warned_uid != Some(uid)
        {
            self.warned_uid = Some(uid);
            if let Ok(event) = Event::redacted(EventWire::TransientNotice {
                code: NoticeCode::MaxUtteranceWarning,
                utterance_id: Some(uid),
                duration_ms: Some(2000),
                output: self.session.active_output(),
            }) {
                let _ = self.events.publish(&event);
            }
        }
    }

    pub fn report_chunk(&mut self, uid: u64, current: u32, total: u32) {
        if self.policy.active_utterance_id() != Some(uid) {
            return;
        }
        if self.policy.begin_formatting(uid) {
            self.emit_state_changed(
                self.policy.active_mode(),
                Some(uid),
                self.policy.active_profile(),
                self.active_app_id(),
                self.policy.latches().is_some_and(|l| l.sensitive),
            );
        }
        if let Ok(e) = Event::redacted(EventWire::ChunkProgress {
            utterance_id: uid,
            current_chunk: current,
            total_chunks: total,
        }) {
            let _ = self.events.publish(&e);
        }
    }

    fn stop_recording(&mut self) -> ControlResponse {
        if let Some(uid) = self.policy.handle_stop() {
            self.emit_state_changed(
                self.policy.active_mode(),
                Some(uid),
                self.policy.active_profile(),
                self.active_app_id(),
                self.policy.latches().is_some_and(|l| l.sensitive),
            );
        }
        ok_response(self.policy.state(), self.policy.active_utterance_id())
    }

    pub fn set_config_path(&mut self, path: PathBuf) {
        self.config_path = Some(path);
    }

    pub fn emit_audio_level(&mut self, utterance_id: u64, rms: f64) {
        let clamped = if rms.is_finite() {
            rms.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if let Ok(ev) = Event::redacted(EventWire::AudioLevel {
            utterance_id,
            rms: clamped,
        }) {
            let _ = self.events.publish(&ev);
        }
    }

    pub fn breaker_resets(&self) -> u64 {
        self.breaker_resets
    }

    pub fn take_breaker_reset(&mut self) -> bool {
        let dirty = self.breaker_reset_dirty;
        self.breaker_reset_dirty = false;
        dirty
    }

    pub fn attached_session(&self) -> Option<&(String, String, Option<String>)> {
        self.attached_session.as_ref()
    }

    pub fn take_pending_attach(&mut self) -> Option<(String, String, Option<String>)> {
        if self.attach_dirty {
            self.attach_dirty = false;
            self.attached_session.clone()
        } else {
            None
        }
    }

    pub fn active_command_clip_source(&self) -> Option<String> {
        let bytes = &self.cmd_clip.as_ref()?.initial_text_bytes;
        std::str::from_utf8(bytes).ok().map(str::to_string)
    }

    fn load_manual_entries(&self) -> Option<Vec<crate::cleanup::Entry>> {
        let mut entries = Vec::new();
        for r in self.store.dict_list().ok()? {
            entries.push(crate::cleanup::Entry::replacement(
                &r.spoken_norm,
                &r.canonical,
            ));
        }
        for snippet in self.store.snippet_list().ok()? {
            if snippet.enabled {
                entries.push(crate::cleanup::Entry::snippet(
                    &snippet.trigger_norm,
                    &snippet.body,
                ));
            }
        }
        Some(entries)
    }

    fn manual_recovery(&self, raw: &str, profile: Profile) -> Option<String> {
        crate::cleanup::PreparedText::new(raw, profile, &self.load_manual_entries()?)
            .ok()?
            .fallback()
            .ok()
    }

    pub fn load_rule_entries(&self) -> Vec<crate::cleanup::Entry> {
        let dictionary = self.store.dict_list();
        let snippets = self.store.snippet_list();
        let manual_complete = dictionary.is_ok() && snippets.is_ok();
        let mut entries = Vec::new();
        if let Ok(records) = dictionary {
            entries.extend(
                records
                    .into_iter()
                    .map(|r| crate::cleanup::Entry::replacement(&r.spoken_norm, &r.canonical)),
            );
        }
        if let Ok(records) = snippets {
            entries.extend(
                records
                    .into_iter()
                    .filter(|r| r.enabled)
                    .map(|r| crate::cleanup::Entry::snippet(&r.trigger_norm, &r.body)),
            );
        }
        let eligible = manual_complete
            && self.config.learning.enabled
            && matches!(self.policy.active_mode(), Some(Mode::Ptt | Mode::Toggle))
            && self.policy.latches().is_some_and(|l| !l.sensitive)
            && self
                .session
                .snapshot()
                .focused_window
                .as_ref()
                .is_some_and(|w| self.learning_window_eligible(w));
        self.learned_applied_last_utterance.set(false);
        if eligible {
            if let Ok(learned) = self.store.learned_phrases() {
                if !learned.is_empty() {
                    self.learned_applied_last_utterance.set(true);
                    if let Some(uid) = self.policy.active_utterance_id() {
                        if self.learned_snapshot.get() != Some(uid) {
                            self.learned_snapshot.set(Some(uid));
                            self.learned_revoked.set(None);
                        }
                    }
                }
                entries.extend(learned.into_iter().map(|(spoken, replacement)| {
                    crate::cleanup::Entry::learned(&spoken, &replacement)
                }));
            }
        }
        entries
    }

    fn learned_delivery_revoked(&self, uid: u64) -> bool {
        if self.learned_snapshot.get() != Some(uid) {
            return false;
        }
        self.learned_revoked.get() == Some(uid)
            || !self.config.learning.enabled
            || !matches!(self.policy.active_mode(), Some(Mode::Ptt | Mode::Toggle))
            || !self
                .policy
                .latches()
                .is_some_and(|l| !l.sensitive && !l.focus_invalidated)
            || !self
                .session
                .snapshot()
                .focused_window
                .as_ref()
                .is_some_and(|window| self.learning_window_eligible(window))
    }

    pub fn abort_from_pipeline(&mut self, utterance_id: u64, outcome: Outcome) {
        if !self.policy.abort_active(utterance_id) {
            return;
        }
        if self.learned_snapshot.get() == Some(utterance_id) {
            self.learned_snapshot.set(None);
            self.learned_revoked.set(None);
        }
        if let Some(stage) = self.staged.take() {
            if self.clipboard_ready
                && self.clipboard.ownership(stage.source_id) == SourceOwnership::Owned
                && (stage.snapshot.payloads.is_empty()
                    || self
                        .clipboard
                        .restore(stage.source_id, &stage.snapshot)
                        .is_err())
            {
                let _ = self.clipboard.clear_if_owned(stage.source_id);
            }
        }
        self.cmd_clip = None;
        self.command_copied_at = None;
        self.clear_cold_warmup(utterance_id);
        self.emit_completed(Some(utterance_id), outcome, false, None, 0, 1);
        self.emit_state_changed(None, None, None, None, false);
    }

    pub fn state(&self) -> State {
        self.policy.state()
    }

    pub fn has_staged(&self) -> bool {
        self.staged.is_some()
    }

    pub fn clear_live_partials(&mut self) {
        self.live_partial_text.clear();
        self.live_partial_utterance = None;
        self.live_partial_last_segment = None;
        self.partial_queue.invalidate(None);
    }

    /// Sync drop/skip counters from the pipeline-owned segment queue (T5).
    pub fn sync_partial_counters(&mut self, dropped: u64, skipped_cold: u64) {
        self.partial_dropped = dropped;
        self.partial_skipped_cold = skipped_cold;
    }

    pub fn enqueue_partial(
        &mut self,
        request: crate::pipeline::PartialRequest,
    ) -> crate::pipeline::EnqueueOutcome {
        let outcome = self.partial_queue.enqueue(request);
        self.partial_dropped = self.partial_queue.dropped();
        self.partial_skipped_cold = self.partial_queue.skipped_cold();
        outcome
    }

    /// T5/T6: accept a display-only segment result. Gated on
    /// `live_transcript.enabled`, the active utterance, monotonic
    /// segment ids, and the sensitive latch (§8); the published event
    /// rides the private events socket, and `Event::redacted` strips
    /// its text for any logging/replay path.
    pub fn submit_partial_text(
        &mut self,
        utterance_id: u64,
        segment_id: u32,
        text: &str,
        final_segment: bool,
    ) -> bool {
        if !self.config.live_transcript.enabled || text.trim().is_empty() {
            return false;
        }
        if self.policy.latches().is_some_and(|l| l.sensitive) {
            self.clear_live_partials();
            return false;
        }
        if self.policy.active_utterance_id() != Some(utterance_id) {
            return false;
        }
        if self.live_partial_utterance == Some(utterance_id) {
            if self
                .live_partial_last_segment
                .is_some_and(|last| segment_id <= last)
            {
                return false;
            }
        } else {
            self.live_partial_text.clear();
            self.live_partial_last_segment = None;
        }
        let Ok(event) = Event::try_from(EventWire::PartialTranscript {
            utterance_id,
            segment_id,
            text: text.to_string(),
            final_segment,
        }) else {
            return false;
        };
        if !self.live_partial_text.is_empty() && !self.live_partial_text.ends_with(' ') {
            self.live_partial_text.push(' ');
        }
        self.live_partial_text.push_str(text);
        self.live_partial_utterance = Some(utterance_id);
        self.live_partial_last_segment = Some(segment_id);
        self.partial_segments_emitted = self.partial_segments_emitted.saturating_add(1);
        let _ = self.events.publish(&event);
        true
    }

    pub fn live_partial_text(&self) -> &str {
        &self.live_partial_text
    }

    /// Fixed, content-free outcome of the most recent Teach or undo attempt.
    pub fn last_teach(&self) -> Option<&'static str> {
        self.last_teach
    }

    fn set_teach(&mut self, legacy: &'static str, code: &'static str) {
        self.last_teach = Some(legacy);
        self.teach_last_code = Some(code);
        self.teach_attempts = self.teach_attempts.saturating_add(1);
        if code == "context_deadline" {
            self.teach_context_deadline_count = self.teach_context_deadline_count.saturating_add(1);
        }
    }

    pub fn teach_last_code(&self) -> Option<&'static str> {
        self.teach_last_code
    }

    /// Whether the private phrase store currently has a one-step undo record.
    pub fn can_undo(&self) -> bool {
        self.store.learned_undo_available().unwrap_or(false)
    }

    fn learning_window_eligible(&self, window: &crate::session::WindowInfo) -> bool {
        let snapshot = self.session.snapshot();
        let config = self.config.to_policy_config();
        let Ok(compiled) = crate::policy::CompiledPolicyRules::compile(&config) else {
            return false;
        };
        let Some(app_id) = window.app_id.as_deref().filter(|s| !s.is_empty()) else {
            return false;
        };
        self.session.is_connected()
            && snapshot.focused_window.as_ref() == Some(window)
            && !crate::policy::has_ambiguous_layer_for_window(&config, &snapshot)
            && !crate::policy::is_sensitive_window(&config, &compiled, window)
            && !crate::policy::is_terminal_app(&config, app_id)
    }

    pub fn learn_with_focus(
        &mut self,
        verify: impl FnMut(&crate::session::WindowInfo, Instant) -> bool,
    ) -> ControlResponse {
        self.learn_with_focus_clock(verify, Instant::now)
    }

    fn learn_with_focus_clock(
        &mut self,
        mut verify: impl FnMut(&crate::session::WindowInfo, Instant) -> bool,
        mut now: impl FnMut() -> Instant,
    ) -> ControlResponse {
        // T1: peek-validate-commit. Failed attempts retain the candidate
        // until its original 60 s expiry; only success/terminal expiry take it.
        if !self.config.learning.enabled {
            self.set_teach("disabled", "disabled");
            return err_response("LEARN_DISABLED", ExitCode::General, "Learning is disabled");
        }
        let Some(candidate) = self.learning_candidate.clone() else {
            if std::mem::take(&mut self.learning_expired) {
                self.set_teach("expired", "expired");
                return err_response("LEARN_EXPIRED", ExitCode::General, "Correction expired");
            }
            let code = if self.teach_candidate_absent_reason == Some("no_primary_offer") {
                "unavailable_no_primary_at_paste"
            } else {
                "unavailable_no_candidate"
            };
            self.set_teach("unavailable", code);
            return err_response(
                "LEARN_UNAVAILABLE",
                ExitCode::General,
                "No recent correction is available",
            );
        };
        let deadline = now() + Duration::from_millis(150);
        if now().saturating_duration_since(candidate.created_at) >= Duration::from_secs(60) {
            self.learning_candidate = None;
            self.learning_expired = true;
            self.set_teach("expired", "expired");
            return err_response("LEARN_EXPIRED", ExitCode::General, "Correction expired");
        }
        if !self.learning_window_eligible(&candidate.window) {
            self.set_teach("context", "context_window");
            return err_response(
                "LEARN_CONTEXT",
                ExitCode::General,
                "Teach is unavailable in this context",
            );
        }
        if !verify(&candidate.window, deadline) {
            self.set_teach("context", "context_focus_verify");
            return err_response(
                "LEARN_CONTEXT",
                ExitCode::General,
                "Teach is unavailable in this context",
            );
        }
        if now() >= deadline {
            self.set_teach("context", "context_deadline");
            return err_response(
                "LEARN_CONTEXT",
                ExitCode::General,
                "Teach is unavailable in this context",
            );
        }
        let Ok(offer) = self.clipboard.primary_offer() else {
            self.set_teach("selection", "selection_missing");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Selection unavailable",
            );
        };
        let stale_generation = candidate.offer.as_ref().is_some_and(|stored| {
            offer.connection_id != stored.connection_id || offer.generation <= stored.generation
        });
        let secret_or_nontext = is_secret_offer(
            &crate::delivery::ClipboardOffer {
                mimes: offer.mimes.clone(),
            },
            &self.config.privacy.secret_clipboard_mimes,
        ) || !has_text_mime(&crate::delivery::ClipboardOffer {
            mimes: offer.mimes.clone(),
        });
        if now() >= deadline {
            self.set_teach("selection", "context_deadline");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Select the corrected passage again",
            );
        }
        if stale_generation {
            self.set_teach("selection", "selection_stale_generation");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Select the corrected passage again",
            );
        }
        if secret_or_nontext {
            self.set_teach("selection", "selection_secret_or_nontext");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Select the corrected passage again",
            );
        }
        let remaining = deadline.saturating_duration_since(now());
        if remaining.is_zero() {
            self.set_teach("selection", "context_deadline");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Selection unavailable",
            );
        }
        let Ok(bytes) = self.clipboard.read_primary(
            offer.connection_id,
            offer.generation,
            64 * 1024,
            remaining,
        ) else {
            self.set_teach("selection", "selection_read_failed");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Selection unavailable",
            );
        };
        if bytes.len() > 64 * 1024 {
            self.set_teach("selection", "selection_read_failed");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Selection unavailable",
            );
        }
        if now() >= deadline {
            self.set_teach("context", "context_deadline");
            return err_response(
                "LEARN_CONTEXT",
                ExitCode::General,
                "Teach is unavailable in this context",
            );
        }
        if now().saturating_duration_since(candidate.created_at) >= Duration::from_secs(60) {
            self.learning_candidate = None;
            self.learning_expired = true;
            self.set_teach("expired", "expired");
            return err_response("LEARN_EXPIRED", ExitCode::General, "Correction expired");
        }
        if !self.learning_window_eligible(&candidate.window) {
            self.set_teach("context", "context_window");
            return err_response(
                "LEARN_CONTEXT",
                ExitCode::General,
                "Teach is unavailable in this context",
            );
        }
        if !verify(&candidate.window, deadline) {
            self.set_teach("context", "context_focus_verify");
            return err_response(
                "LEARN_CONTEXT",
                ExitCode::General,
                "Teach is unavailable in this context",
            );
        }
        if now() >= deadline {
            self.set_teach("context", "context_deadline");
            return err_response(
                "LEARN_CONTEXT",
                ExitCode::General,
                "Teach is unavailable in this context",
            );
        }
        if now().saturating_duration_since(candidate.created_at) >= Duration::from_secs(60) {
            self.learning_candidate = None;
            self.learning_expired = true;
            self.set_teach("expired", "expired");
            return err_response("LEARN_EXPIRED", ExitCode::General, "Correction expired");
        }
        let Ok(selection) = std::str::from_utf8(&bytes) else {
            self.set_teach("selection", "selection_read_failed");
            return err_response(
                "LEARN_SELECTION",
                ExitCode::General,
                "Selection unavailable",
            );
        };
        if selection.chars().any(char::is_control) {
            self.set_teach("unsupported", "unsupported_control");
            return err_response(
                "LEARN_UNSUPPORTED",
                ExitCode::General,
                "Use Dictionary for this correction",
            );
        }
        let pairs = match correction_phrases(&candidate.text, selection) {
            Ok(pairs) => pairs,
            Err(CorrectionError::Ambiguous) => {
                self.set_teach("ambiguous", "ambiguous");
                return err_response(
                    "LEARN_AMBIGUOUS",
                    ExitCode::General,
                    "Could not separate the edits in the selected passage",
                );
            }
            Err(CorrectionError::Unsupported) => {
                self.set_teach("unsupported", "unsupported_too_many_edits");
                return err_response(
                    "LEARN_UNSUPPORTED",
                    ExitCode::General,
                    "Use Dictionary for this correction",
                );
            }
        };
        if now().saturating_duration_since(candidate.created_at) >= Duration::from_secs(60) {
            self.learning_candidate = None;
            self.learning_expired = true;
            self.set_teach("expired", "expired");
            return err_response("LEARN_EXPIRED", ExitCode::General, "Correction expired");
        }
        if now() >= deadline {
            self.set_teach("unavailable", "context_deadline");
            return err_response(
                "LEARN_UNAVAILABLE",
                ExitCode::General,
                "Teach handling timed out",
            );
        }
        if let Err(error) = self.store.teach_phrases(
            &pairs,
            Instant::now() + deadline.saturating_duration_since(now()),
        ) {
            if matches!(error, crate::store::StoreError::InvalidInput) {
                self.set_teach("unsupported", "unsupported_too_many_edits");
                return err_response(
                    "LEARN_UNSUPPORTED",
                    ExitCode::General,
                    "Use Dictionary for this correction",
                );
            }
            self.set_teach("storage", "storage");
            return err_response(
                "LEARN_STORAGE",
                ExitCode::General,
                "Correction could not be saved",
            );
        }
        self.learning_candidate = None;
        self.teach_candidate_absent_reason = None;
        self.learned_revoked.set(self.policy.active_utterance_id());
        self.set_teach("saved", "saved");
        ok_data_response(
            self.policy.state(),
            None,
            (pairs.len() > 1).then(|| json!({"saved_count":pairs.len()})),
        )
    }

    pub fn clear_learning(&mut self) {
        self.learning_expired = false;
        self.learning_candidate = None;
    }

    pub fn expire_learning(&mut self, now: Instant) {
        if self
            .learning_candidate
            .as_ref()
            .is_some_and(|c| now.saturating_duration_since(c.created_at) >= Duration::from_secs(60))
        {
            self.clear_learning();
            self.learning_expired = true;
        }
    }

    pub fn tick_pending_restore(&mut self, now: Instant) -> Result<bool, DeliveryError> {
        self.expire_learning(now);
        let restored = self.pending_restore.poll_due(now, &mut self.clipboard)?;
        if !self.pending_restore.is_pending() {
            self.policy.set_pending_restore(false);
        }
        if self
            .command_copied_at
            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(4_000))
        {
            self.command_copied_at = None;
            if self.policy.state() == State::CommandCopied {
                self.policy.acknowledge_command_copied_dismissed();
                self.emit_state_changed(None, None, None, None, false);
            }
        }
        Ok(restored)
    }

    pub fn on_session_update(&mut self, update: SessionUpdate) {
        let before = self.session.snapshot();
        let invalidates = matches!(
            &update,
            SessionUpdate::WindowFocusChanged(None)
                | SessionUpdate::SessionDisconnected
                | SessionUpdate::SessionReattached
        );
        let closes_target = matches!(&update, SessionUpdate::WindowClosed(id)
            if before.focused_window.as_ref().is_some_and(|w| w.id == *id));
        let was_connected = self.session.is_connected();
        self.session.apply_update(update);
        let snap = self.session.snapshot();
        let permitted = if self.learning_candidate.is_some() && before != snap {
            let config = self.config.to_policy_config();
            let mut strict_layers = config.clone();
            strict_layers.layer_ignore_namespaces.clear();
            let compiled = crate::policy::CompiledPolicyRules::compile(&config);
            let eligible = |snapshot: &crate::session::SessionSnapshot| {
                let Some(window) = snapshot.focused_window.as_ref() else {
                    return false;
                };
                let Some(app_id) = window.app_id.as_deref().filter(|s| !s.is_empty()) else {
                    return false;
                };
                let Ok(compiled) = &compiled else {
                    return false;
                };
                !crate::policy::has_ambiguous_layer_for_window(&strict_layers, snapshot)
                    && !crate::policy::is_sensitive_window(&config, compiled, window)
                    && !crate::policy::is_terminal_app(&config, app_id)
            };
            was_connected
                && eligible(&before)
                && eligible(&snap)
                && learning_transition(&before, &snap)
        } else {
            true
        };
        if invalidates || closes_target || !self.session.is_connected() || !permitted {
            self.clear_learning();
        } else if let (Some(candidate), Some(window)) =
            (&mut self.learning_candidate, &snap.focused_window)
        {
            candidate.window = window.clone();
        }
        self.policy.on_session_update(&snap);
    }

    /// Publish once per worker transition, independently of any recording.
    /// Intentionally unloaded models stay quiet until work is scheduled.
    pub fn update_worker_notice(&mut self) {
        use vold_contract::WORKER_NOTICE_ID;
        let (asr, cleanup, _) = self.worker_state;
        let next = match (asr, cleanup) {
            ("paused", _) => Some(NoticeCode::SpeechPaused),
            ("warming" | "retrying", _) | (_, "warming" | "retrying") => {
                Some(NoticeCode::ColdWarmup)
            }
            (_, "paused") => Some(NoticeCode::CleanupPaused),
            _ => None,
        };
        if self.worker_notice == next {
            return;
        }
        if let Some(code) = self.worker_notice.take() {
            let _ = self.events.publish(
                &Event::redacted(EventWire::TransientCleared {
                    code,
                    utterance_id: WORKER_NOTICE_ID,
                })
                .expect("valid worker notice clear"),
            );
        }
        if let Some(code) = next {
            let event = Event::redacted(EventWire::TransientNotice {
                code,
                utterance_id: Some(WORKER_NOTICE_ID),
                duration_ms: if code == NoticeCode::ColdWarmup {
                    None
                } else {
                    Some(5000)
                },
                output: self.session.active_output(),
            })
            .expect("valid worker notice");
            if self.events.publish(&event).is_ok() {
                self.worker_notice = next;
            }
        }
    }

    pub fn notify_cold_warmup(&mut self, utterance_id: u64) {
        self.cold_warmup_active = true;
        let _ = self.events.publish(
            &Event::redacted(EventWire::TransientNotice {
                code: NoticeCode::ColdWarmup,
                utterance_id: Some(utterance_id),
                duration_ms: None,
                output: self.session.active_output(),
            })
            .expect("valid cold_warmup notice"),
        );
    }

    pub fn clear_cold_warmup(&mut self, utterance_id: u64) {
        if self.cold_warmup_active {
            self.cold_warmup_active = false;
            let _ = self.events.publish(
                &Event::redacted(EventWire::TransientCleared {
                    code: NoticeCode::ColdWarmup,
                    utterance_id,
                })
                .expect("valid transient_cleared"),
            );
        }
    }

    fn emit_state_changed(
        &mut self,
        mode: Option<Mode>,
        uid: Option<u64>,
        profile: Option<Profile>,
        app_id: Option<String>,
        sensitive: bool,
    ) {
        let state = self.policy.state();
        let (mode, uid, profile, app_id) = if state == State::Idle {
            (None, None, None, None)
        } else {
            (
                mode,
                uid,
                profile.map(|p| profile_name(p).to_string()),
                app_id,
            )
        };
        let ev = Event::redacted(EventWire::StateChanged {
            state,
            mode,
            utterance_id: uid,
            profile,
            app_id,
            sensitive,
            output: self.session.active_output(),
        })
        .expect("valid state_changed event");
        let _ = self.events.publish(&ev);
    }

    fn emit_completed(
        &mut self,
        utterance_id: Option<u64>,
        outcome: Outcome,
        fallback_used: bool,
        fallback_reason: Option<FallbackReason>,
        fallback_chunks: u32,
        total_chunks: u32,
    ) {
        // §8: live partial text lifetime ends at any terminal outcome.
        self.clear_live_partials();
        if let Some(uid) = utterance_id {
            self.clear_cold_warmup(uid);
            if self.warned_uid == Some(uid) {
                self.warned_uid = None;
                if let Ok(e) = Event::redacted(EventWire::TransientCleared {
                    code: NoticeCode::MaxUtteranceWarning,
                    utterance_id: uid,
                }) {
                    let _ = self.events.publish(&e);
                }
            }
        }
        let (destination, duration_ms) = outcome.presentation();
        let (mode, latency_ms) = match (self.active_started_at, utterance_id) {
            (Some((sid, smode, started)), Some(uid)) if sid == uid => {
                self.active_started_at = None;
                (Some(smode), Some(started.elapsed().as_millis() as u64))
            }
            _ => (None, None),
        };
        if self.recent_outcomes.len() >= MAX_RECENT_OUTCOMES {
            self.recent_outcomes.pop_back();
        }
        if mode.is_some() {
            if matches!(
                outcome,
                Outcome::MicUnavailable | Outcome::DeviceDisconnected
            ) {
                self.capture_unavailable = true;
            } else if matches!(
                outcome,
                Outcome::PasteDispatched
                    | Outcome::TypedDirectly
                    | Outcome::CommandCopied
                    | Outcome::NoSpeech
            ) || self
                .attempt_timing
                .as_ref()
                .is_some_and(|m| m.post_vad_ms.is_some())
            {
                self.capture_unavailable = false;
            }
        }
        let reason = match outcome {
            Outcome::TranscriptionFailed
            | Outcome::CleanupFailed
            | Outcome::CaptureFailed
            | Outcome::AsrTimeout
            | Outcome::AsrCrash
            | Outcome::CudaUnavailable
            | Outcome::MicUnavailable => self.last_failure,
            Outcome::DeviceDisconnected => Some("capture"),
            _ => None,
        };
        self.recent_outcomes.push_front(RedactedOutcomeRecord {
            timing: if mode.is_some() {
                self.attempt_timing.take()
            } else {
                None
            },
            reason,
            utterance_id,
            mode,
            outcome,
            latency_ms,
            fallback_used,
        });
        let ev = Event::redacted(EventWire::UtteranceCompleted {
            utterance_id,
            outcome,
            destination,
            fallback_used,
            fallback_reason,
            fallback_chunks,
            total_chunks: total_chunks.max(1),
            output: self.session.active_output(),
            duration_ms,
        })
        .expect("valid utterance_completed event");
        let _ = self.events.publish(&ev);
    }

    fn emit_busy_notice(&mut self) {
        let ev = Event::redacted(EventWire::TransientNotice {
            code: NoticeCode::Busy,
            utterance_id: self.policy.active_utterance_id(),
            duration_ms: Some(1500),
            output: self.session.active_output(),
        })
        .expect("valid busy notice");
        let _ = self.events.publish(&ev);
    }

    fn trigger_mode(&mut self, mode: Mode) -> ControlResponse {
        if !self.clipboard_ready {
            self.emit_completed(None, Outcome::NoTargetWindow, false, None, 0, 1);
            return err_response(
                "NO_TARGET_WINDOW",
                ExitCode::General,
                "Desktop session reconnecting",
            );
        }
        if !matches!(self.policy.state(), State::Idle | State::CommandCopied) {
            self.emit_busy_notice();
            return err_response("BUSY", ExitCode::Busy, "utterance active");
        }
        self.clear_learning();
        let snapshot = self.session.snapshot();
        let effect = if mode == Mode::CommandClip {
            // SRS §4.1 / AT-26b: flush pending_restore synchronously before probing clipboard.
            let _ = self.pending_restore.flush_now(&mut self.clipboard);
            self.policy.set_pending_restore(false);
            let probe = self.probe_command_clipboard();
            self.policy
                .evaluate_trigger_for_command_clip(&snapshot, probe)
        } else {
            // Non-blocking cancel of pending_restore for PTT / toggle / command --draft.
            let _ = self.pending_restore.cancel_nonblocking();
            self.policy.evaluate_trigger(mode, &snapshot)
        };

        match effect {
            AuthorizedEffect::StartCapture {
                utterance_id,
                mode,
                profile,
                destination,
                sensitive,
            } => {
                self.partial_queue.begin_utterance(utterance_id);
                self.live_partial_text.clear();
                self.live_partial_utterance = None;
                self.live_partial_last_segment = None;
                self.active_started_at = Some((utterance_id, mode, Instant::now()));
                self.active_limit = self.config.general.max_utterance_sec;
                self.attempt_timing = None;
                let app_id = match destination {
                    TargetDestination::Window { app_id, .. } => Some(app_id),
                    _ => None,
                };
                self.emit_state_changed(
                    Some(mode),
                    Some(utterance_id),
                    Some(profile),
                    app_id,
                    sensitive,
                );
                ok_response(self.policy.state(), Some(utterance_id))
            }
            AuthorizedEffect::RejectTrigger { outcome, exit_code } => {
                if exit_code == ExitCode::Busy as u8 {
                    self.emit_busy_notice();
                    err_response("BUSY", ExitCode::Busy, "utterance active")
                } else {
                    let event_id = if outcome == Outcome::NoTargetWindow {
                        None
                    } else {
                        self.policy.active_utterance_id().or_else(|| {
                            self.rejected_seq = self.rejected_seq.saturating_add(1);
                            Some(self.rejected_seq)
                        })
                    };
                    self.emit_completed(event_id, outcome, false, None, 0, 1);
                    err_response(
                        outcome_code(outcome),
                        exit_from_u8(exit_code),
                        outcome_code(outcome),
                    )
                }
            }
            _ => err_response(
                "INTERNAL_ERROR",
                ExitCode::General,
                "unexpected trigger effect",
            ),
        }
    }

    fn probe_command_clipboard(&mut self) -> CommandClipboardProbe {
        let Ok(offer) = self.clipboard.inspect_offer() else {
            return CommandClipboardProbe::Empty;
        };
        if is_secret_offer(&offer, &self.config.privacy.secret_clipboard_mimes) {
            return CommandClipboardProbe::Sensitive;
        }
        if offer.mimes.is_empty() {
            return CommandClipboardProbe::Empty;
        }
        if !has_text_mime(&offer) {
            return CommandClipboardProbe::NonText;
        }
        let snapshot = match self.clipboard.snapshot_restorable(
            &self.config.injection.restorable_mimes,
            self.config.injection.max_clipboard_snapshot_bytes,
        ) {
            Ok(snap) => snap,
            Err(DeliveryError::OfferTooLarge) => return CommandClipboardProbe::TooLarge,
            Err(_) => return CommandClipboardProbe::Empty,
        };
        let Some(bytes) = extract_plain_text_bytes(&snapshot) else {
            return CommandClipboardProbe::NonText;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return CommandClipboardProbe::NonText;
        };
        if text.trim().is_empty() {
            return CommandClipboardProbe::Empty;
        }
        // Cold char cap per REQ-TOK-01 (4000 chars); exact token check happens post-ASR.
        if text.chars().count() > 4000 {
            return CommandClipboardProbe::TooLarge;
        }
        self.cmd_clip = Some(CommandClipSession {
            original_snapshot: snapshot,
            initial_text_bytes: bytes,
        });
        CommandClipboardProbe::Ready {
            text_tokens: 0,
            max_tokens: 400,
        }
    }

    pub fn trigger_ptt_press(&mut self) -> ControlResponse {
        self.trigger_mode(Mode::Ptt)
    }

    pub fn trigger_ptt_release(&mut self) -> Option<u64> {
        let uid = self.policy.handle_ptt_release()?;
        self.emit_state_changed(
            self.policy.active_mode(),
            Some(uid),
            self.policy.active_profile(),
            self.active_app_id(),
            self.policy.latches().is_some_and(|l| l.sensitive),
        );
        Some(uid)
    }

    fn active_app_id(&self) -> Option<String> {
        match self.policy.active_destination() {
            Some(TargetDestination::Window { app_id, .. }) => Some(app_id.clone()),
            _ => None,
        }
    }

    fn active_paste_target(&self) -> PasteTarget {
        match self.policy.active_destination() {
            Some(TargetDestination::Window {
                app_id,
                is_xwayland,
                ..
            }) => PasteTarget {
                app_id: if app_id.is_empty() {
                    None
                } else {
                    Some(app_id.clone())
                },
                is_xwayland: *is_xwayland,
            },
            _ => PasteTarget::default(),
        }
    }

    /// Run pre-staging and delivery (or stage for paste-settle window).
    /// Returns `true` if staged awaiting `finish_pre_paste`.
    pub fn stage_or_deliver(&mut self, result: ProcessedUtterance) -> bool {
        self.stage_or_deliver_with_pump(result, |_| {})
    }

    pub fn stage_or_deliver_with_pump(
        &mut self,
        mut result: ProcessedUtterance,
        mut pump: impl FnMut(&mut Self),
    ) -> bool {
        let Some(uid) = self.policy.active_utterance_id() else {
            return false;
        };
        if result.final_text.trim().is_empty() {
            self.last_failure = Some("empty_transcript");
            self.abort_from_pipeline(
                uid,
                if matches!(
                    self.policy.active_mode(),
                    Some(Mode::CommandDraft | Mode::CommandClip)
                ) {
                    Outcome::CommandInvalidOutput
                } else {
                    Outcome::NoSpeech
                },
            );
            return false;
        }
        if self.learned_delivery_revoked(uid) {
            if self
                .policy
                .latches()
                .is_some_and(|l| l.focus_invalidated && !l.sensitive)
            {
                let profile = self.policy.active_profile().unwrap_or(Profile::Default);
                let Some(recovery) = self.manual_recovery(&result.raw_asr, profile) else {
                    self.abort_from_pipeline(uid, Outcome::PrivacyBlocked);
                    return false;
                };
                result.final_text = recovery;
            } else {
                self.abort_from_pipeline(uid, Outcome::PrivacyBlocked);
                return false;
            }
        }
        let mode = self.policy.active_mode().unwrap_or(Mode::Ptt);
        let profile = self.policy.active_profile().unwrap_or(Profile::Default);
        let app_id = self.active_app_id();
        let initial_sensitive = self.policy.latches().is_some_and(|l| l.sensitive);

        let offer = self.clipboard.inspect_offer().ok();
        let (clipboard_class, snapshot) = match offer {
            Some(ref off) => {
                let class = classify_offer(
                    off,
                    &self.config.injection.restorable_mimes,
                    &self.config.injection.ignorable_mimes,
                );
                if class == ClipboardClass::Restorable {
                    match self.clipboard.snapshot_restorable(
                        &self.config.injection.restorable_mimes,
                        self.config.injection.max_clipboard_snapshot_bytes,
                    ) {
                        Ok(snap) => (ClipboardClass::Restorable, snap),
                        Err(DeliveryError::OfferTooLarge) => {
                            (ClipboardClass::Protected, ClipboardSnapshot::default())
                        }
                        Err(_) => (ClipboardClass::Protected, ClipboardSnapshot::default()),
                    }
                } else {
                    (ClipboardClass::Protected, ClipboardSnapshot::default())
                }
            }
            None => (ClipboardClass::Restorable, ClipboardSnapshot::default()),
        };

        let command_clipboard_changed = if mode == Mode::CommandClip {
            if let Some(ref clip_sess) = self.cmd_clip {
                let cur = self
                    .clipboard
                    .snapshot_restorable(
                        &self.config.injection.restorable_mimes,
                        self.config.injection.max_clipboard_snapshot_bytes,
                    )
                    .ok()
                    .and_then(|s| extract_plain_text_bytes(&s));
                cur.as_deref() != Some(clip_sess.initial_text_bytes.as_slice())
            } else {
                false
            }
        } else {
            false
        };

        let target = self.active_paste_target();
        let ctx = PreStagingContext {
            clipboard_class,
            direct_type_available: self.typer.supports_target(&target),
            text_has_newlines: result.final_text.contains('\n') || result.final_text.contains('\r'),
            live_snapshot: Some(self.session.snapshot()),
            command_clipboard_changed,
        };
        let effect = self.policy.evaluate_pre_staging_with_context(&ctx);
        let sensitive = initial_sensitive || self.policy.latches().is_some_and(|l| l.sensitive);

        if !matches!(effect, AuthorizedEffect::StageAndPaste { .. }) {
            self.learned_snapshot.set(None);
            self.learned_revoked.set(None);
        }
        match effect {
            AuthorizedEffect::StageAndPaste {
                utterance_id,
                shortcut,
            } => {
                if let Ok(source_id) = self.clipboard.stage_secret(&result.final_text) {
                    self.staged = Some(StagedDispatch {
                        utterance_id,
                        mode,
                        profile,
                        app_id,
                        is_xwayland: target.is_xwayland,
                        sensitive,
                        source_id,
                        snapshot,
                        text: result.final_text,
                        raw_asr: result.raw_asr,
                        shortcut,
                        fallback_used: result.fallback_used,
                        fallback_reason: result.fallback_reason,
                        fallback_chunks: result.fallback_chunks,
                        total_chunks: result.total_chunks,
                    });
                    self.emit_state_changed(
                        Some(mode),
                        Some(utterance_id),
                        Some(profile),
                        self.active_app_id(),
                        sensitive,
                    );
                    return true;
                }
                self.learned_snapshot.set(None);
                self.learned_revoked.set(None);
                self.policy.evaluate_pre_paste_live(true);
                self.emit_completed(
                    Some(utterance_id),
                    Outcome::DispatchAbortedClipboardChanged,
                    result.fallback_used,
                    result.fallback_reason,
                    result.fallback_chunks,
                    result.total_chunks,
                );
                false
            }
            AuthorizedEffect::DirectType {
                utterance_id,
                flatten_newlines,
            } => {
                self.emit_state_changed(
                    Some(mode),
                    Some(utterance_id),
                    Some(profile),
                    app_id.clone(),
                    sensitive,
                );
                let chunks = chunk_text(
                    &result.final_text,
                    MAX_DIRECT_TYPE_CHUNK_CHARS,
                    flatten_newlines,
                );
                let delay = Duration::from_millis(self.config.injection.type_chunk_delay_ms);
                let mut failure = None;
                for (typed, chunk) in chunks.iter().enumerate() {
                    if typed != 0 {
                        std::thread::sleep(delay);
                    }
                    pump(self);
                    if let crate::policy::ChunkGateDecision::Abort { outcome, .. } =
                        self.policy.evaluate_next_chunk(typed)
                    {
                        failure = Some(outcome);
                        break;
                    }
                    if let Err(err) = self.typer.type_chunk_for_target(chunk, &target) {
                        self.last_failure = Some("typing");
                        self.policy.abort_active(utterance_id);
                        failure = Some(if typed > 0 {
                            Outcome::PartialTypingAborted
                        } else if err == DeliveryError::BackendUnavailable {
                            Outcome::PrivacyNoDirectBackend
                        } else {
                            Outcome::TargetLostDiscarded
                        });
                        break;
                    }
                }
                let outcome = failure.unwrap_or_else(|| self.policy.complete_direct_typing());
                self.record_history_if_allowed(
                    utterance_id,
                    mode,
                    app_id,
                    profile,
                    sensitive,
                    &result,
                    outcome,
                );
                self.emit_completed(
                    Some(utterance_id),
                    outcome,
                    result.fallback_used,
                    result.fallback_reason,
                    result.fallback_chunks,
                    result.total_chunks,
                );
                self.emit_state_changed(None, None, None, None, false);
                false
            }
            AuthorizedEffect::CopyRecovery { utterance_id } => {
                let outcome = if self.clipboard.publish_recovery(&result.final_text).is_ok() {
                    Outcome::FocusChangedCopied
                } else {
                    self.last_failure = Some("clipboard");
                    Outcome::TargetLostDiscarded
                };
                self.record_history_if_allowed(
                    utterance_id,
                    mode,
                    app_id,
                    profile,
                    sensitive,
                    &result,
                    outcome,
                );
                self.emit_completed(
                    Some(utterance_id),
                    outcome,
                    result.fallback_used,
                    result.fallback_reason,
                    result.fallback_chunks,
                    result.total_chunks,
                );
                self.emit_state_changed(None, None, None, None, false);
                false
            }
            AuthorizedEffect::CommandCopy { utterance_id } => {
                let _ = self.cmd_clip.take();
                if self.clipboard.publish_recovery(&result.final_text).is_err() {
                    self.last_failure = Some("clipboard");
                    self.abort_from_pipeline(utterance_id, Outcome::CommandInvalidOutput);
                    return false;
                }
                self.emit_completed(
                    Some(utterance_id),
                    Outcome::CommandCopied,
                    false,
                    None,
                    0,
                    1,
                );
                self.command_copied_at = Some(Instant::now());
                self.emit_state_changed(Some(mode), Some(utterance_id), Some(profile), None, false);
                false
            }
            AuthorizedEffect::AbortNoSideEffects {
                utterance_id,
                outcome,
            } => {
                let _ = self.cmd_clip.take();
                self.emit_completed(
                    Some(utterance_id),
                    outcome,
                    result.fallback_used,
                    result.fallback_reason,
                    result.fallback_chunks,
                    result.total_chunks,
                );
                self.emit_state_changed(None, None, None, None, false);
                false
            }
            _ => {
                let _ = uid;
                false
            }
        }
    }

    /// Execute the Pre-Paste Gate (`REQ-INJ-05`) for a staged utterance after `paste_settle_ms`.
    pub fn finish_pre_paste(&mut self, now: Instant) -> Option<Outcome> {
        let mut staged = self.staged.take()?;
        let recovery = self
            .policy
            .latches()
            .is_some_and(|l| l.focus_invalidated && !l.sensitive);
        let cancelled = self.policy.latches().is_some_and(|l| l.cancel_requested);
        if self.learned_delivery_revoked(staged.utterance_id) && recovery {
            if let Some(text) = self.manual_recovery(&staged.raw_asr, staged.profile) {
                staged.text = text;
            } else {
                let _ = self.clipboard.sync();
                if self.clipboard.ownership(staged.source_id) == SourceOwnership::Owned {
                    if staged.snapshot.payloads.is_empty() {
                        let _ = self.clipboard.clear_if_owned(staged.source_id);
                    } else if self
                        .clipboard
                        .restore(staged.source_id, &staged.snapshot)
                        .is_err()
                    {
                        let _ = self.clipboard.clear_if_owned(staged.source_id);
                    }
                }
                self.abort_from_pipeline(staged.utterance_id, Outcome::PrivacyBlocked);
                return Some(Outcome::PrivacyBlocked);
            }
        } else if self.learned_delivery_revoked(staged.utterance_id) && !cancelled {
            let _ = self.clipboard.sync();
            if self.clipboard.ownership(staged.source_id) == SourceOwnership::Owned {
                if staged.snapshot.payloads.is_empty() {
                    let _ = self.clipboard.clear_if_owned(staged.source_id);
                } else if self
                    .clipboard
                    .restore(staged.source_id, &staged.snapshot)
                    .is_err()
                {
                    let _ = self.clipboard.clear_if_owned(staged.source_id);
                }
            }
            self.abort_from_pipeline(staged.utterance_id, Outcome::PrivacyBlocked);
            return Some(Outcome::PrivacyBlocked);
        }
        self.learned_snapshot.set(None);
        self.learned_revoked.set(None);
        let _ = self.clipboard.sync();
        let ownership_lost = self.clipboard.ownership(staged.source_id) != SourceOwnership::Owned;
        let decision = self.policy.evaluate_pre_paste_live(ownership_lost);
        let delay = Duration::from_millis(self.config.injection.restore_delay_ms);
        let target = PasteTarget {
            app_id: staged.app_id.clone(),
            is_xwayland: staged.is_xwayland,
        };
        let action_res = execute_pre_paste_action_for_target(
            &mut self.clipboard,
            decision,
            staged.source_id,
            &staged.snapshot,
            &staged.text,
            staged.shortcut,
            &target,
            &mut self.pending_restore,
            now,
            delay,
        );
        let outcome = if action_res.is_err() && decision.emit_paste_keystroke {
            Outcome::TargetLostDiscarded
        } else {
            decision.outcome
        };
        self.clear_learning();
        // T1/T2: record why no candidate can exist, and create an
        // offer-less candidate when every other gate passes but no primary
        // offer existed at paste time.
        let absent_reason: Option<&'static str> =
            if outcome != Outcome::PasteDispatched || action_res.is_err() {
                Some("not_paste_dispatched")
            } else if !self.config.learning.enabled {
                Some("learning_disabled")
            } else if staged.sensitive {
                Some("sensitive")
            } else if !matches!(staged.mode, Mode::Ptt | Mode::Toggle) {
                Some("mode")
            } else if !self.session.is_connected() {
                Some("window_ineligible")
            } else {
                None
            };
        self.teach_candidate_absent_reason = absent_reason;
        if absent_reason.is_none() {
            let snap = self.session.snapshot();
            match snap.focused_window {
                Some(window) if self.learning_window_eligible(&window) => {
                    let offer = self.clipboard.primary_offer().ok();
                    if offer.is_none() {
                        self.teach_candidate_absent_reason = Some("no_primary_offer");
                    }
                    self.learning_candidate = Some(LearningCandidate {
                        text: staged.text.clone(),
                        window,
                        offer,
                        created_at: Instant::now(),
                    });
                }
                _ => {
                    self.teach_candidate_absent_reason = Some("window_ineligible");
                }
            }
        }
        self.policy
            .set_pending_restore(self.pending_restore.is_pending());
        self.record_history_if_allowed(
            staged.utterance_id,
            staged.mode,
            staged.app_id,
            staged.profile,
            staged.sensitive,
            &ProcessedUtterance {
                raw_asr: staged.raw_asr,
                final_text: staged.text,
                fallback_used: staged.fallback_used,
                fallback_reason: staged.fallback_reason,
                fallback_chunks: staged.fallback_chunks,
                total_chunks: staged.total_chunks,
            },
            outcome,
        );
        self.emit_completed(
            Some(staged.utterance_id),
            outcome,
            staged.fallback_used,
            staged.fallback_reason,
            staged.fallback_chunks,
            staged.total_chunks,
        );
        self.emit_state_changed(None, None, None, None, false);
        Some(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_history_if_allowed(
        &mut self,
        utterance_id: u64,
        mode: Mode,
        app_id: Option<String>,
        profile: Profile,
        sensitive: bool,
        result: &ProcessedUtterance,
        outcome: Outcome,
    ) {
        let mode_str = match mode {
            Mode::Ptt => "ptt",
            Mode::Toggle => "toggle",
            Mode::CommandDraft => "command_draft",
            Mode::CommandClip => "command_clip",
        };
        let entry = HistoryRecord {
            id: 0,
            utterance_id,
            mode: mode_str.into(),
            app_id,
            profile: profile_name(profile).into(),
            raw_asr: result.raw_asr.clone(),
            final_text: result.final_text.clone(),
            outcome: outcome_code(outcome).into(),
            fallback_used: result.fallback_used,
            created_at: 0,
        };
        let _ = self.store.history_record_guarded(
            self.config.general.history_enabled,
            sensitive,
            &entry,
        );
    }

    pub fn cancel_active_direct_type(&mut self) -> (Outcome, u8) {
        self.learned_snapshot.set(None);
        self.learned_revoked.set(None);
        let (_, _, exit) = self.policy.handle_cancel();
        let outcome = if exit == ExitCode::PartialTypingCancelled as u8 {
            Outcome::PartialTypingCancelled
        } else {
            Outcome::Cancelled
        };
        (outcome, exit)
    }

    pub fn restore_command_clip_if_needed(&self) -> Option<&ClipboardSnapshot> {
        self.cmd_clip.as_ref().map(|c| &c.original_snapshot)
    }
}

impl<C, T, E> ControlHandler for DesktopDaemon<C, T, E>
where
    C: ClipboardAdapter,
    T: DirectTyper,
    E: EventSink,
{
    fn handle_request(&mut self, request: ControlRequest) -> ControlResponse {
        match request.as_wire() {
            ControlRequestWire::Learn {} => self.learn_with_focus(|_, _| false),
            ControlRequestWire::LearnUndo {} => {
                self.learned_revoked.set(self.policy.active_utterance_id());
                self.clear_learning();
                match self.store.undo_learned_phrase() {
                    Ok(true) => {
                        self.set_teach("undone", "undone");
                        ok_data_response(
                            self.policy.state(),
                            None,
                            Some(serde_json::json!({"undone": true})),
                        )
                    }
                    Ok(false) => {
                        self.set_teach("unavailable", "unavailable_no_candidate");
                        ok_data_response(
                            self.policy.state(),
                            None,
                            Some(serde_json::json!({"undone": false})),
                        )
                    }
                    Err(_) => {
                        self.set_teach("storage", "storage");
                        err_response(
                            "LEARNING_UNDO_FAILED",
                            ExitCode::General,
                            "Unable to undo learning",
                        )
                    }
                }
            }
            ControlRequestWire::Toggle {} if self.state() == State::ListeningToggle => {
                self.stop_recording()
            }
            ControlRequestWire::Toggle {} => self.trigger_mode(Mode::Toggle),
            ControlRequestWire::Stop {} => self.stop_recording(),
            ControlRequestWire::Command {
                mode: CommandMode::Draft,
            } if self.state() == State::ListeningCmdDraft => self.stop_recording(),
            ControlRequestWire::Command {
                mode: CommandMode::FromClipboard,
            } if self.state() == State::ListeningCmdClip => self.stop_recording(),
            ControlRequestWire::Cancel {} => {
                let was_staging = self.policy.state() == State::StagingDispatch;
                let (state, eff, exit) = self.policy.handle_cancel();
                if exit == ExitCode::AlreadyCommitted as u8 {
                    return err_response(
                        "ALREADY_COMMITTED",
                        ExitCode::AlreadyCommitted,
                        "command already committed",
                    );
                }
                if was_staging {
                    self.finish_pre_paste(Instant::now());
                    return ok_response(self.policy.state(), self.policy.active_utterance_id());
                }
                self.learned_snapshot.set(None);
                self.learned_revoked.set(None);
                if let Some(AuthorizedEffect::AbortNoSideEffects {
                    utterance_id,
                    outcome,
                }) = eff
                {
                    let _ = self.cmd_clip.take();
                    self.command_copied_at = None;
                    self.emit_completed(Some(utterance_id), outcome, false, None, 0, 1);
                    self.emit_state_changed(None, None, None, None, false);
                }
                if exit == ExitCode::PartialTypingCancelled as u8 {
                    return err_response(
                        "PARTIAL_TYPING_CANCELLED",
                        ExitCode::PartialTypingCancelled,
                        "partial typing cancelled",
                    );
                }
                ok_response(state, self.policy.active_utterance_id())
            }
            ControlRequestWire::Command { mode } => match mode {
                CommandMode::Draft => self.trigger_mode(Mode::CommandDraft),
                CommandMode::FromClipboard => self.trigger_mode(Mode::CommandClip),
            },
            ControlRequestWire::Status {} => ok_data_response(
                self.policy.state(),
                self.policy.active_utterance_id(),
                Some(json!({"health":self.passive_health()})),
            ),
            ControlRequestWire::AttachSession {
                wayland_display,
                niri_socket,
                display,
            } => {
                self.clear_learning();
                self.attached_session = Some((
                    wayland_display.clone(),
                    niri_socket.clone(),
                    display.clone(),
                ));
                self.attach_dirty = true;
                ok_response(self.policy.state(), self.policy.active_utterance_id())
            }
            ControlRequestWire::Doctor {} => {
                self.breaker_resets = self.breaker_resets.saturating_add(1);
                self.breaker_reset_dirty = true;
                ok_response(self.policy.state(), self.policy.active_utterance_id())
            }
            ControlRequestWire::Models { .. } => {
                ok_response(self.policy.state(), self.policy.active_utterance_id())
            }
            ControlRequestWire::Dict {
                action,
                spoken,
                canonical,
                case_insensitive,
            } => match action {
                DictAction::Add => match (spoken.as_deref(), canonical.as_deref()) {
                    (Some(s), Some(c)) => {
                        match self
                            .store
                            .dict_add_with_case(s, c, case_insensitive.unwrap_or(true))
                        {
                            Ok(rec) => ok_data_response(
                                self.policy.state(),
                                self.policy.active_utterance_id(),
                                Some(json!({
                                    "entry": {
                                        "id": rec.id,
                                        "spoken_norm": rec.spoken_norm,
                                        "canonical": rec.canonical,
                                        "case_insensitive": rec.case_insensitive,
                                        "created_at": rec.created_at,
                                    }
                                })),
                            ),
                            Err(_) => err_response(
                                "STORE_ERROR",
                                ExitCode::General,
                                "dictionary operation failed",
                            ),
                        }
                    }
                    _ => err_response("INVALID_ARGS", ExitCode::InvalidArgs, "missing args"),
                },
                DictAction::Remove => match spoken.as_deref() {
                    Some(s) => match self.store.dict_remove(s) {
                        Ok(removed) => ok_data_response(
                            self.policy.state(),
                            self.policy.active_utterance_id(),
                            Some(json!({ "removed": removed })),
                        ),
                        Err(_) => err_response(
                            "STORE_ERROR",
                            ExitCode::General,
                            "dictionary operation failed",
                        ),
                    },
                    None => err_response("INVALID_ARGS", ExitCode::InvalidArgs, "missing spoken"),
                },
                DictAction::List => match self.store.dict_list() {
                    Ok(list) => {
                        let entries: Vec<serde_json::Value> = list
                            .into_iter()
                            .map(|r| {
                                json!({
                                    "id": r.id,
                                    "spoken_norm": r.spoken_norm,
                                    "canonical": r.canonical,
                                    "case_insensitive": r.case_insensitive,
                                    "created_at": r.created_at,
                                })
                            })
                            .collect();
                        ok_data_response(
                            self.policy.state(),
                            self.policy.active_utterance_id(),
                            Some(json!({ "entries": entries })),
                        )
                    }
                    Err(_) => err_response(
                        "STORE_ERROR",
                        ExitCode::General,
                        "dictionary operation failed",
                    ),
                },
            },
            ControlRequestWire::Snippet {
                action,
                trigger,
                body,
            } => match action {
                SnippetAction::Add => match (trigger.as_deref(), body.as_deref()) {
                    (Some(t), Some(b)) => match self.store.snippet_add(t, b) {
                        Ok(r) => ok_data_response(
                            self.policy.state(),
                            self.policy.active_utterance_id(),
                            Some(json!({
                                "entry": {
                                    "id": r.id,
                                    "trigger_norm": r.trigger_norm,
                                    "body": r.body,
                                    "enabled": r.enabled,
                                    "created_at": r.created_at,
                                }
                            })),
                        ),
                        Err(_) => err_response(
                            "STORE_ERROR",
                            ExitCode::General,
                            "snippet operation failed",
                        ),
                    },
                    _ => err_response("INVALID_ARGS", ExitCode::InvalidArgs, "missing args"),
                },
                SnippetAction::Remove => match trigger.as_deref() {
                    Some(t) => match self.store.snippet_remove(t) {
                        Ok(removed) => ok_data_response(
                            self.policy.state(),
                            self.policy.active_utterance_id(),
                            Some(json!({ "removed": removed })),
                        ),
                        Err(_) => err_response(
                            "STORE_ERROR",
                            ExitCode::General,
                            "snippet operation failed",
                        ),
                    },
                    None => err_response("INVALID_ARGS", ExitCode::InvalidArgs, "missing trigger"),
                },
                SnippetAction::Enable => match trigger.as_deref() {
                    Some(t) => match self.store.snippet_set_enabled(t, true) {
                        Ok(updated) => ok_data_response(
                            self.policy.state(),
                            self.policy.active_utterance_id(),
                            Some(json!({ "updated": updated })),
                        ),
                        Err(_) => err_response(
                            "STORE_ERROR",
                            ExitCode::General,
                            "snippet operation failed",
                        ),
                    },
                    None => err_response("INVALID_ARGS", ExitCode::InvalidArgs, "missing trigger"),
                },
                SnippetAction::Disable => match trigger.as_deref() {
                    Some(t) => match self.store.snippet_set_enabled(t, false) {
                        Ok(updated) => ok_data_response(
                            self.policy.state(),
                            self.policy.active_utterance_id(),
                            Some(json!({ "updated": updated })),
                        ),
                        Err(_) => err_response(
                            "STORE_ERROR",
                            ExitCode::General,
                            "snippet operation failed",
                        ),
                    },
                    None => err_response("INVALID_ARGS", ExitCode::InvalidArgs, "missing trigger"),
                },
                SnippetAction::List => match self.store.snippet_list() {
                    Ok(list) => {
                        let entries: Vec<serde_json::Value> = list
                            .into_iter()
                            .map(|r| {
                                json!({
                                    "id": r.id,
                                    "trigger_norm": r.trigger_norm,
                                    "body": r.body,
                                    "enabled": r.enabled,
                                    "created_at": r.created_at,
                                })
                            })
                            .collect();
                        ok_data_response(
                            self.policy.state(),
                            self.policy.active_utterance_id(),
                            Some(json!({ "entries": entries })),
                        )
                    }
                    Err(_) => {
                        err_response("STORE_ERROR", ExitCode::General, "snippet operation failed")
                    }
                },
            },
            ControlRequestWire::History { action, limit } => {
                let res = match action {
                    HistoryAction::List => self.store.history_list(limit.unwrap_or(20)).map(|_| ()),
                    HistoryAction::Purge => self.store.history_purge().map(|_| ()),
                };
                match res {
                    Ok(()) => ok_response(self.policy.state(), self.policy.active_utterance_id()),
                    Err(_) => {
                        err_response("STORE_ERROR", ExitCode::General, "history operation failed")
                    }
                }
            }
            ControlRequestWire::ConfigGet {} => {
                let cfg_json =
                    serde_json::to_value(&self.config).unwrap_or(serde_json::Value::Null);
                let path = self
                    .config_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned());
                ok_data_response(
                    self.policy.state(),
                    self.policy.active_utterance_id(),
                    Some(
                        json!({ "config": cfg_json, "path": path, "legacy_max_utterance_sec":self.legacy_limit }),
                    ),
                )
            }
            ControlRequestWire::ConfigSet { config } => {
                let parsed: VoldConfig = match serde_json::from_value(config.clone()) {
                    Ok(c) => c,
                    Err(e) => {
                        return err_response(
                            "INVALID_CONFIG",
                            ExitCode::InvalidArgs,
                            &format!("invalid config payload: {e}"),
                        )
                    }
                };
                if let Err(msg) = parsed.validate() {
                    return err_response("INVALID_CONFIG", ExitCode::InvalidArgs, &msg);
                }
                let Some(path) = self.config_path.clone() else {
                    return err_response(
                        "CONFIG_PATH_UNSET",
                        ExitCode::General,
                        "daemon has no config path configured",
                    );
                };
                if let Err(msg) = parsed.save_atomic(&path) {
                    return err_response("CONFIG_SAVE_FAILED", ExitCode::General, &msg);
                }
                self.learned_revoked.set(self.policy.active_utterance_id());
                self.clear_learning();
                self.config = parsed;
                self.legacy_limit = None;
                ok_data_response(
                    self.policy.state(),
                    self.policy.active_utterance_id(),
                    Some(json!({ "saved": true, "restart_recommended": true })),
                )
            }
            ControlRequestWire::OutcomesList { limit } => {
                let cap = limit.unwrap_or(MAX_RECENT_OUTCOMES as u32) as usize;
                let entries: Vec<&RedactedOutcomeRecord> = self
                    .recent_outcomes
                    .iter()
                    .take(cap.min(MAX_RECENT_OUTCOMES))
                    .collect();
                ok_data_response(
                    self.policy.state(),
                    self.policy.active_utterance_id(),
                    Some(json!({ "entries": entries })),
                )
            }
            ControlRequestWire::Telemetry {} => {
                let dict_count = self.store.dict_list().map(|l| l.len()).unwrap_or(0);
                let snippet_count = self.store.snippet_list().map(|l| l.len()).unwrap_or(0);
                let allow_dms_launcher = self
                    .config
                    .privacy
                    .layer_allow_namespaces
                    .iter()
                    .any(|ns| ns == "dms:launcher" || ns == "dms:spotlight");
                let gpu = self.gpu_cache.get();
                let snap = self.session.snapshot();
                let pcfg = self.policy.config();
                let target = if let Some(layer) =
                    crate::policy::resolve_allowlisted_popup(pcfg, &snap)
                {
                    json!({
                        "ready": true,
                        "kind": "popup",
                        "app_id": layer.namespace,
                        "paste_shortcut": "direct_type",
                        "is_terminal": false,
                    })
                } else if let Some(win) = snap.focused_window.as_ref() {
                    if !crate::policy::has_ambiguous_layer_for_window(pcfg, &snap) {
                        let is_terminal = win
                            .app_id
                            .as_deref()
                            .is_some_and(|id| crate::policy::is_terminal_app(pcfg, id));
                        json!({
                            "ready": true,
                            "kind": "window",
                            "app_id": win.app_id,
                            "paste_shortcut": if is_terminal { "ctrl+shift+v" } else { "ctrl+v" },
                            "is_terminal": is_terminal,
                        })
                    } else {
                        json!({
                            "ready": false,
                            "kind": "none",
                            "app_id": null,
                            "paste_shortcut": null,
                            "is_terminal": false,
                        })
                    }
                } else {
                    json!({
                        "ready": false,
                        "kind": "none",
                        "app_id": null,
                        "paste_shortcut": null,
                        "is_terminal": false,
                    })
                };
                ok_data_response(
                    self.policy.state(),
                    self.policy.active_utterance_id(),
                    Some(json!({
                        "state": self.policy.state(),
                        "health": self.passive_health(),
                        "model_profile": self.model_profile,
                        "dict_count": dict_count,
                        "snippet_count": snippet_count,
                        "ptt_key": self.config.general.ptt_key,
                        "ptt_device_match": self.config.general.ptt_device_match,
                        "allow_dms_launcher": allow_dms_launcher,
                        "gpu": gpu,
                        "target": target,
                    })),
                )
            }
        }
    }
}

#[cfg(test)]
mod correction_phrase_tests {
    use super::{correction_phrases, CorrectionError};

    #[test]
    fn mixed_case_and_word_edits_preserve_both_corrections() {
        assert_eq!(
            correction_phrases(
                "Use linux and open the cash directory.",
                "Use Linux and open the cache directory."
            ),
            Ok(vec![
                ("linux".into(), "Linux".into()),
                ("cash".into(), "cache".into())
            ])
        );
        assert_eq!(
            correction_phrases(
                "start blue berry near pine tree and end",
                "start blueberry near green pinecone and end"
            ),
            Ok(vec![
                ("blue berry".into(), "blueberry".into()),
                ("pine tree".into(), "green pinecone".into())
            ])
        );
        let a = "first a then b then c then d then e then f then g then h last";
        let b = "first aa then bb then cc then dd then ee then ff then gg then hh last";
        assert_eq!(correction_phrases(a, b).unwrap().len(), 8);
        assert!(correction_phrases(&format!("{a} i stop"), &format!("{b} ii stop")).is_err());
    }

    #[test]
    fn extracts_only_bounded_unambiguous_substitutions() {
        assert_eq!(
            correction_phrases("a cafe\u{301}, pie", "a Cafe\u{301}, pie"),
            Ok(vec![("cafe\u{301}".into(), "Cafe\u{301}".into())])
        );
        assert_eq!(
            correction_phrases("a blue berry, pie", "a BlueBerry, pie"),
            Ok(vec![("blue berry".into(), "BlueBerry".into())])
        );
        assert_eq!(
            correction_phrases("a blue berry pie", "a blueberry pie"),
            Ok(vec![("blue berry".into(), "blueberry".into())])
        );
        // Two independently aligned occurrences teach the same rule once.
        assert_eq!(
            correction_phrases("a x q x z", "a y q y z"),
            Ok(vec![("x".into(), "y".into())])
        );
        for (a, b) in [
            ("a x q x z", "a y q p z"),
            ("a x y z", "a y x z"),
            ("a x x z", "a x z"),
            ("blue berry pie", "blueberry pie"),
            ("a blue berry", "a blueberry"),
            ("a blue berry pie", "a blue berry pie"),
            ("a x a y z", "a q a r z"),
            ("a x a z", "a y a z"),
        ] {
            assert_eq!(
                correction_phrases(a, b),
                Err(CorrectionError::Ambiguous),
                "{a:?} -> {b:?}"
            );
        }
        assert_eq!(
            correction_phrases("left color word right", "left ! right"),
            Err(CorrectionError::Unsupported)
        );
        assert_eq!(
            correction_phrases(&format!("a {} z", "x".repeat(129)), "a y z"),
            Err(CorrectionError::Unsupported)
        );
        assert_eq!(
            correction_phrases("a one two three four five six seven eight nine z", "a y z"),
            Err(CorrectionError::Unsupported)
        );
    }
}

#[cfg(test)]
mod learning_integration_tests {
    use super::*;
    use crate::delivery::{ClipboardOffer, DirectTypeBackend, MockClipboardAdapter, PrimaryOffer};
    use crate::ipc::IpcError;
    use crate::session::{SessionSnapshot, WindowInfo};
    use vold_contract::{ControlResponseWire, DataControlProtocol};

    struct Clip {
        inner: MockClipboardAdapter,
        offer: PrimaryOffer,
        selection: Vec<u8>,
        read_failure: bool,
        offer_failure: bool,
        ignore_max: bool,
        delay_read: bool,
        change_during_read: bool,
        regular_reads: usize,
        pastes: usize,
    }
    impl ClipboardAdapter for Clip {
        fn primary_offer(&mut self) -> Result<PrimaryOffer, DeliveryError> {
            if self.offer_failure {
                return Err(DeliveryError::ProtocolUnavailable);
            }
            Ok(self.offer.clone())
        }
        fn read_primary(
            &mut self,
            id: u64,
            generation: u64,
            max: usize,
            _: Duration,
        ) -> Result<Vec<u8>, DeliveryError> {
            if self.delay_read {
                std::thread::sleep(Duration::from_millis(160));
            }
            if self.change_during_read {
                self.offer.generation += 1;
            }
            if self.read_failure
                || id != self.offer.connection_id
                || generation != self.offer.generation
                || (!self.ignore_max && self.selection.len() > max)
            {
                return Err(DeliveryError::OwnershipLost);
            }
            Ok(self.selection.clone())
        }
        fn protocol(&self) -> DataControlProtocol {
            self.inner.protocol()
        }
        fn inspect_offer(&mut self) -> Result<ClipboardOffer, DeliveryError> {
            self.regular_reads += 1;
            self.inner.inspect_offer()
        }
        fn snapshot_restorable(
            &mut self,
            m: &[String],
            n: usize,
        ) -> Result<ClipboardSnapshot, DeliveryError> {
            self.regular_reads += 1;
            self.inner.snapshot_restorable(m, n)
        }
        fn stage_secret(&mut self, text: &str) -> Result<u64, DeliveryError> {
            self.inner.stage_secret(text)
        }
        fn publish_recovery(&mut self, text: &str) -> Result<(), DeliveryError> {
            self.inner.publish_recovery(text)
        }
        fn ownership(&self, id: u64) -> SourceOwnership {
            self.inner.ownership(id)
        }
        fn restore(&mut self, id: u64, snapshot: &ClipboardSnapshot) -> Result<(), DeliveryError> {
            self.inner.restore(id, snapshot)
        }
        fn clear_if_owned(&mut self, id: u64) -> Result<(), DeliveryError> {
            self.inner.clear_if_owned(id)
        }
        fn emit_paste(&mut self, shortcut: PasteShortcut) -> Result<(), DeliveryError> {
            self.pastes += 1;
            self.inner.emit_paste(shortcut)
        }
    }
    struct Typer;
    impl DirectTyper for Typer {
        fn backend(&self) -> Option<DirectTypeBackend> {
            None
        }
        fn type_chunk(&mut self, _: &str) -> Result<(), DeliveryError> {
            Err(DeliveryError::BackendUnavailable)
        }
    }
    #[derive(Default)]
    struct Events(Vec<Event>);
    impl EventSink for Events {
        fn publish(&mut self, e: &Event) -> Result<(), IpcError> {
            self.0.push(e.clone());
            Ok(())
        }
    }
    type Daemon = DesktopDaemon<Clip, Typer, Events>;
    fn make(store: SqliteStore) -> Daemon {
        let mut config = VoldConfig::default();
        config.learning.enabled = true;
        let window = WindowInfo {
            id: 1,
            app_id: Some("obsidian".into()),
            title: Some("Notes".into()),
            output: Some("test".into()),
            pid: None,
            is_xwayland: false,
        };
        let session = SessionCache::from_snapshot(SessionSnapshot {
            focused_window: Some(window),
            focused_output: "test".into(),
            mapped_layers: vec![],
            focused_layer: None,
            popup_focus_identifiable: false,
        });
        let clipboard = Clip {
            inner: MockClipboardAdapter::new(DataControlProtocol::ExtDataControlV1),
            offer: PrimaryOffer {
                connection_id: 1,
                generation: 1,
                mimes: vec!["text/plain".into()],
            },
            selection: b"a blueberry pie".to_vec(),
            read_failure: false,
            offer_failure: false,
            ignore_max: false,
            delay_read: false,
            change_during_read: false,
            regular_reads: 0,
            pastes: 0,
        };
        DesktopDaemon::new(config, session, clipboard, Typer, Events::default(), store).unwrap()
    }
    fn request(wire: ControlRequestWire) -> ControlRequest {
        ControlRequest::try_from(wire).unwrap()
    }
    #[test]
    fn long_dictation_limits() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        for n in [5, 15, 16, 119, 120, 121, 600] {
            d.config.general.max_utterance_sec = n;
            d.config.live_transcript.max_segment_sec = 15.min(n.max(1));
            assert_eq!(d.config.validate().is_ok(), n <= 120);
            assert_eq!(d.config.apply_legacy_limit(), (n > 120).then_some(n));
            assert_eq!(d.config.general.max_utterance_sec, n.min(120));
            assert_eq!(d.config.general.idle_unload_sec, 600);
            assert!(d.config.validate().is_ok());
        }
    }
    #[test]
    fn long_dictation_warning() {
        for n in [5u64, 15, 16, 119, 120] {
            let mut d = make(SqliteStore::open_in_memory().unwrap());
            d.config.general.max_utterance_sec = n;
            d.trigger_ptt_press();
            let (id, _, t) = d.active_started_at.unwrap();
            d.config.general.max_utterance_sec = 60;
            assert_eq!(d.recording_limit() as u64, n);
            let warning = t + Duration::from_secs(n.saturating_sub(15).max(1));
            d.tick_capture_limit(warning - Duration::from_millis(1));
            assert_eq!(d.warned_uid, None);
            d.tick_capture_limit(warning);
            assert_eq!(d.warned_uid, Some(id));
            d.tick_capture_limit(t + Duration::from_secs(n));
            assert_eq!(d.state(), State::Transcribing);
        }
    }
    #[test]
    fn long_dictation_diagnostics_follow_one_attempt() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.trigger_ptt_press();
        let (id, _, start) = d.active_started_at.unwrap();
        d.trigger_ptt_release();
        d.mark_capture_end(start + Duration::from_millis(29500));
        d.record_stage_timing(crate::pipeline::StageTiming {
            post_vad: Duration::from_millis(27996),
            asr: Duration::from_millis(149),
            ..Default::default()
        });
        d.last_failure = Some("invalid_graph_output");
        d.abort_from_pipeline(id, Outcome::TranscriptionFailed);
        let entry = &d.recent_outcomes[0];
        assert_eq!(entry.reason, Some("invalid_graph_output"));
        let timing = entry.timing.as_ref().unwrap();
        assert_eq!(timing.capture_ms, 29500);
        assert_eq!(timing.mel_frames, Some(2800));
        assert_eq!(timing.expected_encoder_frames, Some(350));
        assert_eq!(timing.asr_ms, Some(149));
        assert_eq!(timing.cleanup_ms, None);
        dispatched(&mut d);
        assert_eq!(d.recent_outcomes[0].reason, None);
        assert_eq!(d.recent_outcomes[0].timing, None);
    }
    #[test]
    fn long_dictation_health_after_recovery() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.worker_state = ("ready", "ready", 0);
        d.last_failure = Some("capture");
        d.capture_unavailable = true;
        assert_eq!(d.passive_health()["capture"], "unavailable");
        dispatched(&mut d);
        assert_eq!(d.passive_health()["capture"], "ready");
        assert_eq!(d.last_failure, Some("capture"));
    }
    fn dispatched(d: &mut Daemon) {
        dispatched_text(d, "a blue berry pie");
    }
    fn dispatched_text(d: &mut Daemon, text: &str) {
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        assert!(d.stage_or_deliver(ProcessedUtterance {
            raw_asr: text.into(),
            final_text: text.into(),
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1
        }));
        assert_eq!(
            d.finish_pre_paste(Instant::now()),
            Some(Outcome::PasteDispatched)
        );
        assert!(d.learning_candidate.is_some());
        d.clipboard.offer.generation += 1;
    }
    fn ok(r: ControlResponse) -> bool {
        matches!(r.as_wire(), ControlResponseWire::Success { .. })
    }
    fn output(d: &Daemon, input: &str) -> (String, String) {
        let p = crate::cleanup::PreparedText::new(
            input,
            crate::cleanup::Profile::Prompt,
            &d.load_rule_entries(),
        )
        .unwrap();
        (p.finish(p.input(), "stop").unwrap(), p.fallback().unwrap())
    }

    #[test]
    fn startup_notices_track_required_workers_and_stop_at_failure() {
        let dir = std::env::temp_dir().join(format!("vold-worker-notice-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut d = make(SqliteStore::open(&dir.join("store.sqlite")).unwrap());
        for health in [
            ("cold", "cold", 0),
            ("warming", "unknown", 0),
            ("retrying", "unknown", 50),
            ("ready", "warming", 0),
            ("ready", "ready", 0),
            ("cold", "cold", 0),
            ("warming", "disabled", 0),
            ("paused", "disabled", 0),
            ("paused", "disabled", 0),
            ("ready", "disabled", 0),
        ] {
            d.worker_state = health;
            d.update_worker_notice();
        }
        let transitions: Vec<_> = d
            .events
            .0
            .iter()
            .map(|e| match e.as_wire() {
                EventWire::TransientNotice {
                    code,
                    utterance_id: Some(0),
                    ..
                } => (*code, true),
                EventWire::TransientCleared {
                    code,
                    utterance_id: 0,
                } => (*code, false),
                _ => panic!("unexpected event"),
            })
            .collect();
        use NoticeCode::*;
        assert_eq!(
            transitions,
            [
                (ColdWarmup, true),
                (ColdWarmup, false),
                (ColdWarmup, true),
                (ColdWarmup, false),
                (SpeechPaused, true),
                (SpeechPaused, false)
            ]
        );
        drop(d);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn regression_manual_lookup_failure_suppresses_learning_and_preserves_readable_entries() {
        let dir = std::env::temp_dir().join(format!("vold-read-failure-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store.dict_add("green apple", "ManualApple").unwrap();
        store.snippet_add("red berry", "SnippetBerry").unwrap();
        store.learn_phrase("blue berry", "BlueBerry").unwrap();
        let mut d = make(store);
        assert!(ok(d.handle_request(request(ControlRequestWire::Toggle {}))));
        let db = rusqlite::Connection::open(&path).unwrap();
        for (table, input, expected) in [
            ("dictionary", "red berry", "SnippetBerry"),
            ("snippets", "green apple", "ManualApple"),
        ] {
            db.execute_batch(&format!("ALTER TABLE {table} RENAME TO unavailable"))
                .unwrap();
            assert_eq!(output(&d, input), (expected.into(), expected.into()));
            assert_eq!(
                output(&d, "blue berry"),
                ("blue berry".into(), "blue berry".into())
            );
            db.execute_batch(&format!("ALTER TABLE unavailable RENAME TO {table}"))
                .unwrap();
        }
        assert_eq!(
            output(&d, "blue berry"),
            ("BlueBerry".into(), "BlueBerry".into())
        );
        drop(db);
        drop(d);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn teach_restart_apply_undo_and_manual_independence() {
        let dir = std::env::temp_dir().join(format!("vold-journey-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        {
            let mut d = make(SqliteStore::open(&path).unwrap());
            d.store.dict_add("green apple", "ManualApple").unwrap();
            dispatched(&mut d);
            assert!(ok(d.learn_with_focus(|_, _| true)));
        }
        {
            let mut d = make(SqliteStore::open(&path).unwrap());
            assert_eq!(
                output(&d, "blue berry"),
                ("blue berry".into(), "blue berry".into())
            );
            assert!(ok(d.handle_request(request(ControlRequestWire::Toggle {}))));
            assert_eq!(
                output(&d, "(blue berry)!"),
                ("(blueberry)!".into(), "(blueberry)!".into())
            );
            assert_eq!(
                output(&d, "green apple"),
                ("ManualApple".into(), "ManualApple".into())
            );
            d.config.learning.enabled = false;
            assert_eq!(
                output(&d, "blue berry"),
                ("blue berry".into(), "blue berry".into())
            );
            d.config.learning.enabled = true;
            assert!(ok(
                d.handle_request(request(ControlRequestWire::LearnUndo {}))
            ));
            assert_eq!(
                output(&d, "blue berry"),
                ("blue berry".into(), "blue berry".into())
            );
            assert_eq!(
                output(&d, "green apple"),
                ("ManualApple".into(), "ManualApple".into())
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn teach_punctuation_survives_restart_and_both_cleanup_paths() {
        let dir =
            std::env::temp_dir().join(format!("vold-punctuation-journey-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        {
            let mut d = make(SqliteStore::open(&path).unwrap());
            d.clipboard.selection = b"please BlueBerry, now".to_vec();
            dispatched_text(&mut d, "please blue berry, now");
            assert!(ok(d.learn_with_focus(|_, _| true)));
        }
        {
            let mut d = make(SqliteStore::open(&path).unwrap());
            assert!(ok(d.handle_request(request(ControlRequestWire::Toggle {}))));
            assert_eq!(
                output(&d, "please blue berry, now"),
                (
                    "please BlueBerry, now".into(),
                    "please BlueBerry, now".into()
                )
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn learning_application_fails_closed_for_ineligible_states() {
        for case in 0..8 {
            let mut store = SqliteStore::open_in_memory().unwrap();
            store.learn_phrase("blue berry", "BlueBerry").unwrap();
            let mut d = make(store);
            match case {
                0 => d.config.learning.enabled = false,
                1 => {
                    d.handle_request(request(ControlRequestWire::Command {
                        mode: CommandMode::Draft,
                    }));
                }
                2 | 3 => {
                    let mut w = d.session.snapshot().focused_window.unwrap();
                    if case == 2 {
                        w.app_id = Some("foot".into());
                    } else {
                        w.app_id = Some("bitwarden".into());
                    }
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w));
                    d.handle_request(request(ControlRequestWire::Toggle {}));
                }
                5 => {
                    let original = d.session.snapshot().focused_window.unwrap();
                    d.handle_request(request(ControlRequestWire::Toggle {}));
                    let mut sensitive = original.clone();
                    sensitive.app_id = Some("bitwarden".into());
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(sensitive));
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(original));
                    assert!(d.policy.latches().is_some_and(|l| l.sensitive));
                }
                6 => {
                    d.handle_request(request(ControlRequestWire::Toggle {}));
                    d.config.privacy.blacklist_title_regex = vec!["[".into()];
                }
                7 => {
                    d.handle_request(request(ControlRequestWire::Toggle {}));
                    let mut w = d.session.snapshot().focused_window.unwrap();
                    w.app_id = None;
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w));
                }
                _ => { /* no active utterance */ }
            }
            if case == 0 {
                d.handle_request(request(ControlRequestWire::Toggle {}));
            }
            assert_eq!(
                output(&d, "blue berry"),
                ("blue berry".into(), "blue berry".into()),
                "case {case}"
            );
        }
    }

    #[test]
    fn sensitive_transition_after_loading_learned_rules_blocks_direct_delivery() {
        struct RecordingTyper(Vec<String>);
        impl DirectTyper for RecordingTyper {
            fn backend(&self) -> Option<DirectTypeBackend> {
                Some(DirectTypeBackend::Wtype)
            }
            fn type_chunk(&mut self, text: &str) -> Result<(), DeliveryError> {
                self.0.push(text.into());
                Ok(())
            }
        }
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.learn_phrase("blue berry", "Alpha").unwrap();
        let d = make(store);
        let mut d = DesktopDaemon::new(
            d.config,
            d.session,
            d.clipboard,
            RecordingTyper(vec![]),
            d.events,
            d.store,
        )
        .unwrap();
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        let p = crate::cleanup::PreparedText::new(
            "blue berry",
            crate::cleanup::Profile::Prompt,
            &d.load_rule_entries(),
        )
        .unwrap();
        let text = p.fallback().unwrap();
        assert_eq!(text, "Alpha");
        let mut window = d.session.snapshot().focused_window.unwrap();
        window.app_id = Some("bitwarden".into());
        d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window));
        assert!(d.policy.latches().is_some_and(|l| l.sensitive));
        d.stage_or_deliver(ProcessedUtterance {
            raw_asr: "blue berry".into(),
            final_text: text,
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1,
        });
        assert!(d.typer.0.is_empty());
    }

    #[test]
    fn staged_learned_text_is_not_pasted_after_sensitive_transition() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.learn_phrase("blue berry", "Alpha").unwrap();
        let mut d = make(store);
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        let p = crate::cleanup::PreparedText::new(
            "blue berry",
            crate::cleanup::Profile::Prompt,
            &d.load_rule_entries(),
        )
        .unwrap();
        let text = p.fallback().unwrap();
        assert_eq!(text, "Alpha");
        assert!(d.stage_or_deliver(ProcessedUtterance {
            raw_asr: "blue berry".into(),
            final_text: text,
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1
        }));
        let mut window = d.session.snapshot().focused_window.unwrap();
        window.app_id = Some("bitwarden".into());
        d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window));
        assert_eq!(
            d.finish_pre_paste(Instant::now()),
            Some(Outcome::PrivacyBlocked)
        );
        assert_eq!(d.clipboard.pastes, 0);
        assert_eq!(d.policy.state(), State::Idle);
    }

    #[test]
    fn focus_change_recovers_raw_text_without_learned_output() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.learn_phrase("blue berry", "Alpha").unwrap();
        store.dict_add("hello", "Manual").unwrap();
        let mut d = make(store);
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        let p = crate::cleanup::PreparedText::new(
            "blue berry hello",
            crate::cleanup::Profile::Prompt,
            &d.load_rule_entries(),
        )
        .unwrap();
        let text = p.fallback().unwrap();
        let mut window = d.session.snapshot().focused_window.unwrap();
        window.id = 2;
        d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window));
        d.on_session_update(SessionUpdate::WindowFocusChanged(Some(2)));
        assert!(d
            .policy
            .latches()
            .is_some_and(|l| l.focus_invalidated && !l.sensitive));
        d.stage_or_deliver(ProcessedUtterance {
            raw_asr: "blue berry hello".into(),
            final_text: text,
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1,
        });
        assert_eq!(d.clipboard.inner.recovery_published.len(), 1);
        assert_eq!(
            d.clipboard.inner.current_payload("text/plain"),
            Some(b"blue berry Manual ".as_slice())
        );
    }

    #[test]
    fn stale_abort_preserves_active_learned_tracking() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.learn_phrase("blue berry", "Alpha").unwrap();
        let mut d = make(store);
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        let uid = d.policy.active_utterance_id().unwrap();
        d.load_rule_entries();
        d.abort_from_pipeline(uid + 1, Outcome::PrivacyBlocked);
        assert_eq!(d.learned_snapshot.get(), Some(uid));
        assert_eq!(d.policy.active_utterance_id(), Some(uid));
    }

    #[test]
    fn staged_revocation_preserves_external_clipboard() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.learn_phrase("blue berry", "Alpha").unwrap();
        let mut d = make(store);
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        let p = crate::cleanup::PreparedText::new(
            "blue berry",
            Profile::Prompt,
            &d.load_rule_entries(),
        )
        .unwrap();
        assert!(d.stage_or_deliver(ProcessedUtterance {
            raw_asr: "blue berry".into(),
            final_text: p.fallback().unwrap(),
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1
        }));
        d.clipboard
            .inner
            .simulate_external_copy(vec![crate::delivery::ClipboardPayload {
                mime: "text/plain".into(),
                bytes: b"external".to_vec(),
            }]);
        let mut window = d.session.snapshot().focused_window.unwrap();
        window.app_id = Some("bitwarden".into());
        d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window));
        assert_eq!(
            d.finish_pre_paste(Instant::now()),
            Some(Outcome::PrivacyBlocked)
        );
        assert_eq!(
            d.clipboard.inner.current_payload("text/plain"),
            Some(b"external".as_slice())
        );
        assert_eq!(d.clipboard.pastes, 0);
    }

    #[test]
    fn undo_revokes_loaded_learned_text_even_if_relearned() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.learn_phrase("blue berry", "Alpha").unwrap();
        let mut d = make(store);
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        let p = crate::cleanup::PreparedText::new(
            "blue berry",
            crate::cleanup::Profile::Prompt,
            &d.load_rule_entries(),
        )
        .unwrap();
        let text = p.fallback().unwrap();
        d.handle_request(request(ControlRequestWire::LearnUndo {}));
        d.store.learn_phrase("blue berry", "Alpha").unwrap();
        d.stage_or_deliver(ProcessedUtterance {
            raw_asr: "blue berry".into(),
            final_text: text,
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1,
        });
        assert!(!d.has_staged());
        assert_eq!(d.policy.state(), State::Idle);
        assert_eq!(d.clipboard.inner.write_count, 0);
    }

    #[test]
    fn disable_then_enable_revokes_loaded_learned_text() {
        let dir = std::env::temp_dir().join(format!("vold-revoke-config-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.learn_phrase("blue berry", "Alpha").unwrap();
        let mut d = make(store);
        d.set_config_path(dir.join("config.toml"));
        d.handle_request(request(ControlRequestWire::Toggle {}));
        d.handle_request(request(ControlRequestWire::Stop {}));
        let p = crate::cleanup::PreparedText::new(
            "blue berry",
            crate::cleanup::Profile::Prompt,
            &d.load_rule_entries(),
        )
        .unwrap();
        let text = p.fallback().unwrap();
        let mut config = d.config.clone();
        config.learning.enabled = false;
        assert!(ok(d.handle_request(request(
            ControlRequestWire::ConfigSet {
                config: serde_json::to_value(&config).unwrap()
            }
        ))));
        config.learning.enabled = true;
        assert!(ok(d.handle_request(request(
            ControlRequestWire::ConfigSet {
                config: serde_json::to_value(&config).unwrap()
            }
        ))));
        d.stage_or_deliver(ProcessedUtterance {
            raw_asr: "blue berry".into(),
            final_text: text,
            fallback_used: false,
            fallback_reason: None,
            fallback_chunks: 0,
            total_chunks: 1,
        });
        assert!(!d.has_staged());
        assert_eq!(d.policy.state(), State::Idle);
        assert_eq!(d.clipboard.inner.write_count, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn configuration_change_invalidates_pending_teaching() {
        let dir = std::env::temp_dir().join(format!("vold-config-learning-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.set_config_path(dir.join("config.toml"));
        dispatched(&mut d);
        let mut config = d.config.clone();
        config.learning.enabled = false;
        assert!(ok(d.handle_request(request(
            ControlRequestWire::ConfigSet {
                config: serde_json::to_value(&config).unwrap()
            }
        ))));
        config.learning.enabled = true;
        assert!(ok(d.handle_request(request(
            ControlRequestWire::ConfigSet {
                config: serde_json::to_value(&config).unwrap()
            }
        ))));
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        assert!(d.store.learned_phrases().unwrap().is_empty());
        drop(d);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn selection_byte_limit_accepts_eligible_boundary_only() {
        for (size, accepted) in [(65536, true), (65537, false)] {
            let mut d = make(SqliteStore::open_in_memory().unwrap());
            dispatched(&mut d);
            let spaces = " ".repeat(size - "a blueberry pie".len());
            d.learning_candidate.as_mut().unwrap().text = format!("a blue berry{spaces} pie");
            d.clipboard.selection = format!("a blueberry{spaces} pie").into_bytes();
            assert_eq!(d.clipboard.selection.len(), size);
            d.clipboard.ignore_max = true;
            assert_eq!(ok(d.learn_with_focus(|_, _| true)), accepted, "size {size}");
        }
    }

    #[test]
    fn teach_several_corrections_reapply_and_undo_together_after_restart() {
        let dir = std::env::temp_dir().join(format!("vold-teach-group-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        let mut d = make(SqliteStore::open(&path).unwrap());
        d.store.learn_phrase("cash", "old").unwrap();
        dispatched_text(
            &mut d,
            "Please open the cash folder and bring blue berry muffins today.",
        );
        d.clipboard.selection =
            b"Please open the cache folder and bring blueberry muffins today.".to_vec();
        let reads = d.clipboard.regular_reads;
        let result = d.learn_with_focus(|_, _| true);
        assert!(ok(result.clone()));
        assert!(!serde_json::to_string(&result).unwrap().contains("cache"));
        assert_eq!(
            serde_json::to_value(&result).unwrap()["data"]["saved_count"],
            2
        );
        assert_eq!(d.clipboard.regular_reads, reads);
        assert!(d.store.history_list(10).unwrap().is_empty());
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        drop(d);
        let mut d = make(SqliteStore::open(&path).unwrap());
        assert_eq!(
            d.store.learned_phrases().unwrap(),
            [
                ("blue berry".into(), "blueberry".into()),
                ("cash".into(), "cache".into())
            ]
        );
        assert!(ok(d.handle_request(request(ControlRequestWire::Toggle {}))));
        assert_eq!(
            output(&d, "cash and blue berry"),
            ("cache and blueberry".into(), "cache and blueberry".into())
        );
        assert!(d.store.undo_learned_phrase().unwrap());
        assert!(!d.can_undo());
        assert_eq!(
            d.store.learned_phrases().unwrap(),
            [("cash".into(), "old".into())]
        );
        drop(d);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn teach_several_rejects_entire_group_on_one_unsafe_edit() {
        for (original, selected) in [
            (
                "start cash beside blue berry end",
                "start cache beside blueberry end",
            ),
            ("start cash beside cash end", "start cache beside case end"),
            ("start cash beside vote end", "start cache beside 123 end"),
            (
                "start cash beside cache end",
                "start cache beside crate end",
            ),
            (
                "start cash beside same end",
                "start cache beside new same end",
            ),
            ("start cash beside same end", "start cache beside same else"),
        ] {
            let mut d = make(SqliteStore::open_in_memory().unwrap());
            d.store.learn_phrase("kept", "prior").unwrap();
            d.store.dict_add("blue berry", "manual").unwrap();
            dispatched_text(&mut d, original);
            d.clipboard.selection = selected.as_bytes().to_vec();
            assert!(!ok(d.learn_with_focus(|_, _| true)));
            assert_eq!(
                d.store.learned_phrases().unwrap(),
                [("kept".into(), "prior".into())]
            );
            assert!(d.store.undo_learned_phrase().unwrap());
            assert!(d.store.learned_phrases().unwrap().is_empty());
        }
    }

    #[test]
    fn teach_uses_wider_context_when_common_neighbors_repeat() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        dispatched_text(
            &mut d,
            "Take the blue berry to the kitchen and return to work.",
        );
        d.clipboard.selection = b"Take the blueberry to the kitchen and return to work.".to_vec();
        let reads = d.clipboard.regular_reads;
        assert!(ok(d.learn_with_focus(|_, _| true)));
        assert_eq!(
            d.store.learned_phrases().unwrap(),
            [("blue berry".into(), "blueberry".into())]
        );
        assert!(d.store.history_list(10).unwrap().is_empty());
        assert_eq!(d.clipboard.regular_reads, reads);
        assert!(d.store.undo_learned_phrase().unwrap());
        assert!(d.store.learned_phrases().unwrap().is_empty());
    }

    #[test]
    fn learning_persists_only_correction_and_is_one_shot() {
        let dir = std::env::temp_dir().join(format!("vold-learning-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        let mut d = make(SqliteStore::open(&path).unwrap());
        dispatched(&mut d);
        let events = d.events.0.len();
        let reads = d.clipboard.regular_reads;
        let mut checks = 0;
        let response = d.learn_with_focus(|_, _| {
            checks += 1;
            true
        });
        assert!(ok(response.clone()));
        assert_eq!(checks, 2);
        let rendered = serde_json::to_string(&response).unwrap();
        assert!(!rendered.contains("blue"));
        assert_eq!(events, d.events.0.len());
        assert_eq!(reads, d.clipboard.regular_reads);
        assert!(d.store.history_list(10).unwrap().is_empty());
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        drop(d);
        let reopened = rusqlite::Connection::open(&path).unwrap();
        let entries: Vec<(String, String)> = reopened
            .prepare("SELECT spoken_norm, replacement FROM learned_phrases")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(entries, vec![("blue berry".into(), "blueberry".into())]);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn learning_rejects_stale_denied_and_invalid_selections() {
        for case in 0..25 {
            let dir = std::env::temp_dir().join(format!(
                "vold-learning-negative-{}-{case}",
                std::process::id()
            ));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("store.sqlite");
            let mut d = make(SqliteStore::open(&path).unwrap());
            dispatched(&mut d);
            match case {
                0 => d.clipboard.offer.generation -= 1,
                1 => d.clipboard.offer.connection_id += 1,
                2 => d.clipboard.read_failure = true,
                3 => d.config.learning.enabled = false,
                4 => {
                    d.learning_candidate.as_mut().unwrap().created_at =
                        Instant::now() - Duration::from_secs(61)
                }
                5 => d.on_session_update(SessionUpdate::WindowFocusChanged(None)),
                6 => {
                    d.trigger_ptt_press();
                }
                7 => d.clipboard.selection = b"unrelated words".to_vec(),
                8 => d
                    .clipboard
                    .offer
                    .mimes
                    .push(crate::delivery::SECRET_CLIPBOARD_MIME.into()),
                11 => {
                    d.on_session_update(SessionUpdate::WindowFocusChanged(None));
                    d.on_session_update(SessionUpdate::WindowFocusChanged(Some(1)));
                }
                12 => {
                    let mut win = d.session.snapshot().focused_window.unwrap();
                    win.app_id = Some("foot".into());
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(win));
                }
                13 => {
                    let mut win = d.session.snapshot().focused_window.unwrap();
                    win.title = Some("Password".into());
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(win));
                }
                14 => {
                    d.handle_request(request(ControlRequestWire::Command {
                        mode: CommandMode::Draft,
                    }));
                }
                15 => d.on_session_update(SessionUpdate::LayersChanged(vec![
                    crate::session::LayerSurfaceInfo {
                        namespace: "lock".into(),
                        output: "test".into(),
                        interactivity: vold_contract::LayerInteractivity::Exclusive,
                    },
                ])),
                16 => d.clipboard.offer.mimes = vec!["image/png".into()],
                17 => {
                    d.clipboard.ignore_max = true;
                    d.clipboard.selection = vec![b'x'; 65537];
                }
                18 => d.clipboard.delay_read = true,
                19 => {
                    d.learning_candidate.as_mut().unwrap().text = ". blue berry !".into();
                    d.clipboard.selection = b". blueberry !".to_vec();
                }
                20 => {
                    d.learning_candidate.as_mut().unwrap().created_at =
                        Instant::now() - Duration::from_millis(59900)
                }
                21 => d.clipboard.change_during_read = true,
                22 => d.clipboard.selection = vec![0xff],
                23 => {
                    d.learning_candidate.as_mut().unwrap().text = "a blue a pie".into();
                    d.clipboard.selection = b"a red a pie".to_vec();
                }
                24 => d.clipboard.selection = b"a blueberry\npie".to_vec(),
                _ => {}
            }
            let reads = d.clipboard.regular_reads;
            let mut checks = 0;
            let result = d.learn_with_focus(|_, _| {
                checks += 1;
                if case == 20 && checks == 2 {
                    std::thread::sleep(Duration::from_millis(120));
                }
                if case == 9 {
                    false
                } else {
                    case != 10 || checks == 1
                }
            });
            assert!(!ok(result), "case {case}");
            assert_eq!(reads, d.clipboard.regular_reads);
            assert!(d.store.history_list(10).unwrap().is_empty());
            drop(d);
            let db = rusqlite::Connection::open(&path).unwrap();
            let count: i64 = db
                .query_row("SELECT count(*) FROM learned_phrases", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0, "case {case}");
            drop(db);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
    fn candidate_with_identity(overlay: bool) -> Daemon {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        let mut window = d.session.snapshot().focused_window.unwrap();
        window.pid = Some(42);
        d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window));
        if overlay {
            d.on_session_update(SessionUpdate::LayersChanged(vec![
                crate::session::LayerSurfaceInfo {
                    namespace: "vold-overlay".into(),
                    output: "test".into(),
                    interactivity: vold_contract::LayerInteractivity::None,
                },
            ]));
        }
        dispatched(&mut d);
        d
    }

    #[test]
    fn recovery_overlay_and_each_dirty_title_preserve_single_use_and_age() {
        for title in ["*Notes", "Notes *"] {
            for order in 0..2 {
                let mut d = candidate_with_identity(true);
                let created = d.learning_candidate.as_ref().unwrap().created_at;
                let mut window = d.session.snapshot().focused_window.unwrap();
                window.title = Some(title.into());
                if order == 0 {
                    d.on_session_update(SessionUpdate::LayersChanged(vec![]));
                }
                d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window.clone()));
                if order == 1 {
                    d.on_session_update(SessionUpdate::LayersChanged(vec![]));
                }
                assert_eq!(d.learning_candidate.as_ref().unwrap().created_at, created);
                let mut calls = 0;
                assert!(ok(d.learn_with_focus(|w, _| {
                    calls += 1;
                    assert_eq!(w, &window);
                    true
                })));
                assert_eq!(calls, 2);
                assert_eq!(d.store.learned_phrases().unwrap().len(), 1);
                assert!(!ok(d.learn_with_focus(|_, _| true)));
                assert!(d.store.undo_learned_phrase().unwrap());
                assert!(d.store.learned_phrases().unwrap().is_empty());
            }
            let mut d = candidate_with_identity(false);
            let mut w = d.session.snapshot().focused_window.unwrap();
            w.title = Some(title.into());
            d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w.clone()));
            w.title = Some("Notes".into());
            d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w));
            assert!(ok(d.learn_with_focus(|_, _| true)));
        }
    }

    #[test]
    fn recovery_changed_or_sensitive_state_is_irreversible() {
        for case in 0..10 {
            let mut d = candidate_with_identity(case == 0 || case == 1);
            let original = d.session.snapshot().focused_window.unwrap();
            match case {
                0 => d.on_session_update(SessionUpdate::LayersChanged(vec![
                    crate::session::LayerSurfaceInfo {
                        namespace: "other".into(),
                        output: "test".into(),
                        interactivity: vold_contract::LayerInteractivity::None,
                    },
                ])),
                1 => {
                    let mut snap = d.session.snapshot();
                    snap.mapped_layers.clear();
                    snap.focused_window.as_mut().unwrap().title = Some("Notes *".into());
                    d.on_session_update(SessionUpdate::Snapshot(snap));
                }
                2 => {
                    let mut w = original.clone();
                    w.title = Some("Other".into());
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w));
                }
                3 => {
                    let mut w = original.clone();
                    w.pid = Some(43);
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w));
                }
                4 => {
                    let mut w = original.clone();
                    w.app_id = Some("other".into());
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w));
                }
                5 => {
                    d.on_session_update(SessionUpdate::WindowFocusChanged(None));
                    d.on_session_update(SessionUpdate::WindowFocusChanged(Some(1)));
                }
                6 => {
                    d.config
                        .privacy
                        .blacklist_title_regex
                        .push("^Notes \\*$".into());
                    let mut w = original.clone();
                    w.title = Some("Notes *".into());
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(w));
                    d.on_session_update(SessionUpdate::WindowOpenedOrChanged(original.clone()));
                }
                7 => d.on_session_update(SessionUpdate::LayersChanged(vec![
                    crate::session::LayerSurfaceInfo {
                        namespace: "popup".into(),
                        output: "other".into(),
                        interactivity: vold_contract::LayerInteractivity::Exclusive,
                    },
                ])),
                8 => d.on_session_update(SessionUpdate::WindowClosed(1)),
                _ => d.on_session_update(SessionUpdate::OutputFocusChanged("other".into())),
            }
            let before = d.clipboard.regular_reads;
            assert!(!ok(d.learn_with_focus(|_, _| true)), "case {case}");
            assert_eq!(before, d.clipboard.regular_reads);
            assert!(d.store.learned_phrases().unwrap().is_empty());
        }
    }

    #[test]
    fn recovery_layer_exception_rejects_wrong_output_duplicate_and_interactive() {
        for case in 0..4 {
            let mut d = make(SqliteStore::open_in_memory().unwrap());
            let mut snapshot = d.session.snapshot();
            snapshot.popup_focus_identifiable = true;
            snapshot.mapped_layers = vec![crate::session::LayerSurfaceInfo {
                namespace: "vold-overlay".into(),
                output: if case == 0 { "other" } else { "test" }.into(),
                interactivity: match case {
                    2 => vold_contract::LayerInteractivity::OnDemand,
                    3 => vold_contract::LayerInteractivity::Exclusive,
                    _ => vold_contract::LayerInteractivity::None,
                },
            }];
            if case == 1 {
                snapshot
                    .mapped_layers
                    .push(snapshot.mapped_layers[0].clone());
            }
            if case == 3 {
                let exclusive = snapshot.mapped_layers.clone();
                snapshot.mapped_layers.clear();
                d.on_session_update(SessionUpdate::Snapshot(snapshot));
                dispatched(&mut d);
                d.on_session_update(SessionUpdate::LayersChanged(exclusive));
            } else {
                d.on_session_update(SessionUpdate::Snapshot(snapshot));
                dispatched(&mut d);
            }
            d.on_session_update(SessionUpdate::LayersChanged(vec![]));
            assert!(!ok(d.learn_with_focus(|_, _| true)), "case {case}");
            assert!(d.store.learned_phrases().unwrap().is_empty());
        }
    }

    #[test]
    fn recovery_learning_respects_exact_controlled_expiry_boundary() {
        for (elapsed, success) in [
            (Duration::from_millis(59_999), true),
            (Duration::from_secs(60), false),
            (Duration::from_millis(60_001), false),
        ] {
            let mut d = candidate_with_identity(true);
            d.on_session_update(SessionUpdate::LayersChanged(vec![]));
            let mut window = d.session.snapshot().focused_window.unwrap();
            window.title = Some("Notes *".into());
            d.on_session_update(SessionUpdate::WindowOpenedOrChanged(window));
            let now = d.learning_candidate.as_ref().unwrap().created_at + elapsed;
            let mut checks = 0;
            let result = d.learn_with_focus_clock(
                |_, _| {
                    checks += 1;
                    true
                },
                || now,
            );
            assert_eq!(ok(result), success, "{elapsed:?}");
            assert_eq!(checks, if success { 2 } else { 0 });
            assert_eq!(
                d.store.learned_phrases().unwrap().len(),
                usize::from(success)
            );
        }
    }

    #[test]
    fn recovery_marker_rules_and_original_expiry_are_strict() {
        for (a, b, expected) in [
            ("Notes", "*Notes", true),
            ("Notes", "Notes *", true),
            ("Notes *", "Notes", true),
            ("Notes", "**Notes", false),
            ("Notes", "Notes **", false),
            ("Notes", " Notes", false),
            (" ", "* ", false),
            ("a\nb", "*a\nb", false),
            ("Notes*", "Notes* *", false),
        ] {
            assert_eq!(title_marker_transition(a, b), expected, "{a:?} -> {b:?}");
        }
        for (elapsed, alive) in [
            (Duration::from_millis(59_999), true),
            (Duration::from_secs(60), false),
            (Duration::from_millis(60_001), false),
        ] {
            let mut d = candidate_with_identity(false);
            let created = d.learning_candidate.as_ref().unwrap().created_at;
            d.expire_learning(created + elapsed);
            assert_eq!(d.learning_candidate.is_some(), alive);
        }
    }

    #[test]
    fn failed_learn_attempt_preserves_candidate_for_retry_within_window() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        dispatched(&mut d);
        d.clipboard.offer.generation -= 1;
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        assert!(d.learning_candidate.is_some());
        assert_eq!(
            d.passive_health()["teach_last_code"],
            "selection_stale_generation"
        );
        d.clipboard.offer.generation += 1;
        assert!(ok(d.learn_with_focus(|_, _| true)));
        assert!(d.learning_candidate.is_none());
    }

    #[test]
    fn disabled_learn_attempt_does_not_consume_candidate() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        dispatched(&mut d);
        d.config.learning.enabled = false;
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        assert!(d.learning_candidate.is_some());
        assert_eq!(d.passive_health()["teach_last_code"], "disabled");
        d.config.learning.enabled = true;
        assert!(ok(d.learn_with_focus(|_, _| true)));
    }

    #[test]
    fn partial_text_never_reaches_cleanup_teach_or_history_and_ends_with_utterance() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.config.live_transcript.enabled = true;
        d.trigger_ptt_press();
        let uid = d.policy.active_utterance_id().unwrap();
        assert!(d.submit_partial_text(uid, 0, "zqxcanary segment", false));
        assert!(d.submit_partial_text(uid, 1, "more words", true));
        assert!(!d.submit_partial_text(uid, 1, "stale segment", false));
        assert_eq!(d.live_partial_text(), "zqxcanary segment more words");
        // Canary lives only in volatile holder + events, never in health,
        // history, or learned phrases.
        let health = serde_json::to_string(&d.passive_health()).unwrap();
        assert!(!health.contains("zqxcanary"), "{health}");
        assert!(d.store.history_list(10).unwrap().is_empty());
        assert!(d.store.learned_phrases().unwrap().is_empty());
        d.abort_from_pipeline(uid, Outcome::Cancelled);
        assert_eq!(d.live_partial_text(), "");
        assert!(!d.submit_partial_text(uid, 2, "zqxcanary again", true));
    }

    #[test]
    fn partial_submit_disabled_by_default() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.trigger_ptt_press();
        let uid = d.policy.active_utterance_id().unwrap();
        assert!(!d.submit_partial_text(uid, 0, "hello", false));
        assert_eq!(d.live_partial_text(), "");
    }

    #[test]
    fn loop_stall_detector_records_content_free_bucket() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        let t0 = Instant::now();
        d.note_loop_iteration(t0);
        d.note_loop_iteration(t0 + Duration::from_millis(50));
        assert_eq!(d.passive_health()["stall_count"], 0);
        d.note_loop_iteration(t0 + Duration::from_millis(50) + Duration::from_millis(900));
        assert_eq!(d.passive_health()["stall_count"], 1);
        assert_eq!(d.passive_health()["last_stall_ms"], 900);
    }

    #[test]
    fn learn_without_candidate_reports_creation_absent_reason() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        assert_eq!(
            d.passive_health()["teach_last_code"],
            "unavailable_no_candidate"
        );
        assert_eq!(d.passive_health()["teach_candidate"], "none");
    }

    #[test]
    fn teach_status_never_contains_selection_or_candidate_text() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.clipboard.selection = b"a zqxcanaryberry pie".to_vec();
        dispatched_text(&mut d, "a zqxcanary berry pie");
        d.clipboard.selection = b"a zqxcanaryberry pie".to_vec();
        assert!(ok(d.learn_with_focus(|_, _| true)));
        let health = serde_json::to_string(&d.passive_health()).unwrap();
        assert!(!health.contains("zqxcanary"), "{health}");
        assert!(!health.contains("blueberry"), "{health}");
    }

    #[test]
    fn offer_none_candidate_learns_and_rejects_unrelated_and_secret() {
        let mut d = make(SqliteStore::open_in_memory().unwrap());
        d.clipboard.offer_failure = true;
        dispatched(&mut d);
        d.clipboard.offer_failure = false;
        d.clipboard.selection = b"completely unrelated words here".to_vec();
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        assert!(d.learning_candidate.is_some());
        d.clipboard
            .offer
            .mimes
            .push(crate::delivery::SECRET_CLIPBOARD_MIME.into());
        d.clipboard.selection = b"a blueberry pie".to_vec();
        assert!(!ok(d.learn_with_focus(|_, _| true)));
        assert!(d.learning_candidate.is_some());
        d.clipboard.offer.mimes.pop();
        assert!(ok(d.learn_with_focus(|_, _| true)));
    }
}
