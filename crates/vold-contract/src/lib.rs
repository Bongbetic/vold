use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", deny_unknown_fields)]
pub enum ControlRequestWire {
    #[serde(rename = "learn")]
    Learn {},
    #[serde(rename = "learn_undo")]
    LearnUndo {},
    #[serde(rename = "toggle")]
    Toggle {},
    #[serde(rename = "stop")]
    Stop {},
    #[serde(rename = "cancel")]
    Cancel {},
    #[serde(rename = "command")]
    Command { mode: CommandMode },
    #[serde(rename = "status")]
    Status {},
    #[serde(rename = "attach-session")]
    AttachSession {
        wayland_display: String,
        niri_socket: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
    },
    #[serde(rename = "doctor")]
    Doctor {},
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        case_insensitive: Option<bool>,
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
    #[serde(rename = "config_get")]
    ConfigGet {},
    #[serde(rename = "config_set")]
    ConfigSet { config: serde_json::Value },
    #[serde(rename = "outcomes_list")]
    OutcomesList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    #[serde(rename = "telemetry")]
    Telemetry {},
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

macro_rules! protocol_enum { ($name:ident { $($variant:ident),+ $(,)? }) => {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
    pub enum $name { $($variant),+ }
}; }
protocol_enum!(State {
    Idle,
    ListeningPtt,
    ListeningToggle,
    ListeningCmdDraft,
    ListeningCmdClip,
    Transcribing,
    Formatting,
    StagingDispatch,
    TypingInProgress,
    CommandCopied
});
/// Real utterance IDs begin at one. Worker notices use zero so they
/// survive the end of an individual recording without inventing an outcome.
pub const WORKER_NOTICE_ID: u64 = 0;

protocol_enum!(NoticeCode {
    ColdWarmup,
    SpeechPaused,
    CleanupPaused,
    MaxUtteranceWarning,
    Busy
});
protocol_enum!(Outcome {
    PasteDispatched,
    TypedDirectly,
    CommandCopied,
    Cancelled,
    NoSpeech,
    DispatchAbortedClipboardChanged,
    CommandAbortedClipboardChanged,
    CommandEmptyClipboard,
    CommandNonTextClipboard,
    CommandBlockedSensitiveClipboard,
    PrivacyAbortedPostStage,
    TargetLostDiscarded,
    TargetLostAbortedPostStage,
    FocusChangedCopied,
    RecoveryBlockedRichClipboard,
    FocusChangedDiscarded,
    PartialTypingAborted,
    PartialTypingCancelled,
    CommandTimeout,
    CommandInvalidOutput,
    SelectionTooLarge,
    PrivacyBlocked,
    PrivacyNoDirectBackend,
    MicUnavailable,
    DeviceDisconnected,
    TranscriptionFailed,
    CleanupFailed,
    CaptureFailed,
    AsrCrash,
    AsrTimeout,
    CudaUnavailable,
    LlmUnavailable,
    NoTargetWindow
});
wire_enum!(FallbackReason {
    Timeout,
    SentinelError,
    InvalidOutput,
    Truncated,
    LlmUnavailable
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
    Warmup {},
    Unload {},
}
#[derive(PartialEq, Eq, Serialize, Deserialize)]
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

/// Unvalidated event input. Only [`Event`] implements serialization.
/// ```compile_fail
/// fn serializable<T: serde::Serialize>() {}
/// serializable::<vold_contract::EventWire>();
/// ```
#[derive(Clone, PartialEq, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventWire {
    StateSnapshot {
        state: State,
        #[serde(deserialize_with = "required_option")]
        mode: Option<Mode>,
        #[serde(deserialize_with = "required_option")]
        utterance_id: Option<u64>,
        #[serde(deserialize_with = "required_option")]
        profile: Option<String>,
        #[serde(deserialize_with = "required_option")]
        app_id: Option<String>,
        sensitive: bool,
        output: String,
    },
    StateChanged {
        state: State,
        #[serde(deserialize_with = "required_option")]
        mode: Option<Mode>,
        #[serde(deserialize_with = "required_option")]
        utterance_id: Option<u64>,
        #[serde(deserialize_with = "required_option")]
        profile: Option<String>,
        #[serde(deserialize_with = "required_option")]
        app_id: Option<String>,
        sensitive: bool,
        output: String,
    },
    AudioLevel {
        utterance_id: u64,
        rms: f64,
    },
    /// T6 live transcript segment (display-only, §8). Text is stripped to
    /// `""` by `Event::redacted`; empty text is only valid as that
    /// redacted form and is never emitted live by the daemon.
    PartialTranscript {
        utterance_id: u64,
        segment_id: u32,
        text: String,
        final_segment: bool,
    },
    ChunkProgress {
        utterance_id: u64,
        current_chunk: u32,
        total_chunks: u32,
    },
    TransientNotice {
        code: NoticeCode,
        #[serde(deserialize_with = "required_option")]
        utterance_id: Option<u64>,
        #[serde(deserialize_with = "required_option")]
        duration_ms: Option<u64>,
        output: String,
    },
    TransientCleared {
        code: NoticeCode,
        utterance_id: u64,
    },
    UtteranceCompleted {
        #[serde(deserialize_with = "required_option")]
        utterance_id: Option<u64>,
        outcome: Outcome,
        destination: Destination,
        fallback_used: bool,
        #[serde(deserialize_with = "required_option")]
        fallback_reason: Option<FallbackReason>,
        fallback_chunks: u32,
        total_chunks: u32,
        output: String,
        duration_ms: u64,
    },
}

/// The common response envelope; command-specific fields remain owned by their adapters.
/// Raw response data cannot be serialized or deserialized without validation.
/// ```compile_fail
/// fn serializable<T: serde::Serialize>() {}
/// serializable::<vold_contract::ControlResponseWire>();
/// ```
#[derive(Clone, PartialEq, Eq)]
pub enum ControlResponseWire {
    Success {
        ok: bool,
        state: State,
        utterance_id: Option<u64>,
        data: Option<serde_json::Value>,
    },
    Error {
        ok: bool,
        code: String,
        exit_code: u8,
        message: String,
    },
}

// Validated wrappers cannot be constructed without checking the wire invariants.
macro_rules! validated {
    ($name:ident, $wire:ident) => {
        #[derive(Clone, PartialEq)]
        pub struct $name($wire);
        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.0.serialize(serializer)
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::try_from($wire::deserialize(deserializer)?).map_err(serde::de::Error::custom)
            }
        }
        impl TryFrom<$wire> for $name {
            type Error = &'static str;
            fn try_from(value: $wire) -> Result<Self, Self::Error> {
                value.validate()?;
                Ok(Self(value))
            }
        }
        impl From<$name> for $wire {
            fn from(value: $name) -> Self {
                value.0
            }
        }
        impl $name {
            pub fn as_wire(&self) -> &$wire {
                &self.0
            }
        }
    };
}
validated!(ControlRequest, ControlRequestWire);

impl ControlRequestWire {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Models {
                action: ModelAction::Install,
                from_dir: None,
            } => Err("models install requires from_dir"),
            Self::Dict {
                action: DictAction::Add,
                spoken,
                canonical,
                ..
            } if spoken.is_none() || canonical.is_none() => {
                Err("dict add requires spoken and canonical")
            }
            Self::Dict {
                action: DictAction::Remove,
                spoken: None,
                ..
            } => Err("dict remove requires spoken"),
            Self::Snippet {
                action: SnippetAction::Add,
                trigger,
                body,
            } if trigger.is_none() || body.is_none() => {
                Err("snippet add requires trigger and body")
            }
            Self::Snippet {
                action: SnippetAction::Remove | SnippetAction::Enable | SnippetAction::Disable,
                trigger: None,
                ..
            } => Err("snippet action requires trigger"),
            _ => Ok(()),
        }
    }
}
impl ControlResponseWire {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Success { ok: true, .. } => Ok(()),
            Self::Error {
                ok: false,
                code,
                exit_code,
                ..
            } if (1..=8).contains(exit_code) => {
                let expected = match code.as_str() {
                    "BUSY" => Some(4),
                    "ALREADY_COMMITTED" => Some(5),
                    "PARTIAL_TYPING_CANCELLED" => Some(6),
                    "PRIVACY_BLOCKED" | "COMMAND_BLOCKED_SENSITIVE_CLIPBOARD" => Some(7),
                    "MODEL_VERIFY_FAILED" => Some(8),
                    "COMMAND_EMPTY_CLIPBOARD"
                    | "COMMAND_NON_TEXT_CLIPBOARD"
                    | "SELECTION_TOO_LARGE"
                    | "DATA_CONTROL_UNAVAILABLE" => Some(1),
                    _ => None,
                };
                if expected.is_some_and(|value| value != *exit_code)
                    || (expected.is_none() && (4..=8).contains(exit_code))
                {
                    Err("response code and exit code disagree")
                } else {
                    Ok(())
                }
            }
            _ => Err("inconsistent response status or exit code"),
        }
    }
}
impl EventWire {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::StateSnapshot {
                state,
                mode,
                utterance_id,
                profile,
                app_id,
                sensitive,
                ..
            }
            | Self::StateChanged {
                state,
                mode,
                utterance_id,
                profile,
                app_id,
                sensitive,
                ..
            } => {
                if *sensitive && app_id.is_some() {
                    return Err("sensitive event exposes app_id");
                }
                if *state == State::Idle
                    && (mode.is_some()
                        || utterance_id.is_some()
                        || profile.is_some()
                        || app_id.is_some())
                {
                    return Err("IDLE event has active fields");
                }
                Ok(())
            }
            Self::AudioLevel { rms, .. } if !rms.is_finite() => {
                Err("audio level RMS must be finite")
            }
            Self::PartialTranscript {
                text, utterance_id, ..
            } => {
                if *utterance_id == 0 {
                    return Err("partial transcript utterance_id must be nonzero");
                }
                if text.len() > 8192 {
                    return Err("partial transcript segment too large");
                }
                if text.chars().any(|c| c.is_control() && c != ' ') {
                    return Err("partial transcript contains control characters");
                }
                Ok(())
            }
            Self::ChunkProgress {
                current_chunk,
                total_chunks,
                ..
            } if *current_chunk == 0 || *current_chunk > *total_chunks => {
                Err("invalid chunk progress")
            }
            Self::TransientNotice {
                code, duration_ms, ..
            } => {
                let expected = match code {
                    NoticeCode::Busy => Some(1500),
                    NoticeCode::MaxUtteranceWarning => Some(2000),
                    NoticeCode::ColdWarmup => None,
                    NoticeCode::SpeechPaused | NoticeCode::CleanupPaused => Some(5000),
                };
                if *duration_ms != expected {
                    return Err("notice duration mismatch");
                }
                Ok(())
            }
            Self::UtteranceCompleted {
                utterance_id,
                outcome,
                destination,
                duration_ms,
                fallback_used,
                fallback_reason,
                fallback_chunks,
                total_chunks,
                ..
            } => {
                if (utterance_id.is_none() && *outcome != Outcome::NoTargetWindow)
                    || (*outcome == Outcome::NoTargetWindow && utterance_id.is_some())
                {
                    return Err("invalid outcome correlation");
                }
                let (expected_destination, expected_duration) = outcome.presentation();
                if *destination != expected_destination || *duration_ms != expected_duration {
                    return Err("outcome destination or duration mismatch");
                }
                if (*outcome == Outcome::NoTargetWindow || outcome.command_only())
                    && (*fallback_used || *total_chunks != 1)
                {
                    return Err("outcome requires an unchunked summary without fallback");
                }
                if *total_chunks == 0
                    || *fallback_chunks > *total_chunks
                    || *fallback_used != (*fallback_chunks > 0)
                    || fallback_reason.is_some() != *fallback_used
                {
                    return Err("invalid fallback summary");
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

impl Event {
    /// Build a public event, removing application identity from sensitive state events.
    pub fn redacted(mut event: EventWire) -> Result<Self, &'static str> {
        match &mut event {
            EventWire::StateSnapshot {
                app_id,
                sensitive: true,
                ..
            }
            | EventWire::StateChanged {
                app_id,
                sensitive: true,
                ..
            } => *app_id = None,
            EventWire::PartialTranscript { text, .. } => {
                // §8: redacted form (logging/replay/persistence) never
                // carries live text.
                text.clear();
            }
            _ => {}
        }
        Self::try_from(event)
    }
}

/// The only serializable public event representation. Raw input cannot be encoded.
#[derive(Clone, PartialEq)]
pub struct Event(EventWire);
impl TryFrom<EventWire> for Event {
    type Error = &'static str;
    fn try_from(value: EventWire) -> Result<Self, Self::Error> {
        value.validate()?;
        Ok(Self(value))
    }
}
impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_from(EventWire::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}
impl Event {
    pub fn as_wire(&self) -> &EventWire {
        &self.0
    }
}
impl Serialize for Event {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        macro_rules! fields { ($event:expr, $($field:ident),* $(,)?) => {{
            map.serialize_entry("event", $event)?;
            $(map.serialize_entry(stringify!($field), $field)?;)*
        }}; }
        match &self.0 {
            EventWire::StateSnapshot {
                state,
                mode,
                utterance_id,
                profile,
                app_id,
                sensitive,
                output,
            } => fields!(
                "state_snapshot",
                state,
                mode,
                utterance_id,
                profile,
                app_id,
                sensitive,
                output
            ),
            EventWire::StateChanged {
                state,
                mode,
                utterance_id,
                profile,
                app_id,
                sensitive,
                output,
            } => fields!(
                "state_changed",
                state,
                mode,
                utterance_id,
                profile,
                app_id,
                sensitive,
                output
            ),
            EventWire::AudioLevel { utterance_id, rms } => {
                fields!("audio_level", utterance_id, rms)
            }
            EventWire::PartialTranscript {
                utterance_id,
                segment_id,
                text,
                final_segment,
            } => fields!(
                "partial_transcript",
                utterance_id,
                segment_id,
                text,
                final_segment
            ),
            EventWire::ChunkProgress {
                utterance_id,
                current_chunk,
                total_chunks,
            } => fields!("chunk_progress", utterance_id, current_chunk, total_chunks),
            EventWire::TransientNotice {
                code,
                utterance_id,
                duration_ms,
                output,
            } => fields!("transient_notice", code, utterance_id, duration_ms, output),
            EventWire::TransientCleared { code, utterance_id } => {
                fields!("transient_cleared", code, utterance_id)
            }
            EventWire::UtteranceCompleted {
                utterance_id,
                outcome,
                destination,
                fallback_used,
                fallback_reason,
                fallback_chunks,
                total_chunks,
                output,
                duration_ms,
            } => fields!(
                "utterance_completed",
                utterance_id,
                outcome,
                destination,
                fallback_used,
                fallback_reason,
                fallback_chunks,
                total_chunks,
                output,
                duration_ms
            ),
        }
        map.end()
    }
}

/// Validated response codec; the optional ID must be explicitly present on the wire.
#[derive(Clone, PartialEq, Eq)]
pub struct ControlResponse(ControlResponseWire);
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum ResponseCodec {
    Success {
        ok: bool,
        state: State,
        #[serde(deserialize_with = "required_option")]
        utterance_id: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<serde_json::Value>,
    },
    Error {
        ok: bool,
        code: String,
        exit_code: u8,
        message: String,
    },
}
impl From<ControlResponseWire> for ResponseCodec {
    fn from(wire: ControlResponseWire) -> Self {
        match wire {
            ControlResponseWire::Success {
                ok,
                state,
                utterance_id,
                data,
            } => Self::Success {
                ok,
                state,
                utterance_id,
                data,
            },
            ControlResponseWire::Error {
                ok,
                code,
                exit_code,
                message,
            } => Self::Error {
                ok,
                code,
                exit_code,
                message,
            },
        }
    }
}
impl From<ResponseCodec> for ControlResponseWire {
    fn from(wire: ResponseCodec) -> Self {
        match wire {
            ResponseCodec::Success {
                ok,
                state,
                utterance_id,
                data,
            } => Self::Success {
                ok,
                state,
                utterance_id,
                data,
            },
            ResponseCodec::Error {
                ok,
                code,
                exit_code,
                message,
            } => Self::Error {
                ok,
                code,
                exit_code,
                message,
            },
        }
    }
}
impl TryFrom<ControlResponseWire> for ControlResponse {
    type Error = &'static str;
    fn try_from(value: ControlResponseWire) -> Result<Self, Self::Error> {
        value.validate()?;
        Ok(Self(value))
    }
}
impl ControlResponse {
    pub fn as_wire(&self) -> &ControlResponseWire {
        &self.0
    }
}
impl Serialize for ControlResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ResponseCodec::from(self.0.clone()).serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for ControlResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::try_from(ControlResponseWire::from(ResponseCodec::deserialize(
            deserializer,
        )?))
        .map_err(serde::de::Error::custom)
    }
}

impl Outcome {
    fn command_only(self) -> bool {
        matches!(
            self,
            Self::CommandCopied
                | Self::CommandAbortedClipboardChanged
                | Self::CommandEmptyClipboard
                | Self::CommandNonTextClipboard
                | Self::CommandBlockedSensitiveClipboard
                | Self::CommandTimeout
                | Self::CommandInvalidOutput
                | Self::SelectionTooLarge
                | Self::PrivacyBlocked
                | Self::LlmUnavailable
        )
    }
    /// Section 5 destination and display duration, not utterance elapsed time.
    pub fn presentation(self) -> (Destination, u64) {
        use Destination::*;
        use Outcome::*;
        match self {
            PasteDispatched => (WindowPaste, 1200),
            TypedDirectly => (WindowKeys, 1200),
            CommandCopied => (Clipboard, 2500),
            FocusChangedCopied => (Clipboard, 3500),
            Cancelled => (Discarded, 1500),
            NoSpeech => (None, 1500),
            DispatchAbortedClipboardChanged => (Discarded, 3500),
            CommandAbortedClipboardChanged => (Discarded, 4000),
            CommandEmptyClipboard | CommandNonTextClipboard => (None, 3000),
            CommandBlockedSensitiveClipboard | PrivacyBlocked => (None, 3500),
            PrivacyAbortedPostStage
            | TargetLostDiscarded
            | TargetLostAbortedPostStage
            | RecoveryBlockedRichClipboard
            | FocusChangedDiscarded
            | PrivacyNoDirectBackend
            | TranscriptionFailed
            | CleanupFailed
            | CaptureFailed
            | AsrCrash
            | AsrTimeout => (Discarded, 4000),
            PartialTypingAborted => (PartialKeys, 4500),
            PartialTypingCancelled => (PartialKeys, 3500),
            CommandTimeout | CommandInvalidOutput | LlmUnavailable => (None, 4500),
            SelectionTooLarge => (None, 4000),
            MicUnavailable => (None, 3500),
            DeviceDisconnected => (Discarded, 3500),
            CudaUnavailable => (Discarded, 4500),
            NoTargetWindow => (None, 3000),
        }
    }
}

wire_enum!(DataControlProtocol {
    ExtDataControlV1,
    ZwlrDataControlV1,
});
wire_enum!(LayerInteractivity {
    None,
    OnDemand,
    Exclusive,
});
wire_enum!(GatePhase {
    Trigger,
    PreStaging,
    PrePaste,
    PerChunk,
});
wire_enum!(ClipboardAction {
    None,
    RestorePrevious,
    ClearOrRestorePrevious,
    RepublishRecovery,
    EmitPasteAndPendingRestore,
});

/// Snapshot of gate inputs evaluated simultaneously at the Pre-Paste Gate (`REQ-INJ-05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrePasteInput {
    pub ownership_lost: bool,
    pub cancel_requested: bool,
    pub target_lost: bool,
    pub sensitive: bool,
    pub focus_invalidated: bool,
}

/// Single deterministic outcome of the Pre-Paste Gate (`REQ-INJ-05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrePasteDecision {
    pub action: ClipboardAction,
    pub outcome: Outcome,
    pub emit_paste_keystroke: bool,
}

/// Resolve competing conditions at the Pre-Paste Gate in strict SRS `REQ-INJ-05` order.
pub fn resolve_pre_paste_gate(input: PrePasteInput) -> PrePasteDecision {
    if input.ownership_lost {
        let outcome = if input.cancel_requested {
            Outcome::Cancelled
        } else if input.target_lost {
            Outcome::TargetLostAbortedPostStage
        } else if input.sensitive {
            Outcome::PrivacyAbortedPostStage
        } else {
            Outcome::DispatchAbortedClipboardChanged
        };
        return PrePasteDecision {
            action: ClipboardAction::None,
            outcome,
            emit_paste_keystroke: false,
        };
    }
    if input.cancel_requested {
        return PrePasteDecision {
            action: ClipboardAction::RestorePrevious,
            outcome: Outcome::Cancelled,
            emit_paste_keystroke: false,
        };
    }
    if input.sensitive {
        let outcome = if input.target_lost {
            Outcome::TargetLostAbortedPostStage
        } else {
            Outcome::PrivacyAbortedPostStage
        };
        return PrePasteDecision {
            action: ClipboardAction::ClearOrRestorePrevious,
            outcome,
            emit_paste_keystroke: false,
        };
    }
    if input.focus_invalidated {
        return PrePasteDecision {
            action: ClipboardAction::RepublishRecovery,
            outcome: Outcome::FocusChangedCopied,
            emit_paste_keystroke: false,
        };
    }
    PrePasteDecision {
        action: ClipboardAction::EmitPasteAndPendingRestore,
        outcome: Outcome::PasteDispatched,
        emit_paste_keystroke: true,
    }
}

/// Canonical synthetic replay fixtures for M2 contracts and SRS §8 wire payloads.
pub mod fixtures {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PrePasteCase {
        pub name: &'static str,
        pub input: PrePasteInput,
        pub expected: PrePasteDecision,
    }

    pub fn pre_paste_precedence_cases() -> Vec<PrePasteCase> {
        vec![
            PrePasteCase {
                name: "row1_ownership_lost_with_cancel",
                input: PrePasteInput {
                    ownership_lost: true,
                    cancel_requested: true,
                    target_lost: true,
                    sensitive: true,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::None,
                    outcome: Outcome::Cancelled,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row1_ownership_lost_with_target_lost",
                input: PrePasteInput {
                    ownership_lost: true,
                    cancel_requested: false,
                    target_lost: true,
                    sensitive: true,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::None,
                    outcome: Outcome::TargetLostAbortedPostStage,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row1_ownership_lost_with_sensitive",
                input: PrePasteInput {
                    ownership_lost: true,
                    cancel_requested: false,
                    target_lost: false,
                    sensitive: true,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::None,
                    outcome: Outcome::PrivacyAbortedPostStage,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row1_ownership_lost_with_focus_drift",
                input: PrePasteInput {
                    ownership_lost: true,
                    cancel_requested: false,
                    target_lost: false,
                    sensitive: false,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::None,
                    outcome: Outcome::DispatchAbortedClipboardChanged,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row1_ownership_lost_only",
                input: PrePasteInput {
                    ownership_lost: true,
                    cancel_requested: false,
                    target_lost: false,
                    sensitive: false,
                    focus_invalidated: false,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::None,
                    outcome: Outcome::DispatchAbortedClipboardChanged,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row2_owned_cancel_beats_sensitive_and_focus",
                input: PrePasteInput {
                    ownership_lost: false,
                    cancel_requested: true,
                    target_lost: true,
                    sensitive: true,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::RestorePrevious,
                    outcome: Outcome::Cancelled,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row3_owned_target_lost_sensitive",
                input: PrePasteInput {
                    ownership_lost: false,
                    cancel_requested: false,
                    target_lost: true,
                    sensitive: true,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::ClearOrRestorePrevious,
                    outcome: Outcome::TargetLostAbortedPostStage,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row3_owned_privacy_sensitive",
                input: PrePasteInput {
                    ownership_lost: false,
                    cancel_requested: false,
                    target_lost: false,
                    sensitive: true,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::ClearOrRestorePrevious,
                    outcome: Outcome::PrivacyAbortedPostStage,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row4_owned_focus_invalidated",
                input: PrePasteInput {
                    ownership_lost: false,
                    cancel_requested: false,
                    target_lost: false,
                    sensitive: false,
                    focus_invalidated: true,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::RepublishRecovery,
                    outcome: Outcome::FocusChangedCopied,
                    emit_paste_keystroke: false,
                },
            },
            PrePasteCase {
                name: "row5_clear_dispatch",
                input: PrePasteInput {
                    ownership_lost: false,
                    cancel_requested: false,
                    target_lost: false,
                    sensitive: false,
                    focus_invalidated: false,
                },
                expected: PrePasteDecision {
                    action: ClipboardAction::EmitPasteAndPendingRestore,
                    outcome: Outcome::PasteDispatched,
                    emit_paste_keystroke: true,
                },
            },
        ]
    }

    pub fn srs_section8_control_requests() -> &'static [&'static str] {
        &[
            r#"{"cmd":"toggle"}"#,
            r#"{"cmd":"stop"}"#,
            r#"{"cmd":"cancel"}"#,
            r#"{"cmd":"command","mode":"draft"}"#,
            r#"{"cmd":"command","mode":"from_clipboard"}"#,
            r#"{"cmd":"status"}"#,
            r#"{"cmd":"attach-session","wayland_display":"wayland-1","niri_socket":"/run/user/1000/niri.sock"}"#,
            r#"{"cmd":"doctor"}"#,
            r#"{"cmd":"models","action":"verify"}"#,
            r#"{"cmd":"models","action":"list"}"#,
            r#"{"cmd":"models","action":"install","from_dir":"/tmp/models"}"#,
            r#"{"cmd":"dict","action":"add","spoken":"cafe","canonical":"café"}"#,
            r#"{"cmd":"dict","action":"remove","spoken":"cafe"}"#,
            r#"{"cmd":"dict","action":"list"}"#,
            r#"{"cmd":"snippet","action":"add","trigger":"bug","body":"Steps:"}"#,
            r#"{"cmd":"snippet","action":"remove","trigger":"bug"}"#,
            r#"{"cmd":"snippet","action":"enable","trigger":"bug"}"#,
            r#"{"cmd":"snippet","action":"disable","trigger":"bug"}"#,
            r#"{"cmd":"snippet","action":"list"}"#,
            r#"{"cmd":"history","action":"list","limit":20}"#,
            r#"{"cmd":"history","action":"purge"}"#,
        ]
    }

    pub fn srs_section8_control_responses() -> &'static [&'static str] {
        &[
            r#"{"ok":true,"state":"LISTENING_TOGGLE","utterance_id":42}"#,
            r#"{"ok":false,"code":"BUSY","exit_code":4,"message":"Utterance 42 active"}"#,
            r#"{"ok":false,"code":"DATA_CONTROL_UNAVAILABLE","exit_code":1,"message":"Missing data-control"}"#,
        ]
    }

    pub fn srs_section8_events() -> &'static [&'static str] {
        &[
            r#"{"event":"state_snapshot","state":"LISTENING_PTT","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":false,"output":"eDP-1"}"#,
            r#"{"event":"state_changed","state":"FORMATTING","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":false,"output":"eDP-1"}"#,
            r#"{"event":"audio_level","utterance_id":42,"rms":0.42}"#,
            r#"{"event":"chunk_progress","utterance_id":42,"current_chunk":2,"total_chunks":3}"#,
            r#"{"event":"transient_notice","code":"BUSY","utterance_id":42,"duration_ms":1500,"output":"eDP-1"}"#,
            r#"{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":42,"duration_ms":null,"output":"eDP-1"}"#,
            r#"{"event":"transient_cleared","code":"COLD_WARMUP","utterance_id":42}"#,
            r#"{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":"timeout","fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":3500}"#,
        ]
    }
}
