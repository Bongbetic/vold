//! Utterance state owner and dispatch-policy contracts (`REQ-CTX`, `REQ-PRV`, `REQ-INJ-05`).
pub mod engine;
pub mod rules;

use crate::cleanup::Profile;
use crate::delivery::{ClipboardClass, PasteShortcut};
use crate::session::SessionSnapshot;
pub use engine::{
    ChunkGateDecision, CommandClipboardProbe, PolicyEngine, PolicyError, PreStagingContext,
};
pub use rules::{
    has_ambiguous_layer_for_window, is_ignored_layer, is_password_prompt_namespace,
    is_sensitive_window, is_terminal_app, resolve_allowlisted_popup, select_profile,
    CompiledPolicyRules,
};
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

impl PolicyConfig {
    /// Reference defaults matching SRS v3.6 §8.5 verbatim.
    pub fn reference_default() -> Self {
        let s = |v: &str| v.to_string();
        Self {
            restorable_mimes: vec![
                s("text/plain;charset=utf-8"),
                s("text/plain"),
                s("UTF8_STRING"),
                s("text/html"),
            ],
            ignorable_mimes: vec![
                s("TARGETS"),
                s("TIMESTAMP"),
                s("MULTIPLE"),
                s("SAVE_TARGETS"),
                s("STRING"),
                s("TEXT"),
                s("COMPOUND_TEXT"),
                s("chromium/x-web-custom-data"),
                s("chromium/x-renderer-taint"),
                s("application/x-moz-*"),
                s("text/_moz_htmlcontext"),
                s("text/_moz_htmlinfo"),
            ],
            max_clipboard_snapshot_bytes: 1_048_576,
            allow_rich_clipboard_overwrite: false,
            terminal_app_ids: vec![
                s("foot"),
                s("Alacritty"),
                s("kitty"),
                s("org.wezfurlong.wezterm"),
            ],
            blacklist_app_ids: vec![
                s("org.keepassxc.KeePassXC"),
                s("bitwarden"),
                s("1Password"),
                s("gcr-prompter"),
                s("pinentry-gtk"),
                s("pinentry-qt"),
                s("polkit-gnome-authentication-agent-1"),
            ],
            blacklist_title_regex: vec![s(
                "(?i)(password|passphrase|pinentry|otp|2fa|private key|secret)",
            )],
            secret_clipboard_mimes: vec![s("x-kde-passwordManagerHint")],
            layer_allow_namespaces: Vec::new(),
            layer_ignore_namespaces: Vec::new(),
            layer_poll_interval_ms: 50,
            profiles: vec![
                ProfileRule {
                    profile: Profile::Code,
                    match_app_ids: vec![
                        s("foot"),
                        s("Alacritty"),
                        s("kitty"),
                        s("org.wezfurlong.wezterm"),
                        s("code-oss"),
                        s("VSCodium"),
                        s("dev.zed.Zed"),
                    ],
                    title_scope_app_ids: vec![s("firefox"), s("chromium")],
                    match_title_regex: vec![s("GitHub|GitLab|Codeberg")],
                },
                ProfileRule {
                    profile: Profile::Prompt,
                    match_app_ids: Vec::new(),
                    title_scope_app_ids: vec![s("firefox"), s("chromium")],
                    match_title_regex: vec![s("Claude|ChatGPT|Gemini|Perplexity")],
                },
                ProfileRule {
                    profile: Profile::Document,
                    match_app_ids: vec![s("obsidian"), s("libreoffice-writer")],
                    title_scope_app_ids: Vec::new(),
                    match_title_regex: Vec::new(),
                },
                ProfileRule {
                    profile: Profile::Default,
                    match_app_ids: Vec::new(),
                    title_scope_app_ids: Vec::new(),
                    match_title_regex: Vec::new(),
                },
            ],
            strategy: InjectionStrategy::ClipboardPaste,
            history_enabled: false,
        }
    }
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
