//! HTTP requests to the local llama-server socket. Never logs request or response bodies.
use crate::supervision::Deadline;
use curl::easy::{Easy, List};
use serde_json::{json, Value};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum TransportError {
    Unavailable,
    Timeout,
    InvalidResponse,
    TooLarge,
    HttpStatus(u32),
}

/// Raw completion data, which must be validated before delivery.
pub struct ChatCompletion {
    pub text: String,
    pub finish_reason: String,
}

pub struct LlmTransport {
    socket: PathBuf,
}
impl LlmTransport {
    pub(super) fn identity(&self) -> Result<(u64, u64), TransportError> {
        check_socket(&self.socket)?;
        let metadata =
            std::fs::symlink_metadata(&self.socket).map_err(|_| TransportError::Unavailable)?;
        Ok((metadata.dev(), metadata.ino()))
    }
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }
    pub fn health(&self, deadline: Deadline) -> Result<bool, TransportError> {
        let value = self.request("/health", None, deadline)?;
        match value.get("status").and_then(Value::as_str) {
            Some("ok") => Ok(true),
            Some(_) => Ok(false),
            None => Err(TransportError::InvalidResponse),
        }
    }
    pub fn tokenize(&self, text: &str, deadline: Deadline) -> Result<usize, TransportError> {
        self.tokenize_with_special(text, false, deadline)
    }
    pub fn tokenize_with_special(
        &self,
        text: &str,
        add_special: bool,
        deadline: Deadline,
    ) -> Result<usize, TransportError> {
        if text.len() > MAX_BODY {
            return Err(TransportError::TooLarge);
        }
        let value = self.request(
            "/tokenize",
            Some(json!({"content": text, "add_special":add_special, "parse_special":true})),
            deadline,
        )?;
        let tokens = value
            .get("tokens")
            .and_then(Value::as_array)
            .ok_or(TransportError::InvalidResponse)?;
        if tokens.iter().any(|v| v.as_u64().is_none()) {
            return Err(TransportError::InvalidResponse);
        }
        Ok(tokens.len())
    }
    pub fn apply_template(
        &self,
        system: &str,
        input: &str,
        deadline: Deadline,
    ) -> Result<String, TransportError> {
        if system.len().saturating_add(input.len()) > MAX_BODY {
            return Err(TransportError::TooLarge);
        }
        let value = self.request("/apply-template", Some(json!({"messages": [{"role":"system","content":system},{"role":"user","content":input}]})), deadline)?;
        value
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(TransportError::InvalidResponse)
    }
    pub fn chat(
        &self,
        system: &str,
        input: &str,
        max_tokens: u32,
        deadline: Deadline,
    ) -> Result<ChatCompletion, TransportError> {
        if system.len().saturating_add(input.len()) > MAX_BODY {
            return Err(TransportError::TooLarge);
        }
        let value = self.request("/v1/chat/completions", Some(json!({"messages": [{"role":"system", "content":system}, {"role":"user", "content":input}], "max_tokens": max_tokens, "stream":false})), deadline)?;
        let choices = value
            .get("choices")
            .and_then(Value::as_array)
            .ok_or(TransportError::InvalidResponse)?;
        if choices.len() != 1 {
            return Err(TransportError::InvalidResponse);
        }
        let choice = &choices[0];
        let text = choice
            .get("message")
            .and_then(|v| v.get("content"))
            .and_then(Value::as_str)
            .ok_or(TransportError::InvalidResponse)?;
        let finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .ok_or(TransportError::InvalidResponse)?;
        Ok(ChatCompletion {
            text: text.to_owned(),
            finish_reason: finish_reason.to_owned(),
        })
    }
    fn request(
        &self,
        endpoint: &str,
        body: Option<Value>,
        deadline: Deadline,
    ) -> Result<Value, TransportError> {
        if Instant::now() >= deadline.0 {
            return Err(TransportError::Timeout);
        }
        check_socket(&self.socket)?;
        let data = body.map(|v| v.to_string());
        if data.as_ref().is_some_and(|b| b.len() > MAX_BODY) {
            return Err(TransportError::TooLarge);
        }
        let remaining = deadline
            .0
            .checked_duration_since(Instant::now())
            .ok_or(TransportError::Timeout)?;
        // libcurl treats zero milliseconds as an infinite timeout.
        let timeout = remaining.max(Duration::from_millis(1));
        let mut handle = Easy::new();
        handle
            .unix_socket_path(Some(&self.socket))
            .map_err(|_| TransportError::Unavailable)?;
        handle.proxy("").map_err(|_| TransportError::Unavailable)?;
        handle
            .follow_location(false)
            .map_err(|_| TransportError::Unavailable)?;
        handle
            .signal(false)
            .map_err(|_| TransportError::Unavailable)?;
        handle
            .timeout(timeout)
            .map_err(|_| TransportError::Unavailable)?;
        handle
            .url(&format!("http://localhost{endpoint}"))
            .map_err(|_| TransportError::Unavailable)?;
        if let Some(data) = data.as_ref() {
            let mut headers = List::new();
            headers
                .append("Content-Type: application/json")
                .map_err(|_| TransportError::Unavailable)?;
            headers
                .append("Expect:")
                .map_err(|_| TransportError::Unavailable)?;
            handle
                .http_headers(headers)
                .map_err(|_| TransportError::Unavailable)?;
            handle.post(true).map_err(|_| TransportError::Unavailable)?;
            handle
                .post_fields_copy(data.as_bytes())
                .map_err(|_| TransportError::Unavailable)?;
        }
        let mut bytes = Vec::new();
        let mut overflow = false;
        let result = {
            let mut transfer = handle.transfer();
            transfer
                .write_function(|chunk| {
                    if bytes.len().saturating_add(chunk.len()) > MAX_BODY {
                        overflow = true;
                        return Ok(0);
                    }
                    bytes.extend_from_slice(chunk);
                    Ok(chunk.len())
                })
                .map_err(|_| TransportError::Unavailable)?;
            transfer.perform()
        };
        if overflow {
            return Err(TransportError::TooLarge);
        }
        if Instant::now() >= deadline.0 || result.as_ref().is_err_and(|e| e.is_operation_timedout())
        {
            return Err(TransportError::Timeout);
        }
        result.map_err(|_| TransportError::Unavailable)?;
        let status = handle
            .response_code()
            .map_err(|_| TransportError::InvalidResponse)?;
        if status != 200 {
            return Err(TransportError::HttpStatus(status));
        }
        let value = serde_json::from_slice(&bytes).map_err(|_| TransportError::InvalidResponse)?;
        if Instant::now() >= deadline.0 {
            return Err(TransportError::Timeout);
        }
        Ok(value)
    }
}

fn check_socket(path: &Path) -> Result<(), TransportError> {
    let parent = path.parent().ok_or(TransportError::Unavailable)?;
    let dir = std::fs::symlink_metadata(parent).map_err(|_| TransportError::Unavailable)?;
    let socket = std::fs::symlink_metadata(path).map_err(|_| TransportError::Unavailable)?;
    // SAFETY: geteuid has no preconditions and does not mutate memory.
    let uid = unsafe { libc::geteuid() };
    if !dir.is_dir()
        || dir.uid() != uid
        || dir.mode() & 0o7777 != 0o700
        || !socket.file_type().is_socket()
        || socket.uid() != uid
        || socket.mode() & 0o7777 != 0o600
    {
        return Err(TransportError::Unavailable);
    }
    Ok(())
}
