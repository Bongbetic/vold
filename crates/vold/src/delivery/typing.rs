//! Chunked direct typing controller with per-chunk cached gate checks (`REQ-INJ-03`, `R4`).
use super::{DeliveryError, DirectTypeBackend, DirectTyper, PasteShortcut, PasteTarget};
use crate::policy::ChunkGateDecision;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use vold_contract::Outcome;

pub const MAX_DIRECT_TYPE_CHUNK_CHARS: usize = 4;
pub const DEFAULT_TYPE_CHUNK_DELAY: Duration = Duration::from_millis(10);

/// Split text into chunks of at most `max_chars` Unicode scalar values.
/// When `flatten_newlines` is true, CRLF/LF/CR sequences are replaced with spaces.
pub fn chunk_text(text: &str, max_chars: usize, flatten_newlines: bool) -> Vec<String> {
    let normalized = if flatten_newlines {
        text.replace("\r\n", " ").replace(['\n', '\r'], " ")
    } else {
        text.to_string()
    };
    let limit = max_chars.max(1);
    let chars: Vec<char> = normalized.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    chars
        .chunks(limit)
        .map(|slice| slice.iter().collect::<String>())
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectTypeAbort {
    pub outcome: Outcome,
    pub exit_code: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectTypeReport {
    pub chunks_typed: usize,
    pub total_chunks: usize,
    pub chars_typed: usize,
    pub aborted: Option<DirectTypeAbort>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectTypeFailure {
    pub error: DeliveryError,
    pub chunks_typed: usize,
    pub total_chunks: usize,
    pub chars_typed: usize,
}

pub struct DirectTypeController;

impl DirectTypeController {
    pub fn type_text<T, G, S>(
        typer: &mut T,
        text: &str,
        flatten_newlines: bool,
        chunk_delay: Duration,
        gate_check: G,
        sleep_fn: S,
    ) -> Result<DirectTypeReport, DeliveryError>
    where
        T: DirectTyper,
        G: FnMut(usize) -> ChunkGateDecision,
        S: FnMut(Duration),
    {
        Self::type_text_for_target(
            typer,
            text,
            &PasteTarget::default(),
            flatten_newlines,
            chunk_delay,
            gate_check,
            sleep_fn,
        )
        .map_err(|f| f.error)
    }

    pub fn type_text_for_target<T, G, S>(
        typer: &mut T,
        text: &str,
        target: &PasteTarget,
        flatten_newlines: bool,
        chunk_delay: Duration,
        mut gate_check: G,
        mut sleep_fn: S,
    ) -> Result<DirectTypeReport, DirectTypeFailure>
    where
        T: DirectTyper,
        G: FnMut(usize) -> ChunkGateDecision,
        S: FnMut(Duration),
    {
        if !typer.supports_target(target) {
            return Err(DirectTypeFailure {
                error: DeliveryError::BackendUnavailable,
                chunks_typed: 0,
                total_chunks: 0,
                chars_typed: 0,
            });
        }
        let chunks = chunk_text(text, MAX_DIRECT_TYPE_CHUNK_CHARS, flatten_newlines);
        let total_chunks = chunks.len();
        let mut chunks_typed = 0;
        let mut chars_typed = 0;

        for (idx, chunk) in chunks.iter().enumerate() {
            if let ChunkGateDecision::Abort { outcome, exit_code } = gate_check(chunks_typed) {
                return Ok(DirectTypeReport {
                    chunks_typed,
                    total_chunks,
                    chars_typed,
                    aborted: Some(DirectTypeAbort { outcome, exit_code }),
                });
            }
            if let Err(error) = typer.type_chunk_for_target(chunk, target) {
                return Err(DirectTypeFailure {
                    error,
                    chunks_typed,
                    total_chunks,
                    chars_typed,
                });
            }
            chunks_typed += 1;
            chars_typed += chunk.chars().count();
            if idx + 1 < total_chunks && !chunk_delay.is_zero() {
                sleep_fn(chunk_delay);
            }
        }

        Ok(DirectTypeReport {
            chunks_typed,
            total_chunks,
            chars_typed,
            aborted: None,
        })
    }
}

pub(crate) fn find_in_path(binary: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(binary);
        is_executable_file(&candidate)
    })
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
}

pub(crate) fn display_is_available() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

/// XWayland clients can ignore virtual Wayland keys even when wtype exits
/// successfully. Never silently fall through to a different display backend.
pub(crate) fn use_xdotool(
    target: &PasteTarget,
    has_xdotool: bool,
    display_present: bool,
) -> Result<bool, DeliveryError> {
    match (target.is_xwayland, has_xdotool, display_present) {
        (false, _, _) => Ok(false),
        (true, true, true) => Ok(true),
        _ => Err(DeliveryError::BackendUnavailable),
    }
}

pub fn xdotool_paste_args(shortcut: PasteShortcut) -> &'static [&'static str] {
    match shortcut {
        PasteShortcut::CtrlV => &["key", "--clearmodifiers", "--delay", "35", "ctrl+v"],
        PasteShortcut::CtrlShiftV => &["key", "--clearmodifiers", "--delay", "35", "ctrl+shift+v"],
    }
}

pub fn xdotool_type_args(chunk: &str) -> [&str; 5] {
    ["type", "--delay", "0", "--", chunk]
}

const XDOTOOL_VERIFY_TIMEOUT: Duration = Duration::from_secs(2);

/// Fail closed unless `expected_app_id` is non-empty and matches the focused X11 window class.
pub(crate) fn verify_x11_window_class(expected_app_id: Option<&str>) -> Result<(), DeliveryError> {
    let expected = expected_app_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(DeliveryError::TargetMismatch)?;
    let mut child = Command::new("xdotool")
        .args(["getwindowfocus", "getwindowclassname"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| DeliveryError::TargetMismatch)?;
    let deadline = Instant::now() + XDOTOOL_VERIFY_TIMEOUT;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|_| DeliveryError::TargetMismatch)?
        {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DeliveryError::TargetMismatch);
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if !status.success() {
        return Err(DeliveryError::TargetMismatch);
    }
    let mut stdout = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        pipe.read_to_end(&mut stdout)
            .map_err(|_| DeliveryError::TargetMismatch)?;
    }
    let actual = String::from_utf8_lossy(&stdout);
    let actual = actual.trim();
    if actual.is_empty() || !actual.eq_ignore_ascii_case(expected) {
        return Err(DeliveryError::TargetMismatch);
    }
    Ok(())
}

/// System direct typer selecting `wtype` first, then `ydotool` fallback for Wayland.
/// Tracks `xdotool` separately so `backend()` remains Wayland-only (`REQ-PRV-02`).
#[derive(Clone, Copy, Debug)]
pub struct SystemDirectTyper {
    backend: Option<DirectTypeBackend>,
    has_xdotool: bool,
}

impl SystemDirectTyper {
    pub fn from_available(has_wtype: bool, has_ydotool: bool) -> Self {
        Self::from_available_with_xdotool(has_wtype, has_ydotool, false)
    }

    pub fn from_available_with_xdotool(
        has_wtype: bool,
        has_ydotool: bool,
        has_xdotool: bool,
    ) -> Self {
        let backend = if has_wtype {
            Some(DirectTypeBackend::Wtype)
        } else if has_ydotool {
            Some(DirectTypeBackend::Ydotool)
        } else {
            None
        };
        Self {
            backend,
            has_xdotool,
        }
    }

    pub fn has_xdotool(&self) -> bool {
        self.has_xdotool
    }

    pub fn detect_from_path() -> Self {
        Self::from_available_with_xdotool(
            find_in_path("wtype"),
            find_in_path("ydotool"),
            find_in_path("xdotool"),
        )
    }
}

fn bounded_status(command: &mut Command) -> std::io::Result<std::process::ExitStatus> {
    use std::os::unix::process::CommandExt;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
            result => {
                // SAFETY: the unreaped child leads a new group containing only this helper and its descendants.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
                return Err(result
                    .err()
                    .unwrap_or_else(|| std::io::ErrorKind::TimedOut.into()));
            }
        }
    }
}
impl DirectTyper for SystemDirectTyper {
    fn backend(&self) -> Option<DirectTypeBackend> {
        self.backend
    }

    fn supports_target(&self, target: &PasteTarget) -> bool {
        match use_xdotool(target, self.has_xdotool, display_is_available()) {
            Ok(true) => true,
            Ok(false) => self.backend.is_some(),
            Err(_) => false,
        }
    }

    fn type_chunk(&mut self, chunk: &str) -> Result<(), DeliveryError> {
        let status = match self.backend {
            Some(DirectTypeBackend::Wtype) => {
                bounded_status(Command::new("wtype").args(["--", chunk]))
                    .map_err(|e| DeliveryError::Io(e.kind().to_string()))?
            }
            Some(DirectTypeBackend::Ydotool) => bounded_status(Command::new("ydotool").args([
                "type",
                "--key-delay",
                "0",
                "--",
                chunk,
            ]))
            .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
            Some(DirectTypeBackend::Xdotool) => {
                bounded_status(Command::new("xdotool").args(xdotool_type_args(chunk)))
                    .map_err(|e| DeliveryError::Io(e.kind().to_string()))?
            }
            None => return Err(DeliveryError::BackendUnavailable),
        };
        if !status.success() {
            return Err(DeliveryError::Io(
                "direct-typing backend exited non-zero".into(),
            ));
        }
        Ok(())
    }

    fn type_chunk_for_target(
        &mut self,
        chunk: &str,
        target: &PasteTarget,
    ) -> Result<(), DeliveryError> {
        if use_xdotool(target, self.has_xdotool, display_is_available())? {
            verify_x11_window_class(target.app_id.as_deref())?;
            let status = bounded_status(Command::new("xdotool").args(xdotool_type_args(chunk)))
                .map_err(|e| DeliveryError::Io(e.kind().to_string()))?;
            if !status.success() {
                return Err(DeliveryError::Io(
                    "direct-typing backend exited non-zero".into(),
                ));
            }
            return Ok(());
        }
        self.type_chunk(chunk)
    }
}
