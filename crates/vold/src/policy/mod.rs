//! Utterance state owner and dispatch-policy contracts (`REQ-CTX`, `REQ-PRV`, `REQ-INJ-05`).
use crate::cleanup::Profile;
use crate::delivery::{ClipboardClass, PasteShortcut};
use crate::session::SessionSnapshot;
pub use vold_contract::{resolve_pre_paste_gate, PrePasteDecision, PrePasteInput};
use vold_contract::{Mode, Outcome, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InjectionStrategy {
    ClipboardPaste,
    DirectType,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileRule {
    pub profile: Profile,
    pub match_app_ids: Vec<String>,
    pub title_scope_app_ids: Vec<String>,
    pub match_title_regex: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyConfig {
    pub restorable_mimes: Vec<String>,
    pub ignorable_mimes: Vec<String>,
    pub max_clipboard_snapshot_bytes: usize,
    pub allow_rich_clipboard_overwrite: bool,
    pub terminal_app_ids: Vec<String>,
    pub blacklist_app_ids: Vec<String>,
    pub blacklist_title_regex: Vec<String>,
    pub secret_clipboard_mimes: Vec<String>,
    pub layer_allow_namespaces: Vec<String>,
    pub layer_ignore_namespaces: Vec<String>,
    pub layer_poll_interval_ms: u64,
    pub profiles: Vec<ProfileRule>,
    pub strategy: InjectionStrategy,
    pub history_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetDestination {
    Window {
        window_id: u64,
        app_id: String,
        output: String,
        is_terminal: bool,
        matched_code_title_regex: Option<String>,
    },
    AllowlistedPopup {
        namespace: String,
        output: String,
    },
    ClipboardOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UtteranceLatches {
    pub focus_invalidated: bool,
    pub sensitive: bool,
    pub target_lost: bool,
    pub cancel_requested: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthorizedEffect {
    StartCapture {
        utterance_id: u64,
        mode: Mode,
        profile: Profile,
        destination: TargetDestination,
        sensitive: bool,
    },
    StageAndPaste {
        utterance_id: u64,
        shortcut: PasteShortcut,
    },
    DirectType {
        utterance_id: u64,
        flatten_newlines: bool,
    },
    CopyRecovery {
        utterance_id: u64,
    },
    RestoreClipboard {
        utterance_id: u64,
    },
    AbortNoSideEffects {
        utterance_id: u64,
        outcome: Outcome,
    },
    RejectTrigger {
        outcome: Outcome,
        exit_code: u8,
    },
    CommandCopy {
        utterance_id: u64,
    },
}

pub trait UtterancePolicy {
    fn state(&self) -> State;
    fn evaluate_trigger(&mut self, mode: Mode, snapshot: &SessionSnapshot) -> AuthorizedEffect;
    fn evaluate_pre_staging(&mut self, clipboard_class: ClipboardClass) -> AuthorizedEffect;
    fn evaluate_pre_paste(&mut self, input: PrePasteInput) -> PrePasteDecision {
        resolve_pre_paste_gate(input)
    }
}
