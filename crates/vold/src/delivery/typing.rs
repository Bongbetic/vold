//! Chunked direct typing controller with per-chunk cached gate checks (`REQ-INJ-03`, `R4`).
use super::{DeliveryError, DirectTypeBackend, DirectTyper};
use crate::policy::ChunkGateDecision;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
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

pub struct DirectTypeController;

impl DirectTypeController {
    pub fn type_text<T, G, S>(
        typer: &mut T,
        text: &str,
        flatten_newlines: bool,
        chunk_delay: Duration,
        mut gate_check: G,
        mut sleep_fn: S,
    ) -> Result<DirectTypeReport, DeliveryError>
    where
        T: DirectTyper,
        G: FnMut(usize) -> ChunkGateDecision,
        S: FnMut(Duration),
    {
        if typer.backend().is_none() {
            return Err(DeliveryError::BackendUnavailable);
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
            typer.type_chunk(chunk)?;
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

fn find_in_path(binary: &str) -> bool {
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

/// System direct typer selecting `wtype` first, then `ydotool` fallback.
#[derive(Clone, Copy, Debug)]
pub struct SystemDirectTyper {
    backend: Option<DirectTypeBackend>,
}

impl SystemDirectTyper {
    pub fn from_available(has_wtype: bool, has_ydotool: bool) -> Self {
        let backend = if has_wtype {
            Some(DirectTypeBackend::Wtype)
        } else if has_ydotool {
            Some(DirectTypeBackend::Ydotool)
        } else {
            None
        };
        Self { backend }
    }

    pub fn detect_from_path() -> Self {
        Self::from_available(find_in_path("wtype"), find_in_path("ydotool"))
    }
}

impl DirectTyper for SystemDirectTyper {
    fn backend(&self) -> Option<DirectTypeBackend> {
        self.backend
    }

    fn type_chunk(&mut self, chunk: &str) -> Result<(), DeliveryError> {
        let status = match self.backend {
            Some(DirectTypeBackend::Wtype) => Command::new("wtype")
                .args(["--", chunk])
                .status()
                .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
            Some(DirectTypeBackend::Ydotool) => Command::new("ydotool")
                .args(["type", "--key-delay", "0", "--", chunk])
                .status()
                .map_err(|e| DeliveryError::Io(e.kind().to_string()))?,
            None => return Err(DeliveryError::BackendUnavailable),
        };
        if !status.success() {
            return Err(DeliveryError::Io(
                "direct-typing backend exited non-zero".into(),
            ));
        }
        Ok(())
    }
}
