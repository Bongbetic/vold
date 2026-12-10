use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", deny_unknown_fields)]
pub enum ControlRequest {
    #[serde(rename = "toggle")]
    Toggle,
    #[serde(rename = "stop")]
    Stop,
    #[serde(rename = "cancel")]
    Cancel,
    #[serde(rename = "command")]
    Command { mode: CommandMode },
    #[serde(rename = "status")]
    Status,
    #[serde(rename = "attach-session")]
    AttachSession {
        wayland_display: String,
        niri_socket: String,
    },
    #[serde(rename = "doctor")]
    Doctor,
    #[serde(rename = "models")]
    Models {
        action: ModelAction,
        #[serde(skip_serializing_if = "Option::is_none")]
        from_dir: Option<String>,
    },
    #[serde(rename = "dict")]
    Dict {
        action: DictAction,
        #[serde(skip_serializing_if = "Option::is_none")]
        spoken: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        canonical: Option<String>,
    },
    #[serde(rename = "snippet")]
    Snippet {
        action: SnippetAction,
        #[serde(skip_serializing_if = "Option::is_none")]
        trigger: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
    #[serde(rename = "history")]
    History {
        action: HistoryAction,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
}
macro_rules! wire_enum { ($name:ident { $($variant:ident),+ $(,)? }) => { #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum $name { $($variant),+ } }; }
wire_enum!(CommandMode {
    Draft,
    FromClipboard
});
wire_enum!(ModelAction {
    Verify,
    List,
    Install
});
wire_enum!(DictAction { Add, Remove, List });
wire_enum!(SnippetAction {
    Add,
    Remove,
    Enable,
    Disable,
    List
});
wire_enum!(HistoryAction { List, Purge });
wire_enum!(Mode {
    Ptt,
    Toggle,
    CommandDraft,
    CommandClip
});
wire_enum!(Destination {
    WindowPaste,
    WindowKeys,
    Clipboard,
    None,
    Discarded,
    PartialKeys
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ExitCode {
    Success = 0,
    General = 1,
    InvalidArgs = 2,
    DaemonOffline = 3,
    Busy = 4,
    AlreadyCommitted = 5,
    PartialTypingCancelled = 6,
    PrivacyBlocked = 7,
    ModelVerifyFailed = 8,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum AsrRequest {
    Transcribe { utterance_id: u64, pcm_path: String },
    Cancel { utterance_id: u64 },
    Warmup,
    Unload,
}
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum AsrResponse {
    Ok {
        utterance_id: u64,
        text: String,
        latency_ms: u64,
    },
    Cancelled {
        utterance_id: u64,
    },
    Error {
        utterance_id: u64,
        code: String,
        message: String,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    StateSnapshot {
        state: String,
        mode: Option<Mode>,
        utterance_id: Option<u64>,
        profile: Option<String>,
        app_id: Option<String>,
        sensitive: bool,
        output: String,
    },
    StateChanged {
        state: String,
        mode: Option<Mode>,
        utterance_id: Option<u64>,
        profile: Option<String>,
        app_id: Option<String>,
        sensitive: bool,
        output: String,
    },
    AudioLevel {
        utterance_id: u64,
        rms: f32,
    },
    ChunkProgress {
        utterance_id: u64,
        current_chunk: u32,
        total_chunks: u32,
    },
    TransientNotice {
        code: String,
        utterance_id: Option<u64>,
        duration_ms: Option<u64>,
        output: String,
    },
    TransientCleared {
        code: String,
        utterance_id: u64,
    },
    UtteranceCompleted {
        utterance_id: u64,
        outcome: String,
        destination: Destination,
        fallback_used: bool,
        fallback_reason: Option<String>,
        fallback_chunks: u32,
        total_chunks: u32,
        output: String,
        duration_ms: u64,
    },
}

/// The common response envelope; command-specific fields remain owned by their adapters.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged, deny_unknown_fields)]
pub enum ControlResponse {
    Success {
        ok: bool,
        state: String,
        utterance_id: Option<u64>,
    },
    Error {
        ok: bool,
        code: String,
        exit_code: u8,
        message: String,
    },
}
