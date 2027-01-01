# V.O.L.D. stability and desktop redesign

**For approval · 26 December 2026 · Verified local branch only**

[Open the clickable preview](../prototypes/vold-desktop-v1.html) · [Recording](../prototypes/overview.png) · [Recovery](../prototypes/recovery.png) · [Teach](../prototypes/teach.png)

## What should change for you

After you stop speaking, you should see one clear result. If recognition fails, you should know whether anything was sent and when you can dictate again. A temporary worker or desktop connection failure should recover by itself. Repeated crashes should offer an explicit recovery action that confirms when the system is working again.

Teach should accept an eligible correction when you select the entire corrected paste in your editor and press Super+Alt+T. If it cannot save, it should tell you why and what you can do next. The dashboard should make this visible even when desktop notifications fail.

**Approval covers** the six steps below, the proposed desktop screens and local verification. No production work has started. No publication, remote writes, installation, live configuration changes or restart of your session. A person merges the reviewed branch. Existing local changes and prior evidence stay intact.

## What the audit established

The installed package is 1.2.1_1. Its UI matches the local v1.2.1 tag. The checkout on main at f7929a2 lacks that release’s Teach changes. Start from a clean separate worktree containing v1.2.1 (125bf0331ca2e7b30e45a7838bb0cf853aa015ad), compare the intended integration base and preserve the existing AGENTS.md and learning-fix.md edits. Recheck the base before implementation. Code references below refer to that release.

| Finding | Evidence | Implication |
| --- | --- | --- |
| The panel can show green before it connects and keep showing an error after an IDLE event. | Replayed the real EventReducer.js and StatusSpec.js. Listening also hid the warm-up notice. | Distinguish actual service health, current activity and the previous result. |
| Opening the dashboard requests a reset of crash protection. | VoldDashboardContent.qml lines 81–110, 189 and 365–403 run Doctor. daemon.rs lines 1809–1816 queue the reset. The restart button relies on a timer. | Keep viewing status passive. Verify reset and restart against fresh service and worker state. |
| “Speech engine crashed” can also represent a cleanup or pipeline failure. | crates/vold/src/bin/vold.rs lines 191–218, 959 and 1017. Missing completion text can become an empty string. | Distinguish capture, speech detection, transcription, formatting and delivery. Block empty output. |
| Teach is enabled and the shortcut is configured. Many failures have the same response. | Local settings and included Niri binding. daemon.rs lines 844–924 and bin/voldctl.rs lines 14–23. | A full selection alone cannot tell us why Teach refused. Identify the exact rejected step while preserving privacy. |
| The available evidence cannot identify the cause of the reported live crashes. | One passive sample returned IDLE with zero recent outcomes. The service log was empty and daemon stderr went to /dev/null. Two older Quickshell socket crash reports involved temporary shells. | Reproduce the failures on the release baseline. Keep a bounded record of stages, times and reason codes, with no content. |

### Reproduction priorities

Run these from the start, using synthetic input in a disposable session. For each case, capture the first failing assertion and compare the identical sequence on the candidate. Separate a shell process exit from a frozen panel, a lost socket and a responsive daemon whose worker has stopped making progress.

1. Queue a push-to-talk press and release before one event-loop turn, then repeat with a cold model. The loop drains both before starting capture and can enter transcription without an owner (bin/vold.rs lines 673–697 and 837–948).
2. Hold a worker response open, drop its sender, crash during warm-up, force a cancellation error and fail cleanup. Check for a persistent wait at bin/vold.rs line 1045, lost capture ownership in pipeline/daemon.rs and a blocked cleanup watcher in pipeline/stage.rs.
3. Disconnect and restore Niri, Wayland and the event socket while the panel is visible. Close and reopen the dashboard during a reply. Check typing failure during a chunk, clipboard publication failure, device hotplug and suspend. The Niri error path can leave the client absent indefinitely.
4. Reproduce the reported Teach flow first with a complete, valid corrected passage. Test native Wayland and a bridged editor. Vary the time of overlay removal, modified-title markers and queued focus events. Inspect only fixed reason codes for candidate creation, fresh selection offer, focus checks, edit matching and commit. Test no PRIMARY support separately. The current control loop can process Teach before draining pending Niri updates.

## Work in order

### 1. Make failures diagnosable

Extend existing local status data with a daemon instance identifier, current phase and elapsed time, per-worker state, retry delay, crash limit, last failure and reset progress. Derive model and hardware information from verified runtime data. Use “Unknown” or “Unavailable” when absent. Remove fixed model names and pin counts from status. Keep the recent activity list bounded and in memory. Investigate the installed logging difference without changing the user’s service.

**Pass when** repeated status reads cannot wake idle models, reset crash protection or disclose content. Old clients still work. A reconnect to an old instance cannot be mistaken for a successful restart.

### 2. Recover capture, speech recognition and formatting

Keep one owner for each recording. Process press, release, stop, repeated command shortcuts, cancellation and disconnect in order. Start recording during cold warm-up. Reject empty recognition or missing completion before delivery. Give capture, voice detection, recognition, GPU and formatting failures distinct diagnostic reasons.

Apply the configured warm-up and transcription deadlines from their specified start points. The defaults are 10 seconds for warm-up and 3 seconds plus 100 ms per second of speech for transcription. Bound opening, cleanup, cancellation and retirement without shortening valid long recordings or formatting jobs. Cancel a timed-out worker, allow the specified 500 ms grace, reap owned children, clear notices, erase temporary audio and reject late replies by recording and worker identity. Never start a replacement over an unreaped worker.

Keep the existing retry policy. Backoff starts at 1, 2, 4 and 8 seconds and caps at 30. Five counted failures in 60 seconds pause retries until an explicit Doctor reset or manual restart. CUDA failures discard the recording without counting as crashes. If only cleanup is offline, dictation uses the existing rule-based fallback. Commands fail with the clipboard unchanged.

**Pass when** every accepted recording reaches one terminal result. Short taps, silence, cold starts, a live hang, cancellation errors and a cleanup panic leave no stuck Busy or Processing state. The next recording succeeds after recovery. No late or duplicate text appears.

### 3. Restore the desktop connection and finish delivery safely

Reconnect on Niri EOF or errors, replace failed Wayland adapters and rescan missing input devices with bounded retries. Restore focus, layer and clipboard state before accepting work. Reattach once per daemon generation for either supervisor arrangement. Never carry a pending paste or Teach candidate across reconnects.

Bound typing and clipboard operations, recheck focus and cancellation between chunks, and distinguish a failed first chunk from partially typed text. Verify publication before reporting success. Simulate the installed custom typing wrapper alongside native typing.

**Pass when** losing a desktop socket, input device or daemon no longer requires a desktop restart after availability returns. Failed delivery terminates exactly once. No partial text is replayed and a newer clipboard is preserved.

### 4. Make full-passage Teach reliable

Keep the in-editor shortcut. Opening a dashboard to submit the selection would move focus away from the editor. Drain queued updates before verification, keep the two fresh focus checks and preserve the released exceptions for the disappearing noninteractive overlay and exact editor modification markers. A real focus loss always invalidates the attempt, even after returning.

Keep opt-in, the original 60-second one-use window, fresh Wayland PRIMARY selection, 64 KiB limit and 150 ms handling budget including database contention. Never read the regular clipboard as a fallback. Distinguish expired attempts, unavailable selections, ambiguous edits, unsupported replacements and storage failures. Group sensitive context refusals under a neutral message. Show a brief local notification and retain the last status without text.

Use the same eligibility rules when saving and applying a phrase. Accept one unambiguous interior replacement bounded by unique unchanged words, with 1–8 words and at most 128 bytes per side. Test formatting differences between the pasted result and the words available before cleanup. Reject protected spans, overlaps with manual entries and ineffective correction chains without replacing undo. Keep the private phrase store, 1,024-pair cap, disable behavior and one-step undo. Use Dictionary for unsupported edits.

**Pass when** an eligible full selection saves exactly once, corrects the next matching dictation with normal cleanup and fallback, survives restart and stops after undo or disable. Focus loss, stale offers, multiple edits, sensitive windows, terminal input, expiry and storage failures leave existing data intact. No unauthorized selection reads.

### 5. Stabilize and polish the native UI

Use the existing Carbon dark palette, IBM Plex fonts and V.O.L.D. branding. Keep native QML and all existing settings, launcher, tray and DMS integrations. The HTML preview is a simulation. Its scenario selector and sample text are for review only.

| Surface | Proposed behavior |
| --- | --- |
| Overview | Prioritize the current recording, level and elapsed time. Show Stop, Cancel, redacted recent activity and separate component health. Stop submits through normal focus checks and never retargets text to the dashboard. |
| Recovery and diagnostics | Show retry countdown, paused retries, offline state, reset failure and verified recovery. Explain discarded audio. Require confirmation for manual reset or restart. Disable disruptive actions during capture or processing. |
| Teach | Show opt-in, an illustrated full-passage selection, shortcut help, the last result and confirmed undo. Never display actual selections or lessons. |
| Bar, tray, card and overlay | Share connection and activity logic. Start unknown, wait for a fresh snapshot, expire old notices safely and keep current activity visible. Preserve the click-through overlay, specified copy and timing. |
| Settings | Retain existing editors. Keep dirty settings and unsaved entries after failed writes or reconnects. The preview covers navigation only. |

Exercise actual components through socket loss, failed subprocesses, rapid panel creation, destruction and service replacement. Bound reads and writes, deduplicate subscriptions and ignore stale replies. Keep existing reconnect test counts until the passive refresh change lands, then assert the new expected requests and zero automatic Doctor calls. Update all package file lists if assets change.

**Pass when** ten service restarts and repeated panel reopenings produce no shell crashes, freezes, stale status or duplicate subscriptions. Check keyboard focus, contrast, reduced motion, 150% text, multi-monitor scaling, compact cards, 760×520 standalone minimum, 980×620 embedded, 1080×680 and wider windows. No clipped controls or overlapping text.

### 6. Verify the assembled branch

Keep a failing regression before each behavior change. If a suspected defect already passes, investigate and document the actual failure before editing. Use GPT-6.3 Astra Medium for architectural decisions and independent review, GPT-6 Luna for implementation and offline, workspace-local builds. Keep evidence tied to the exact revision. Run the existing project checks and extend them to verify the native paths above.

| Check | Required evidence |
| --- | --- |
| Regression | `python3 acceptance/recovery/check.py regression` including formatting, Clippy and locked offline Rust workspace and native tests. |
| Integration | `python3 acceptance/recovery/check.py integration` plus real CLI, event loop, model fixtures, full component reconnect, session and Teach tests. |
| Privacy and delivery | `python3 acceptance/recovery/check.py security` plus focus-loss, failed publication and undo cases. No content in diagnostics, outgoing connections, stale dispatch or user data access. |
| End to end | `python3 acceptance/recovery/check.py e2e` plus 100 isolated fault/recovery cycles. One successful follow-up each, no duplicate deliveries, leaked children, descriptor growth or disclosures. Reject missing, skipped and incomplete scenarios. |
| Timing | Run the same `acceptance/recovery/bench.py` on base and candidate with five batches of 100. Target status p95 at most 250 ms and no more than 5% regression. Check existing speech latency, memory and cancellation requirements independently. |
| Native desktop | Use disposable Niri, Quickshell/DMS, private PipeWire test audio, an editor, pinned models and the reference GPU. Test short and long speech, idle unload, a worker timeout then success, session reconnect, actual shortcut through undo and package asset coverage. No installation. |

A missing required check blocks sign-off. Report any failure or untested condition. Ask separately before any real microphone use, user session interruption, privilege change or rollout. Document safe troubleshooting and update project context on the local branch. Keep the original model selection, focus lock, privacy rules, file permissions, 36 overlay states and public outcome contract. No automatic replay of failed audio, new storage schema or learning from background edits.

## Further improvements after this work

- Add a local input test that plays a synthetic reference sample through the pipeline and shows the first failing stage. Keep it separate from passive health checks.
- Explore explicit manual correction entry for first or last words and applications without PRIMARY support, using the existing Dictionary as the starting point.
- Compare accuracy and cold-start latency on a fresh, consented speech set before considering a different model. Keep that decision separate from crash recovery.
