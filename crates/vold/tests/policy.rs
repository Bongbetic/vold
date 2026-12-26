use vold::cleanup::Profile;
use vold::delivery::{ClipboardClass, PasteShortcut};
use vold::policy::{
    AuthorizedEffect, ChunkGateDecision, CommandClipboardProbe, PolicyConfig, PolicyEngine,
    PreStagingContext, TargetDestination, UtterancePolicy,
};
use vold::session::{LayerSurfaceInfo, SessionSnapshot, WindowInfo};
use vold_contract::{fixtures, ClipboardAction, LayerInteractivity, Mode, Outcome, State};

fn window_snap(id: u64, app_id: &str, title: &str, output: &str) -> SessionSnapshot {
    SessionSnapshot {
        focused_window: Some(WindowInfo {
            id,
            app_id: Some(app_id.into()),
            title: Some(title.into()),
            output: Some(output.into()),
            pid: None,
            is_xwayland: false,
        }),
        focused_output: output.into(),
        mapped_layers: Vec::new(),
        focused_layer: None,
        popup_focus_identifiable: false,
    }
}

fn empty_snap(output: &str) -> SessionSnapshot {
    SessionSnapshot {
        focused_window: None,
        focused_output: output.into(),
        mapped_layers: Vec::new(),
        focused_layer: None,
        popup_focus_identifiable: false,
    }
}

#[test]
fn srs_section_4_1_state_transitions_and_cancel_exit_codes() {
    let mut engine = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();
    let snap = window_snap(1, "foot", "zsh", "eDP-1");

    // Idle cancel is a no-op with exit 0.
    assert_eq!(engine.handle_cancel(), (State::Idle, None, 0));

    // Toggle starts recording, second trigger rejects BUSY (exit 4), stop moves to Transcribing.
    let eff = engine.evaluate_trigger(Mode::Toggle, &snap);
    let uid = match eff {
        AuthorizedEffect::StartCapture { utterance_id, .. } => utterance_id,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(engine.state(), State::ListeningToggle);
    assert_eq!(
        engine.evaluate_trigger(Mode::Ptt, &snap),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::Cancelled,
            exit_code: 4
        }
    );
    // Wake from suspend does NOT disrupt toggle.
    assert!(engine.handle_wake_from_suspend().is_none());
    assert_eq!(engine.state(), State::ListeningToggle);

    assert_eq!(engine.handle_stop(), Some(uid));
    assert_eq!(engine.state(), State::Transcribing);
    assert!(engine.begin_formatting(uid));
    assert_eq!(engine.state(), State::Formatting);

    let (st, eff, exit) = engine.handle_cancel();
    assert_eq!(st, State::Idle);
    assert_eq!(exit, 0);
    assert_eq!(
        eff,
        Some(AuthorizedEffect::AbortNoSideEffects {
            utterance_id: uid,
            outcome: Outcome::Cancelled
        })
    );

    // PTT disconnect & wake abort ListeningPtt.
    assert!(matches!(
        engine.evaluate_trigger(Mode::Ptt, &snap),
        AuthorizedEffect::StartCapture { .. }
    ));
    assert_eq!(engine.state(), State::ListeningPtt);
    assert!(matches!(
        engine.handle_wake_from_suspend(),
        Some(AuthorizedEffect::AbortNoSideEffects {
            outcome: Outcome::DeviceDisconnected,
            ..
        })
    ));
    assert_eq!(engine.state(), State::Idle);

    // CommandCopied cancel returns ALREADY_COMMITTED (exit 5) — CommandClip path (`AT-11a`).
    assert!(matches!(
        engine.evaluate_trigger_for_command_clip(
            &snap,
            CommandClipboardProbe::Ready {
                text_tokens: 5,
                max_tokens: 400
            }
        ),
        AuthorizedEffect::StartCapture { .. }
    ));
    engine.handle_stop();
    let copy = engine.evaluate_pre_staging(ClipboardClass::Restorable);
    assert!(matches!(copy, AuthorizedEffect::CommandCopy { .. }));
    assert_eq!(engine.state(), State::CommandCopied);
    assert_eq!(engine.handle_cancel(), (State::CommandCopied, None, 5));

    // New trigger is accepted cleanly from CommandCopied.
    assert!(matches!(
        engine.evaluate_trigger(Mode::Ptt, &snap),
        AuthorizedEffect::StartCapture { .. }
    ));
    engine.handle_cancel();

    // CommandDraft routes through standard insertion (`REQ-CMD-01`, `AT-11b`).
    assert!(matches!(
        engine.evaluate_trigger(Mode::CommandDraft, &snap),
        AuthorizedEffect::StartCapture { .. }
    ));
    engine.handle_stop();
    assert!(matches!(
        engine.evaluate_pre_staging(ClipboardClass::Restorable),
        AuthorizedEffect::StageAndPaste {
            shortcut: PasteShortcut::CtrlShiftV,
            ..
        }
    ));
}

#[test]
fn profile_selection_follows_strict_declaration_order() {
    let mut engine = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();

    let foot_nvim = window_snap(1, "foot", "nvim main.rs", "eDP-1");
    match engine.evaluate_trigger(Mode::Ptt, &foot_nvim) {
        AuthorizedEffect::StartCapture { profile, .. } => assert_eq!(profile, Profile::Code),
        other => panic!("unexpected {other:?}"),
    }
    engine.handle_cancel();

    let foot_shell = window_snap(2, "foot", "zsh", "eDP-1");
    match engine.evaluate_trigger(Mode::Ptt, &foot_shell) {
        AuthorizedEffect::StartCapture { profile, .. } => assert_eq!(profile, Profile::Prompt),
        other => panic!("unexpected {other:?}"),
    }
    engine.handle_cancel();

    // AT-38a: browser tab titled "vim tutorial" stays Default.
    let vim_tab = window_snap(3, "firefox", "vim tutorial", "eDP-1");
    match engine.evaluate_trigger(Mode::Ptt, &vim_tab) {
        AuthorizedEffect::StartCapture { profile, .. } => assert_eq!(profile, Profile::Default),
        other => panic!("unexpected {other:?}"),
    }
    engine.handle_cancel();

    let claude = window_snap(4, "chromium", "Claude", "eDP-1");
    match engine.evaluate_trigger(Mode::Ptt, &claude) {
        AuthorizedEffect::StartCapture { profile, .. } => assert_eq!(profile, Profile::Prompt),
        other => panic!("unexpected {other:?}"),
    }
    engine.handle_cancel();

    let obs = window_snap(5, "obsidian", "Notes", "eDP-1");
    match engine.evaluate_trigger(Mode::Ptt, &obs) {
        AuthorizedEffect::StartCapture { profile, .. } => assert_eq!(profile, Profile::Document),
        other => panic!("unexpected {other:?}"),
    }
    engine.handle_cancel();

    // Command --from-clipboard always uses Profile::Default.
    match engine.evaluate_trigger_for_command_clip(
        &foot_nvim,
        CommandClipboardProbe::Ready {
            text_tokens: 10,
            max_tokens: 500,
        },
    ) {
        AuthorizedEffect::StartCapture { profile, .. } => assert_eq!(profile, Profile::Default),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn irreversible_latches_survive_focus_bounce_and_transient_privacy() {
    let mut engine = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();
    let a = window_snap(1, "obsidian", "Draft", "eDP-1");
    let b = window_snap(2, "foot", "other", "eDP-1");
    let secret = window_snap(3, "org.keepassxc.KeePassXC", "Vault", "eDP-1");

    // A -> B -> A must remain focus_invalidated.
    engine.evaluate_trigger(Mode::Ptt, &a);
    engine.on_session_update(&b);
    engine.on_session_update(&a);
    assert!(engine.latches().unwrap().focus_invalidated);
    assert!(matches!(
        engine.evaluate_pre_staging(ClipboardClass::Restorable),
        AuthorizedEffect::CopyRecovery { .. }
    ));

    // Protected clipboard blocks recovery copy.
    engine.evaluate_trigger(Mode::Ptt, &a);
    engine.on_session_update(&b);
    assert!(matches!(
        engine.evaluate_pre_staging(ClipboardClass::Protected),
        AuthorizedEffect::AbortNoSideEffects {
            outcome: Outcome::RecoveryBlockedRichClipboard,
            ..
        }
    ));

    // Transient sensitive window latches sensitive AND focus_invalidated -> FocusChangedDiscarded.
    engine.evaluate_trigger(Mode::Ptt, &a);
    engine.on_session_update(&secret);
    engine.on_session_update(&a);
    let latches = engine.latches().unwrap();
    assert!(latches.sensitive);
    assert!(latches.focus_invalidated);
    assert!(matches!(
        engine.evaluate_pre_staging(ClipboardClass::Restorable),
        AuthorizedEffect::AbortNoSideEffects {
            outcome: Outcome::FocusChangedDiscarded,
            ..
        }
    ));
}

#[test]
fn surface_ambiguity_gate_and_allowlisted_popup_rules() {
    let mut cfg = PolicyConfig::reference_default();
    cfg.layer_ignore_namespaces = vec!["dms-bar".into(), "polkit-agent".into()];
    cfg.layer_allow_namespaces = vec!["launcher".into()];
    let mut engine = PolicyEngine::new(cfg).unwrap();

    // Ignored non-password layer does not block.
    let mut ok_snap = window_snap(1, "foot", "zsh", "eDP-1");
    ok_snap.mapped_layers.push(LayerSurfaceInfo {
        namespace: "dms-bar".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    });
    ok_snap.mapped_layers.push(LayerSurfaceInfo {
        namespace: "vold-overlay".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    });
    assert!(matches!(
        engine.evaluate_trigger(Mode::Ptt, &ok_snap),
        AuthorizedEffect::StartCapture { .. }
    ));
    engine.handle_cancel();

    // Password-prompt namespace is NEVER ignored even if configured in layer_ignore_namespaces.
    let mut pw_snap = window_snap(1, "foot", "zsh", "eDP-1");
    pw_snap.mapped_layers.push(LayerSurfaceInfo {
        namespace: "polkit-agent".into(),
        output: "DP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    });
    assert_eq!(
        engine.evaluate_trigger(Mode::Ptt, &pw_snap),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::NoTargetWindow,
            exit_code: 1
        }
    );
    assert_eq!(
        engine.evaluate_trigger(Mode::CommandDraft, &pw_snap),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::PrivacyBlocked,
            exit_code: 7
        }
    );

    // Allowlisted popup with verifiable focus -> Default profile + sensitive=true.
    let mut popup_snap = empty_snap("eDP-1");
    popup_snap.popup_focus_identifiable = true;
    popup_snap.focused_layer = Some(LayerSurfaceInfo {
        namespace: "launcher".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    });
    match engine.evaluate_trigger(Mode::Ptt, &popup_snap) {
        AuthorizedEffect::StartCapture {
            profile,
            sensitive,
            destination,
            ..
        } => {
            assert_eq!(profile, Profile::Default);
            assert!(sensitive);
            assert!(matches!(
                destination,
                TargetDestination::AllowlistedPopup { .. }
            ));
        }
        other => panic!("unexpected {other:?}"),
    }
    engine.handle_cancel();

    // CommandDraft is blocked on allowlisted popups (always sensitive).
    assert_eq!(
        engine.evaluate_trigger(Mode::CommandDraft, &popup_snap),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::PrivacyBlocked,
            exit_code: 7
        }
    );

    // Q-004b fallback when popup_focus_identifiable is false.
    popup_snap.popup_focus_identifiable = false;
    assert_eq!(
        engine.evaluate_trigger(Mode::Ptt, &popup_snap),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::NoTargetWindow,
            exit_code: 1
        }
    );
}

#[test]
fn terminal_multiline_and_as12_rich_clipboard_fallback() {
    let mut engine = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();
    let term = window_snap(5, "foot", "nvim", "eDP-1");

    // Restorable clipboard + terminal multiline -> CtrlShiftV paste.
    engine.evaluate_trigger(Mode::Ptt, &term);
    let eff = engine.evaluate_pre_staging_with_context(&PreStagingContext {
        clipboard_class: ClipboardClass::Restorable,
        direct_type_available: true,
        text_has_newlines: true,
        live_snapshot: Some(term.clone()),
        command_clipboard_changed: false,
    });
    assert!(matches!(
        eff,
        AuthorizedEffect::StageAndPaste {
            shortcut: PasteShortcut::CtrlShiftV,
            ..
        }
    ));
    let _ = engine.evaluate_pre_paste_live(false);

    // AS-12: Protected clipboard + terminal multiline -> direct type with flatten_newlines=true.
    engine.evaluate_trigger(Mode::Ptt, &term);
    let eff = engine.evaluate_pre_staging_with_context(&PreStagingContext {
        clipboard_class: ClipboardClass::Protected,
        direct_type_available: true,
        text_has_newlines: true,
        live_snapshot: Some(term.clone()),
        command_clipboard_changed: false,
    });
    assert!(matches!(
        eff,
        AuthorizedEffect::DirectType {
            flatten_newlines: true,
            ..
        }
    ));
    engine.handle_cancel();

    // AT-06i: live terminal title drifted from nvim to shell -> route to recovery (never paste/type!).
    let mut engine_at06i = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();
    let shell = window_snap(5, "foot", "zsh", "eDP-1");
    engine_at06i.evaluate_trigger(Mode::Ptt, &term);
    let eff = engine_at06i.evaluate_pre_staging_with_context(&PreStagingContext {
        clipboard_class: ClipboardClass::Restorable,
        direct_type_available: true,
        text_has_newlines: true,
        live_snapshot: Some(shell.clone()),
        command_clipboard_changed: false,
    });
    assert!(matches!(eff, AuthorizedEffect::CopyRecovery { .. }));

    engine_at06i.evaluate_trigger(Mode::Ptt, &term);
    let eff = engine_at06i.evaluate_pre_staging_with_context(&PreStagingContext {
        clipboard_class: ClipboardClass::Protected,
        direct_type_available: true,
        text_has_newlines: true,
        live_snapshot: Some(shell),
        command_clipboard_changed: false,
    });
    assert!(matches!(
        eff,
        AuthorizedEffect::AbortNoSideEffects {
            outcome: Outcome::RecoveryBlockedRichClipboard,
            ..
        }
    ));
}

#[test]
fn pre_paste_gate_matches_all_srs_req_inj_05_cases() {
    for case in fixtures::pre_paste_precedence_cases() {
        let mut engine = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();
        let snap = window_snap(1, "obsidian", "Doc", "eDP-1");
        engine.evaluate_trigger(Mode::Ptt, &snap);
        assert!(matches!(
            engine.evaluate_pre_staging(ClipboardClass::Restorable),
            AuthorizedEffect::StageAndPaste { .. }
        ));
        if case.input.cancel_requested {
            engine.handle_cancel();
        }
        if case.input.focus_invalidated {
            engine.on_session_update(&window_snap(2, "foot", "Other", "eDP-1"));
        }
        if case.input.sensitive {
            engine.on_session_update(&window_snap(3, "bitwarden", "Vault", "eDP-1"));
        }
        if case.input.target_lost {
            let mut layer_snap = window_snap(1, "obsidian", "Doc", "eDP-1");
            layer_snap.mapped_layers.push(LayerSurfaceInfo {
                namespace: "polkit".into(),
                output: "eDP-1".into(),
                interactivity: LayerInteractivity::Exclusive,
            });
            engine.on_session_update(&layer_snap);
        }
        let actual = engine.evaluate_pre_paste_live(case.input.ownership_lost);
        assert_eq!(actual, case.expected, "case {}", case.name);
        assert_eq!(
            engine.is_pending_restore(),
            actual.action == ClipboardAction::EmitPasteAndPendingRestore
        );
    }
}

#[test]
fn per_chunk_gate_and_command_clip_guards() {
    let mut engine = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();
    let secret = window_snap(1, "bitwarden", "Vault", "eDP-1");

    // Sensitive direct type aborted by cancel after 2 chunks -> PartialTypingCancelled (exit 6).
    engine.evaluate_trigger(Mode::Ptt, &secret);
    assert!(matches!(
        engine.evaluate_pre_staging(ClipboardClass::Restorable),
        AuthorizedEffect::DirectType { .. }
    ));
    assert_eq!(engine.evaluate_next_chunk(0), ChunkGateDecision::Continue);
    assert_eq!(engine.evaluate_next_chunk(2), ChunkGateDecision::Continue);
    assert_eq!(engine.handle_cancel(), (State::TypingInProgress, None, 6));
    assert_eq!(
        engine.evaluate_next_chunk(2),
        ChunkGateDecision::Abort {
            outcome: Outcome::PartialTypingCancelled,
            exit_code: 6
        }
    );

    // Command clip pre-recording guards.
    let ok = window_snap(2, "obsidian", "Doc", "eDP-1");
    assert_eq!(
        engine.evaluate_trigger_for_command_clip(&ok, CommandClipboardProbe::Empty),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::CommandEmptyClipboard,
            exit_code: 1
        }
    );
    assert_eq!(
        engine.evaluate_trigger_for_command_clip(&ok, CommandClipboardProbe::NonText),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::CommandNonTextClipboard,
            exit_code: 1
        }
    );
    assert_eq!(
        engine.evaluate_trigger_for_command_clip(&ok, CommandClipboardProbe::Sensitive),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::CommandBlockedSensitiveClipboard,
            exit_code: 7
        }
    );
    assert_eq!(
        engine.evaluate_trigger_for_command_clip(
            &ok,
            CommandClipboardProbe::Ready {
                text_tokens: 600,
                max_tokens: 500
            }
        ),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::SelectionTooLarge,
            exit_code: 1
        }
    );

    // Clipboard change before CommandCopy aborts cleanly.
    assert!(PolicyEngine::needs_pending_restore_flush(Mode::CommandClip));
    assert!(!PolicyEngine::needs_pending_restore_flush(Mode::Ptt));
    assert!(!PolicyEngine::needs_pending_restore_flush(Mode::Toggle));
    assert!(!PolicyEngine::needs_pending_restore_flush(
        Mode::CommandDraft
    ));
    assert!(matches!(
        engine.evaluate_trigger_for_command_clip(
            &ok,
            CommandClipboardProbe::Ready {
                text_tokens: 10,
                max_tokens: 500
            }
        ),
        AuthorizedEffect::StartCapture { .. }
    ));
    assert!(matches!(
        engine.evaluate_pre_staging_with_context(&PreStagingContext {
            clipboard_class: ClipboardClass::Restorable,
            direct_type_available: true,
            text_has_newlines: false,
            live_snapshot: None,
            command_clipboard_changed: true,
        }),
        AuthorizedEffect::AbortNoSideEffects {
            outcome: Outcome::CommandAbortedClipboardChanged,
            ..
        }
    ));
}

#[test]
fn v11_launcher_dictation_allows_sole_mapped_launcher_and_blocks_password_or_lock() {
    use vold::policy::PolicyConfig;
    use vold::session::{LayerSurfaceInfo, SessionSnapshot, WindowInfo};
    use vold_contract::LayerInteractivity;

    let mut cfg = PolicyConfig::reference_default();
    cfg.layer_allow_namespaces = vec!["dms:launcher".into(), "dms:spotlight".into()];
    let mut engine = PolicyEngine::new(cfg).unwrap();

    let bg_win = WindowInfo {
        id: 1,
        app_id: Some("code".into()),
        title: Some("main.rs".into()),
        output: Some("eDP-1".into()),
        pid: None,
        is_xwayland: false,
    };
    let launcher_snap = SessionSnapshot {
        focused_window: Some(bg_win.clone()),
        focused_output: "eDP-1".into(),
        focused_layer: None,
        mapped_layers: vec![
            LayerSurfaceInfo {
                namespace: "dms:bar".into(),
                output: "eDP-1".into(),
                interactivity: LayerInteractivity::None,
            },
            LayerSurfaceInfo {
                namespace: "dms:launcher".into(),
                output: "eDP-1".into(),
                interactivity: LayerInteractivity::OnDemand,
            },
        ],
        popup_focus_identifiable: false,
    };

    // Allowed when sole mapped Exclusive/OnDemand layer even with background window & popup_focus_identifiable=false.
    let eff = engine.evaluate_trigger(Mode::Ptt, &launcher_snap);
    assert!(matches!(
        eff,
        AuthorizedEffect::StartCapture {
            destination: TargetDestination::AllowlistedPopup { ref namespace, .. },
            sensitive: true,
            ..
        } if namespace == "dms:launcher"
    ));

    // Mid-utterance appearance of lock layer invalidates focus latch (fail-closed R3).
    let mut lock_snap = launcher_snap.clone();
    lock_snap.mapped_layers.push(LayerSurfaceInfo {
        namespace: "dms:lock-curtain".into(),
        output: "eDP-1".into(),
        interactivity: LayerInteractivity::Exclusive,
    });
    engine.on_session_update(&lock_snap);
    assert!(matches!(
        engine.evaluate_pre_staging_with_context(&PreStagingContext {
            clipboard_class: ClipboardClass::Restorable,
            direct_type_available: true,
            text_has_newlines: false,
            live_snapshot: None,
            command_clipboard_changed: false,
        }),
        AuthorizedEffect::AbortNoSideEffects { .. }
    ));

    // Also blocks triggering when a password prompt layer is mapped alongside dms:spotlight.
    let polkit_snap = SessionSnapshot {
        focused_window: Some(bg_win),
        focused_output: "eDP-1".into(),
        focused_layer: None,
        mapped_layers: vec![
            LayerSurfaceInfo {
                namespace: "dms:spotlight".into(),
                output: "eDP-1".into(),
                interactivity: LayerInteractivity::Exclusive,
            },
            LayerSurfaceInfo {
                namespace: "dms:polkit-auth-surface".into(),
                output: "eDP-1".into(),
                interactivity: LayerInteractivity::Exclusive,
            },
        ],
        popup_focus_identifiable: false,
    };
    let mut fresh = PolicyEngine::new({
        let mut c = PolicyConfig::reference_default();
        c.layer_allow_namespaces = vec!["dms:spotlight".into()];
        c
    })
    .unwrap();
    assert!(matches!(
        fresh.evaluate_trigger(Mode::Toggle, &polkit_snap),
        AuthorizedEffect::RejectTrigger {
            outcome: Outcome::NoTargetWindow,
            ..
        }
    ));
}

#[test]
fn herdr_uses_terminal_text_paste_and_profiles() {
    for (title, expected) in [
        ("Antigravity", Profile::Prompt),
        ("nvim main.rs", Profile::Code),
    ] {
        let mut engine = PolicyEngine::new(PolicyConfig::reference_default()).unwrap();
        let snap = window_snap(4, "herdr-app", title, "eDP-1");
        let capture = engine.evaluate_trigger(Mode::Ptt, &snap);
        assert!(matches!(
            engine.evaluate_pre_staging(ClipboardClass::Restorable),
            AuthorizedEffect::StageAndPaste {
                shortcut: PasteShortcut::CtrlShiftV,
                ..
            }
        ));
        assert!(matches!(
            capture,
            AuthorizedEffect::StartCapture { profile, .. } if profile == expected
        ));
    }
}

#[test]
fn reverse_dns_terminal_app_id_uses_ctrl_shift_v() {
    let config = PolicyConfig::reference_default();
    assert!(vold::policy::is_terminal_app(
        &config,
        "com.mitchellh.ghostty"
    ));
    assert!(vold::policy::is_terminal_app(&config, "ghostty"));
    assert!(!vold::policy::is_terminal_app(&config, "antigravity-app"));

    let mut term_engine = PolicyEngine::new(config.clone()).unwrap();
    let term_snap = window_snap(55, "com.mitchellh.ghostty", "shell", "eDP-1");
    assert!(matches!(
        term_engine.evaluate_trigger(Mode::Ptt, &term_snap),
        AuthorizedEffect::StartCapture { .. }
    ));
    assert!(matches!(
        term_engine.evaluate_pre_staging(ClipboardClass::Restorable),
        AuthorizedEffect::StageAndPaste {
            shortcut: PasteShortcut::CtrlShiftV,
            ..
        }
    ));

    let mut app_engine = PolicyEngine::new(config).unwrap();
    let app_snap = window_snap(47, "antigravity-app", "Antigravity", "eDP-1");
    assert!(matches!(
        app_engine.evaluate_trigger(Mode::Ptt, &app_snap),
        AuthorizedEffect::StartCapture { .. }
    ));
    assert!(matches!(
        app_engine.evaluate_pre_staging(ClipboardClass::Restorable),
        AuthorizedEffect::StageAndPaste {
            shortcut: PasteShortcut::CtrlV,
            ..
        }
    ));
}

#[test]
fn target_destination_carries_xwayland_flag() {
    let config = PolicyConfig::reference_default();
    let mut engine = PolicyEngine::new(config).unwrap();
    let xw_snap = SessionSnapshot {
        focused_window: Some(WindowInfo {
            id: 77,
            app_id: Some("Wine".into()),
            title: Some("App".into()),
            output: Some("eDP-1".into()),
            pid: Some(1234),
            is_xwayland: true,
        }),
        focused_output: "eDP-1".into(),
        mapped_layers: Vec::new(),
        focused_layer: None,
        popup_focus_identifiable: false,
    };
    match engine.evaluate_trigger(Mode::Ptt, &xw_snap) {
        AuthorizedEffect::StartCapture {
            destination: TargetDestination::Window { is_xwayland, .. },
            ..
        } => assert!(is_xwayland),
        other => panic!("unexpected {other:?}"),
    }
    engine.handle_cancel();

    let wl_snap = window_snap(78, "foot", "zsh", "eDP-1");
    match engine.evaluate_trigger(Mode::Ptt, &wl_snap) {
        AuthorizedEffect::StartCapture {
            destination: TargetDestination::Window { is_xwayland, .. },
            ..
        } => assert!(!is_xwayland),
        other => panic!("unexpected {other:?}"),
    }
}
