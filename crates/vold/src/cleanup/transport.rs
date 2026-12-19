//! HTTP requests to the local llama-server socket. Never logs request or response bodies.
use crate::supervision::Deadline;
use curl::easy::{Easy2, Handler, List, WriteError};
use curl::multi::{Multi, MultiWaker};
use serde_json::{json, Value};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum TransportError {
    Cancelled,
    Unavailable,
    Timeout,
    InvalidResponse,
    TooLarge,
    HttpStatus(u32),
}

#[derive(Default, Clone)]
pub struct CancellationHandle(Arc<CancellationState>);
#[derive(Default)]
struct CancellationState {
    cancelled: AtomicBool,
    waker: Mutex<Option<MultiWaker>>,
}
impl CancellationHandle {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        if let Some(waker) = self
            .0
            .waker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = waker.wakeup();
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }
}
#[derive(Default)]
struct ResponseBody {
    bytes: Vec<u8>,
    overflow: bool,
}
impl Handler for ResponseBody {
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        if self.bytes.len().saturating_add(data.len()) > MAX_BODY {
            self.overflow = true;
            return Ok(0);
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }
}

/// A single chat message sent to `/apply-template` or `/v1/chat/completions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}
impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_owned(),
            content: content.into(),
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_owned(),
            content: content.into(),
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_owned(),
            content: content.into(),
        }
    }
    fn to_json(&self) -> Value {
        json!({"role": self.role, "content": self.content})
    }
}

fn check_messages_len(messages: &[ChatMessage]) -> Result<(), TransportError> {
    let total = messages
        .iter()
        .try_fold(0usize, |acc, m| acc.checked_add(m.content.len()));
    match total {
        Some(n) if n <= MAX_BODY => Ok(()),
        _ => Err(TransportError::TooLarge),
    }
}

/// Raw completion data, which must be validated before delivery.
pub struct ChatCompletion {
    pub text: String,
    pub finish_reason: String,
}

pub struct LlmTransport {
    socket: PathBuf,
    cancel: CancellationHandle,
}
impl LlmTransport {
    pub(super) fn identity(&self) -> Result<(u64, u64), TransportError> {
        if self.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        check_socket(&self.socket)?;
        let metadata =
            std::fs::symlink_metadata(&self.socket).map_err(|_| TransportError::Unavailable)?;
        Ok((metadata.dev(), metadata.ino()))
    }
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            cancel: CancellationHandle::new(),
        }
    }
    pub fn with_cancellation(socket: impl Into<PathBuf>, cancel: CancellationHandle) -> Self {
        Self {
            socket: socket.into(),
            cancel,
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
        self.apply_template_messages(
            &[ChatMessage::system(system), ChatMessage::user(input)],
            deadline,
        )
    }
    pub fn apply_template_messages(
        &self,
        messages: &[ChatMessage],
        deadline: Deadline,
    ) -> Result<String, TransportError> {
        check_messages_len(messages)?;
        let payload: Vec<Value> = messages.iter().map(ChatMessage::to_json).collect();
        let value = self
            .request(
                "/apply-template",
                Some(json!({"messages": payload})),
                deadline,
            )
            .map_err(|error| match error {
                TransportError::HttpStatus(404 | 405) => TransportError::Unavailable,
                other => other,
            })?;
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
        self.chat_messages(
            &[ChatMessage::system(system), ChatMessage::user(input)],
            max_tokens,
            deadline,
        )
    }
    pub fn chat_messages(
        &self,
        messages: &[ChatMessage],
        max_tokens: u32,
        deadline: Deadline,
    ) -> Result<ChatCompletion, TransportError> {
        check_messages_len(messages)?;
        let payload: Vec<Value> = messages.iter().map(ChatMessage::to_json).collect();
        let value = self.request(
            "/v1/chat/completions",
            Some(json!({"messages": payload, "max_tokens": max_tokens, "temperature": 0.05, "stream":false})),
            deadline,
        )?;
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
        if self.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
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
        let mut handle = Easy2::new(ResponseBody::default());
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
        let multi = Multi::new();
        let handle = multi
            .add2(handle)
            .map_err(|_| TransportError::Unavailable)?;
        {
            let mut slot = self
                .cancel
                .0
                .waker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.is_some() {
                return Err(TransportError::Unavailable);
            }
            *slot = Some(multi.waker());
        }
        let result = loop {
            if self.cancel.is_cancelled() {
                break Err(TransportError::Cancelled);
            }
            if Instant::now() >= deadline.0 {
                break Err(TransportError::Timeout);
            }
            let running = match multi.perform() {
                Ok(n) => n,
                Err(_) => break Err(TransportError::Unavailable),
            };
            if self.cancel.is_cancelled() {
                break Err(TransportError::Cancelled);
            }
            if running == 0 {
                let mut done = None;
                multi.messages(|message| {
                    if let Some(result) = message.result_for2(&handle) {
                        done = Some(result);
                    }
                });
                break match done {
                    Some(Ok(())) => Ok(()),
                    Some(Err(e)) if e.is_operation_timedout() => Err(TransportError::Timeout),
                    _ => Err(TransportError::Unavailable),
                };
            }
            let remaining = deadline.0.saturating_duration_since(Instant::now());
            if multi.poll(&mut [], remaining).is_err() {
                break Err(TransportError::Unavailable);
            }
        };
        *self
            .cancel
            .0
            .waker
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let handle = multi
            .remove2(handle)
            .map_err(|_| TransportError::Unavailable)?;
        drop(multi);
        if self.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        if handle.get_ref().overflow {
            return Err(TransportError::TooLarge);
        }
        if Instant::now() >= deadline.0 {
            return Err(TransportError::Timeout);
        }
        result?;
        let status = handle
            .response_code()
            .map_err(|_| TransportError::InvalidResponse)?;
        if status != 200 {
            return Err(TransportError::HttpStatus(status));
        }
        let value = serde_json::from_slice(&handle.get_ref().bytes)
            .map_err(|_| TransportError::InvalidResponse)?;
        if self.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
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
