//! Single-owner utterance state machine and dispatch policy (`REQ-CAP`, `REQ-CTX`, `REQ-PRV`, `REQ-INJ-05`).
use super::rules::{
    compiled_is_password_prompt, has_ambiguous_layer_for_window, is_sensitive_window,
    is_terminal_app, resolve_allowlisted_popup, select_profile, CompiledPolicyRules,
};
use super::{
    AuthorizedEffect, InjectionStrategy, PolicyConfig, TargetDestination, UtteranceLatches,
    UtterancePolicy,
};
use crate::cleanup::Profile;
use crate::delivery::{ClipboardClass, PasteShortcut};
use crate::session::SessionSnapshot;
use std::fmt;
use vold_contract::{
    resolve_pre_paste_gate, ClipboardAction, ExitCode, Mode, Outcome, PrePasteDecision,
    PrePasteInput, State,
};

#[derive(Clone, PartialEq, Eq)]
pub enum PolicyError {
    InvalidRegex(String),
}

impl fmt::Debug for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRegex(msg) => f.debug_tuple("InvalidRegex").field(msg).finish(),
        }
    }
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRegex(msg) => write!(f, "invalid policy regex: {msg}"),
        }
    }
}

impl std::error::Error for PolicyError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandClipboardProbe {
    Ready {
        text_tokens: usize,
        max_tokens: usize,
    },
    Empty,
    NonText,
    Sensitive,
    TooLarge,
}

#[derive(Clone, Debug)]
pub struct PreStagingContext {
    pub clipboard_class: ClipboardClass,
    pub direct_type_available: bool,
    pub text_has_newlines: bool,
    pub live_snapshot: Option<SessionSnapshot>,
    pub command_clipboard_changed: bool,
}

impl PreStagingContext {
    pub fn simple(clipboard_class: ClipboardClass) -> Self {
        Self {
            clipboard_class,
            direct_type_available: true,
            text_has_newlines: false,
            live_snapshot: None,
            command_clipboard_changed: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkGateDecision {
    Continue,
    Abort { outcome: Outcome, exit_code: u8 },
}

#[derive(Clone, Debug)]
struct ActiveUtterance {
    id: u64,
    mode: Mode,
    profile: Profile,
    destination: TargetDestination,
    latches: UtteranceLatches,
    chunks_typed: usize,
}

pub struct PolicyEngine {
    config: PolicyConfig,
    compiled: CompiledPolicyRules,
    state: State,
    next_utterance_id: u64,
    active: Option<ActiveUtterance>,
    pending_restore: bool,
}

impl PolicyEngine {
    pub fn new(config: PolicyConfig) -> Result<Self, PolicyError> {
        let compiled = CompiledPolicyRules::compile(&config)?;
        Ok(Self {
            config,
            compiled,
            state: State::Idle,
            next_utterance_id: 1,
            active: None,
            pending_restore: false,
        })
    }

    pub fn config(&self) -> &PolicyConfig {
        &self.config
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn active_utterance_id(&self) -> Option<u64> {
        self.active.as_ref().map(|a| a.id)
    }

    pub fn active_mode(&self) -> Option<Mode> {
        self.active.as_ref().map(|a| a.mode)
    }

    pub fn active_profile(&self) -> Option<Profile> {
        self.active.as_ref().map(|a| a.profile)
    }

    pub fn active_destination(&self) -> Option<&TargetDestination> {
        self.active.as_ref().map(|a| &a.destination)
    }

    pub fn latches(&self) -> Option<UtteranceLatches> {
        self.active.as_ref().map(|a| a.latches)
    }

    pub fn set_pending_restore(&mut self, pending: bool) {
        self.pending_restore = pending;
    }

    pub fn is_pending_restore(&self) -> bool {
        self.pending_restore
    }

    /// SRS §4.1: only `command --from-clipboard` must await/flush `pending_restore` before reading.
    pub fn needs_pending_restore_flush(mode: Mode) -> bool {
        mode == Mode::CommandClip
    }

    fn alloc_utterance_id(&mut self) -> u64 {
        let id = self.next_utterance_id;
        self.next_utterance_id = self.next_utterance_id.saturating_add(1);
        id
    }

    fn listening_state(mode: Mode) -> State {
        match mode {
            Mode::Ptt => State::ListeningPtt,
            Mode::Toggle => State::ListeningToggle,
            Mode::CommandDraft => State::ListeningCmdDraft,
            Mode::CommandClip => State::ListeningCmdClip,
        }
    }

    fn reset_to_idle(&mut self) {
        self.state = State::Idle;
        self.active = None;
    }

    /// Abort the specified active utterance and return the state machine to `Idle`.
    pub fn abort_active(&mut self, utterance_id: u64) -> bool {
        if self.active.as_ref().is_some_and(|a| a.id == utterance_id) {
            self.reset_to_idle();
            true
        } else {
            false
        }
    }

    /// Trigger handler for `command --from-clipboard` including pre-recording clipboard guards (`REQ-CMD-02`).
    pub fn evaluate_trigger_for_command_clip(
        &mut self,
        snapshot: &SessionSnapshot,
        probe: CommandClipboardProbe,
    ) -> AuthorizedEffect {
        let _ = snapshot;
        if self.state == State::CommandCopied {
            self.reset_to_idle();
        }
        if self.state != State::Idle {
            return AuthorizedEffect::RejectTrigger {
                outcome: Outcome::Cancelled,
                exit_code: ExitCode::Busy as u8,
            };
        }
        match probe {
            CommandClipboardProbe::Empty => {
                return AuthorizedEffect::RejectTrigger {
                    outcome: Outcome::CommandEmptyClipboard,
                    exit_code: ExitCode::General as u8,
                };
            }
            CommandClipboardProbe::NonText => {
                return AuthorizedEffect::RejectTrigger {
                    outcome: Outcome::CommandNonTextClipboard,
                    exit_code: ExitCode::General as u8,
                };
            }
            CommandClipboardProbe::Sensitive => {
                return AuthorizedEffect::RejectTrigger {
                    outcome: Outcome::CommandBlockedSensitiveClipboard,
                    exit_code: ExitCode::PrivacyBlocked as u8,
                };
            }
            CommandClipboardProbe::TooLarge => {
                return AuthorizedEffect::RejectTrigger {
                    outcome: Outcome::SelectionTooLarge,
                    exit_code: ExitCode::General as u8,
                };
            }
            CommandClipboardProbe::Ready {
                text_tokens,
                max_tokens,
            } if text_tokens > max_tokens => {
                return AuthorizedEffect::RejectTrigger {
                    outcome: Outcome::SelectionTooLarge,
                    exit_code: ExitCode::General as u8,
                };
            }
            CommandClipboardProbe::Ready { .. } => {}
        }

        // Caller awaits/flushes pending restore before probing; clear flag on acceptance.
        self.pending_restore = false;
        let id = self.alloc_utterance_id();
        let destination = TargetDestination::ClipboardOnly;
        self.active = Some(ActiveUtterance {
            id,
            mode: Mode::CommandClip,
            profile: Profile::Default,
            destination: destination.clone(),
            latches: UtteranceLatches::default(),
            chunks_typed: 0,
        });
        self.state = State::ListeningCmdClip;
        AuthorizedEffect::StartCapture {
            utterance_id: id,
            mode: Mode::CommandClip,
            profile: Profile::Default,
            destination,
            sensitive: false,
        }
    }

    /// SRS §4.1 toggle handler: starts toggle recording in `Idle`/`CommandCopied`, stops in `ListeningToggle`, else `BUSY`.
    pub fn handle_toggle(
        &mut self,
        snapshot: &SessionSnapshot,
    ) -> Result<AuthorizedEffect, (u64, State)> {
        if self.state == State::ListeningToggle {
            let id = self.active.as_ref().expect("active utterance").id;
            self.state = State::Transcribing;
            return Err((id, State::Transcribing));
        }
        Ok(self.evaluate_trigger(Mode::Toggle, snapshot))
    }

    /// SRS §4.1 PTT release: only transitions `ListeningPtt` -> `Transcribing`.
    pub fn handle_ptt_release(&mut self) -> Option<u64> {
        if self.state != State::ListeningPtt {
            return None;
        }
        let id = self.active.as_ref()?.id;
        self.state = State::Transcribing;
        Some(id)
    }

    /// SRS §4.1 `stop` command or `max_utterance_sec` auto-submit from any listening state.
    pub fn handle_stop(&mut self) -> Option<u64> {
        match self.state {
            State::ListeningPtt
            | State::ListeningToggle
            | State::ListeningCmdDraft
            | State::ListeningCmdClip => {
                let id = self.active.as_ref()?.id;
                self.state = State::Transcribing;
                Some(id)
            }
            _ => None,
        }
    }

    pub fn handle_max_utterance_timeout(&mut self) -> Option<u64> {
        self.handle_stop()
    }

    /// SRS §4.1 `cancel` transition returning `(new_state, optional_effect, exit_code)`.
    pub fn handle_cancel(&mut self) -> (State, Option<AuthorizedEffect>, u8) {
        match self.state {
            State::Idle => (State::Idle, None, ExitCode::Success as u8),
            State::CommandCopied => (State::CommandCopied, None, ExitCode::AlreadyCommitted as u8),
            State::ListeningPtt
            | State::ListeningToggle
            | State::ListeningCmdDraft
            | State::ListeningCmdClip
            | State::Transcribing
            | State::Formatting => {
                let id = self.active.as_ref().map(|a| a.id).unwrap_or(0);
                if let Some(active) = self.active.as_mut() {
                    active.latches.cancel_requested = true;
                }
                self.reset_to_idle();
                (
                    State::Idle,
                    Some(AuthorizedEffect::AbortNoSideEffects {
                        utterance_id: id,
                        outcome: Outcome::Cancelled,
                    }),
                    ExitCode::Success as u8,
                )
            }
            State::StagingDispatch => {
                if let Some(active) = self.active.as_mut() {
                    active.latches.cancel_requested = true;
                }
                (State::StagingDispatch, None, ExitCode::Success as u8)
            }
            State::TypingInProgress => {
                let chunks_typed = self.active.as_ref().map(|a| a.chunks_typed).unwrap_or(0);
                if let Some(active) = self.active.as_mut() {
                    active.latches.cancel_requested = true;
                }
                let exit = if chunks_typed > 0 {
                    ExitCode::PartialTypingCancelled as u8
                } else {
                    ExitCode::Success as u8
                };
                (State::TypingInProgress, None, exit)
            }
        }
    }

    /// Handle active PTT device disconnect (only aborts `ListeningPtt`).
    pub fn handle_ptt_disconnected(&mut self) -> Option<AuthorizedEffect> {
        if self.state != State::ListeningPtt {
            return None;
        }
        let id = self.active.as_ref()?.id;
        self.reset_to_idle();
        Some(AuthorizedEffect::AbortNoSideEffects {
            utterance_id: id,
            outcome: Outcome::DeviceDisconnected,
        })
    }

    /// Handle wake-from-suspend (`REQ-OPS-05`): only aborts `ListeningPtt`; toggle/command stay active.
    pub fn handle_wake_from_suspend(&mut self) -> Option<AuthorizedEffect> {
        self.handle_ptt_disconnected()
    }

    pub fn begin_formatting(&mut self, utterance_id: u64) -> bool {
        if self.state == State::Transcribing
            && self.active.as_ref().is_some_and(|a| a.id == utterance_id)
        {
            self.state = State::Formatting;
            true
        } else {
            false
        }
    }

    pub fn acknowledge_command_copied_dismissed(&mut self) {
        if self.state == State::CommandCopied {
            self.reset_to_idle();
        }
    }

    /// Apply a live or cached session snapshot and irreversibly latch focus/privacy/target-loss flags.
    pub fn on_session_update(&mut self, snapshot: &SessionSnapshot) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        match &active.destination {
            TargetDestination::Window { window_id, .. } => {
                if snapshot.focused_window.as_ref().map(|w| w.id) != Some(*window_id) {
                    active.latches.focus_invalidated = true;
                }
                if let Some(win) = &snapshot.focused_window {
                    if is_sensitive_window(&self.config, &self.compiled, win) {
                        active.latches.sensitive = true;
                    }
                }
                if has_ambiguous_layer_for_window(&self.config, snapshot) {
                    active.latches.target_lost = true;
                    active.latches.sensitive = true;
                }
            }
            TargetDestination::AllowlistedPopup { namespace, .. } => {
                let still_focused = snapshot.focused_window.is_none()
                    && snapshot
                        .focused_layer
                        .as_ref()
                        .is_some_and(|l| l.namespace == *namespace);
                if !still_focused || compiled_is_password_prompt(&self.compiled, namespace) {
                    active.latches.target_lost = true;
                    active.latches.sensitive = true;
                    active.latches.focus_invalidated = true;
                } else {
                    for other in &snapshot.mapped_layers {
                        if other.namespace == *namespace {
                            continue;
                        }
                        if super::rules::is_ignored_layer(&self.config, &other.namespace) {
                            continue;
                        }
                        if !matches!(other.interactivity, vold_contract::LayerInteractivity::None) {
                            active.latches.target_lost = true;
                            active.latches.sensitive = true;
                            active.latches.focus_invalidated = true;
                            break;
                        }
                    }
                }
            }
            TargetDestination::ClipboardOnly => {}
        }
    }

    pub fn evaluate_pre_staging_with_context(
        &mut self,
        ctx: &PreStagingContext,
    ) -> AuthorizedEffect {
        if let Some(live) = &ctx.live_snapshot {
            self.on_session_update(live);
        }
        let Some(active) = self.active.clone() else {
            return AuthorizedEffect::RejectTrigger {
                outcome: Outcome::NoTargetWindow,
                exit_code: ExitCode::General as u8,
            };
        };

        if active.latches.cancel_requested {
            self.reset_to_idle();
            return AuthorizedEffect::AbortNoSideEffects {
                utterance_id: active.id,
                outcome: Outcome::Cancelled,
            };
        }
        if active.latches.target_lost {
            self.reset_to_idle();
            return AuthorizedEffect::AbortNoSideEffects {
                utterance_id: active.id,
                outcome: Outcome::TargetLostDiscarded,
            };
        }

        // Command Mode paths (`REQ-CMD-01..04`).
        if active.mode == Mode::CommandClip {
            if ctx.command_clipboard_changed {
                self.reset_to_idle();
                return AuthorizedEffect::AbortNoSideEffects {
                    utterance_id: active.id,
                    outcome: Outcome::CommandAbortedClipboardChanged,
                };
            }
            self.state = State::CommandCopied;
            return AuthorizedEffect::CommandCopy {
                utterance_id: active.id,
            };
        }
        if active.mode == Mode::CommandDraft && active.latches.sensitive {
            self.reset_to_idle();
            return AuthorizedEffect::AbortNoSideEffects {
                utterance_id: active.id,
                outcome: Outcome::PrivacyBlocked,
            };
        }

        let (is_terminal, matched_code_title_regex) = match &active.destination {
            TargetDestination::Window {
                is_terminal,
                matched_code_title_regex,
                ..
            } => (*is_terminal, matched_code_title_regex.as_deref()),
            TargetDestination::AllowlistedPopup { .. } | TargetDestination::ClipboardOnly => {
                (false, None)
            }
        };

        // Sensitive dictation: direct-type only, never touch clipboard.
        if active.latches.sensitive {
            if active.latches.focus_invalidated {
                self.reset_to_idle();
                return AuthorizedEffect::AbortNoSideEffects {
                    utterance_id: active.id,
                    outcome: Outcome::FocusChangedDiscarded,
                };
            }
            if ctx.direct_type_available {
                self.state = State::TypingInProgress;
                return AuthorizedEffect::DirectType {
                    utterance_id: active.id,
                    flatten_newlines: is_terminal,
                };
            }
            self.reset_to_idle();
            return AuthorizedEffect::AbortNoSideEffects {
                utterance_id: active.id,
                outcome: Outcome::PrivacyNoDirectBackend,
            };
        }

        // Focus invalidated (non-sensitive): recovery copy if clipboard is restorable.
        if active.latches.focus_invalidated {
            self.reset_to_idle();
            if ctx.clipboard_class == ClipboardClass::Protected
                && !self.config.allow_rich_clipboard_overwrite
            {
                return AuthorizedEffect::AbortNoSideEffects {
                    utterance_id: active.id,
                    outcome: Outcome::RecoveryBlockedRichClipboard,
                };
            }
            return AuthorizedEffect::CopyRecovery {
                utterance_id: active.id,
            };
        }

        let protected_no_overwrite = ctx.clipboard_class == ClipboardClass::Protected
            && !self.config.allow_rich_clipboard_overwrite;

        // Terminal multiline check (`REQ-CTX-04`, `AT-06i` + AS-12).
        if is_terminal && ctx.text_has_newlines {
            let title_still_matches = match (matched_code_title_regex, &ctx.live_snapshot) {
                (Some(pat), Some(snap)) => snap
                    .focused_window
                    .as_ref()
                    .and_then(|w| w.title.as_deref())
                    .is_some_and(|t| self.compiled.title_matches_pattern(t, pat)),
                (Some(_), None) => true,
                (None, _) => true,
            };
            if !title_still_matches {
                self.reset_to_idle();
                if protected_no_overwrite {
                    return AuthorizedEffect::AbortNoSideEffects {
                        utterance_id: active.id,
                        outcome: Outcome::RecoveryBlockedRichClipboard,
                    };
                }
                return AuthorizedEffect::CopyRecovery {
                    utterance_id: active.id,
                };
            }
            if !protected_no_overwrite {
                self.state = State::StagingDispatch;
                return AuthorizedEffect::StageAndPaste {
                    utterance_id: active.id,
                    shortcut: PasteShortcut::CtrlShiftV,
                };
            }
            if ctx.direct_type_available {
                self.state = State::TypingInProgress;
                return AuthorizedEffect::DirectType {
                    utterance_id: active.id,
                    flatten_newlines: true,
                };
            }
            self.reset_to_idle();
            return AuthorizedEffect::AbortNoSideEffects {
                utterance_id: active.id,
                outcome: Outcome::PrivacyNoDirectBackend,
            };
        }

        if self.config.strategy == InjectionStrategy::DirectType || protected_no_overwrite {
            if ctx.direct_type_available {
                self.state = State::TypingInProgress;
                return AuthorizedEffect::DirectType {
                    utterance_id: active.id,
                    flatten_newlines: is_terminal,
                };
            }
            self.reset_to_idle();
            return AuthorizedEffect::AbortNoSideEffects {
                utterance_id: active.id,
                outcome: Outcome::PrivacyNoDirectBackend,
            };
        }

        self.state = State::StagingDispatch;
        AuthorizedEffect::StageAndPaste {
            utterance_id: active.id,
            shortcut: if is_terminal {
                PasteShortcut::CtrlShiftV
            } else {
                PasteShortcut::CtrlV
            },
        }
    }

    /// Evaluate the Pre-Paste Gate (`REQ-INJ-05`) against active latches and live ownership status.
    pub fn evaluate_pre_paste_live(&mut self, ownership_lost: bool) -> PrePasteDecision {
        let latches = self.active.as_ref().map(|a| a.latches).unwrap_or_default();
        let decision = resolve_pre_paste_gate(PrePasteInput {
            ownership_lost,
            cancel_requested: latches.cancel_requested,
            target_lost: latches.target_lost,
            sensitive: latches.sensitive,
            focus_invalidated: latches.focus_invalidated,
        });
        self.pending_restore = decision.action == ClipboardAction::EmitPasteAndPendingRestore;
        self.reset_to_idle();
        decision
    }

    /// Pure cached gate check before each direct-typed chunk (`REQ-INJ-03`, zero IPC).
    pub fn evaluate_next_chunk(&mut self, chunks_typed: usize) -> ChunkGateDecision {
        let Some(active) = self.active.as_mut() else {
            return ChunkGateDecision::Abort {
                outcome: Outcome::TargetLostDiscarded,
                exit_code: ExitCode::General as u8,
            };
        };
        active.chunks_typed = chunks_typed;
        let latches = active.latches;
        if latches.cancel_requested {
            self.reset_to_idle();
            return if chunks_typed > 0 {
                ChunkGateDecision::Abort {
                    outcome: Outcome::PartialTypingCancelled,
                    exit_code: ExitCode::PartialTypingCancelled as u8,
                }
            } else {
                ChunkGateDecision::Abort {
                    outcome: Outcome::Cancelled,
                    exit_code: ExitCode::Success as u8,
                }
            };
        }
        if latches.target_lost {
            self.reset_to_idle();
            return ChunkGateDecision::Abort {
                outcome: if chunks_typed > 0 {
                    Outcome::PartialTypingAborted
                } else {
                    Outcome::TargetLostDiscarded
                },
                exit_code: ExitCode::Success as u8,
            };
        }
        if latches.focus_invalidated {
            self.reset_to_idle();
            return ChunkGateDecision::Abort {
                outcome: if chunks_typed > 0 {
                    Outcome::PartialTypingAborted
                } else {
                    Outcome::FocusChangedDiscarded
                },
                exit_code: ExitCode::Success as u8,
            };
        }
        ChunkGateDecision::Continue
    }

    pub fn complete_direct_typing(&mut self) -> Outcome {
        self.reset_to_idle();
        Outcome::TypedDirectly
    }
}

impl UtterancePolicy for PolicyEngine {
    fn state(&self) -> State {
        self.state
    }

    fn evaluate_trigger(&mut self, mode: Mode, snapshot: &SessionSnapshot) -> AuthorizedEffect {
        if mode == Mode::CommandClip {
            return self.evaluate_trigger_for_command_clip(
                snapshot,
                CommandClipboardProbe::Ready {
                    text_tokens: 0,
                    max_tokens: usize::MAX,
                },
            );
        }
        if self.state == State::CommandCopied {
            self.reset_to_idle();
        }
        if self.state != State::Idle {
            return AuthorizedEffect::RejectTrigger {
                outcome: Outcome::Cancelled,
                exit_code: ExitCode::Busy as u8,
            };
        }

        // Non-blocking pending_restore cancellation for PTT / toggle / command --draft.
        self.pending_restore = false;

        if let Some(win) = &snapshot.focused_window {
            if has_ambiguous_layer_for_window(&self.config, snapshot) {
                return if mode == Mode::CommandDraft {
                    AuthorizedEffect::RejectTrigger {
                        outcome: Outcome::PrivacyBlocked,
                        exit_code: ExitCode::PrivacyBlocked as u8,
                    }
                } else {
                    AuthorizedEffect::RejectTrigger {
                        outcome: Outcome::NoTargetWindow,
                        exit_code: ExitCode::General as u8,
                    }
                };
            }
            let sensitive = is_sensitive_window(&self.config, &self.compiled, win);
            if mode == Mode::CommandDraft && sensitive {
                return AuthorizedEffect::RejectTrigger {
                    outcome: Outcome::PrivacyBlocked,
                    exit_code: ExitCode::PrivacyBlocked as u8,
                };
            }
            let (profile, matched_code_title_regex) =
                select_profile(&self.config, &self.compiled, win);
            let app_id = win.app_id.clone().unwrap_or_default();
            let output = win
                .output
                .clone()
                .filter(|o| !o.is_empty())
                .unwrap_or_else(|| snapshot.focused_output.clone());
            let is_terminal = is_terminal_app(&self.config, &app_id);
            let destination = TargetDestination::Window {
                window_id: win.id,
                app_id,
                output,
                is_terminal,
                matched_code_title_regex,
            };
            let id = self.alloc_utterance_id();
            self.active = Some(ActiveUtterance {
                id,
                mode,
                profile,
                destination: destination.clone(),
                latches: UtteranceLatches {
                    sensitive,
                    ..UtteranceLatches::default()
                },
                chunks_typed: 0,
            });
            self.state = Self::listening_state(mode);
            return AuthorizedEffect::StartCapture {
                utterance_id: id,
                mode,
                profile,
                destination,
                sensitive,
            };
        }

        // No focused window: check conditional allowlisted pop-up (`REQ-PRV-04`, Q-004b).
        if let Some(layer) = resolve_allowlisted_popup(&self.config, snapshot) {
            if mode == Mode::CommandDraft {
                return AuthorizedEffect::RejectTrigger {
                    outcome: Outcome::PrivacyBlocked,
                    exit_code: ExitCode::PrivacyBlocked as u8,
                };
            }
            let destination = TargetDestination::AllowlistedPopup {
                namespace: layer.namespace,
                output: layer.output,
            };
            let id = self.alloc_utterance_id();
            self.active = Some(ActiveUtterance {
                id,
                mode,
                profile: Profile::Default,
                destination: destination.clone(),
                latches: UtteranceLatches {
                    sensitive: true,
                    ..UtteranceLatches::default()
                },
                chunks_typed: 0,
            });
            self.state = Self::listening_state(mode);
            return AuthorizedEffect::StartCapture {
                utterance_id: id,
                mode,
                profile: Profile::Default,
                destination,
                sensitive: true,
            };
        }

        if mode == Mode::CommandDraft {
            AuthorizedEffect::RejectTrigger {
                outcome: Outcome::PrivacyBlocked,
                exit_code: ExitCode::PrivacyBlocked as u8,
            }
        } else {
            AuthorizedEffect::RejectTrigger {
                outcome: Outcome::NoTargetWindow,
                exit_code: ExitCode::General as u8,
            }
        }
    }

    fn evaluate_pre_staging(&mut self, clipboard_class: ClipboardClass) -> AuthorizedEffect {
        self.evaluate_pre_staging_with_context(&PreStagingContext::simple(clipboard_class))
    }
}
