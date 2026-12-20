# Reliability, XWayland Injection, Reconnect, Warmup & UI Bounds Fixes

## Goal
Resolve five reliability and UI defects in V.O.L.D. without weakening `R1`–`R7` invariants (offline-only, focus-lock/privacy-latch, zero raw text logging, socket permissions, CUDA-first) and enforce new rule `R8` (non-overlapping, in-bounds UI elements):
1. Detect XWayland windows in Niri (`xwayland-satellite` / `Xwayland`) and automatically route paste shortcuts and direct typing through `xdotool` (verified against the active X11 window class), keeping `wtype` → `ydotool` for native Wayland windows, with fail-closed clipboard cleanup on mismatch (`REQ-INJ-03/04`).
2. Ship reliable graphical-session startup (`vold-session` aware of Turnstile/`runsvdir` supervision + `exec 2>&1` logging in `sv/vold/run` + Niri `vold.kdl` + `xdotool` XBPS runtime dependency).
3. Make every QML `events.sock` client (`VoldStatusBar`, `VoldBarWidget`, `VoldDashboardContent`, `tray-shell`) continuously reconnect on startup absence, socket error, or daemon restart without tight error spin loops, refreshing telemetry/state on reconnect.
4. Pre-warm `vold-asr` and (when enabled) `llama-server` non-blockingly at daemon startup and honor `config.asr.warmup_timeout_ms` (keeping SRS §8.5 `10,000 ms` default) and `config.general.idle_unload_sec` (fixing idle prewarm fault poisoning and hardcoded `10s`/`600s` constants).
5. Fix all overlapping/out-of-bounds layouts across `VoldDashboardContent.qml`, `VoldDashCard.qml`, `VoldBarWidget.qml`, `VoldStatusBar.qml`, and `tray-shell.qml` under `R8` (added directly to `docs/rules.md` on `main` at plan approval).

## Sources
- `docs/SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md` | current
- `docs/rules.md` | current
- `docs/design.md` | current
- `docs/principles.md` | current
- `docs/context.md` | current
- `docs/plans/2026-12-19-vold-v1.1.0.md` | current

## Architecture Review
- Reviewer: Gemini Neon (High)
- Blocker: T1 is unbuildable as specified: adding `pid` and `is_xwayland` fields to `WindowInfo` (`crates/vold/src/session/mod.rs:15-20`) breaks struct literals in `crates/vold/tests/policy.rs:12` and `crates/vold/tests/policy.rs:530`, which is missing from T1's `Touches`. | Decision: Adopt all 6 Neon blocker fixes + concerns; add `crates/vold/tests/policy.rs` to T1's `Touches`.
- Blocker: T1 misses `crates/vold/src/delivery/controller.rs` in `Touches` and creates an SRS `REQ-INJ-04` / `P6` violation on fail-closed X11 class mismatch: `finish_pre_paste` ignores `execute_pre_paste_action`'s `Result` and always emits `PasteDispatched`, `controller.rs:116` returns `Err` before `pending_restore.schedule(...)`, `DirectTypeController::type_text` is not target-aware, and `daemon.rs:722-725` maps any `Err` mid-typing to `PrivacyNoDirectBackend` instead of `PARTIAL_TYPING_ABORTED`. | Decision: Adopt all 6 Neon blocker fixes + concerns; add `controller.rs` to T1's `Touches`, restore/clear staged clipboard on paste error, return target-aware abort outcome, and report partial typing abort properly.
- Blocker: T2 `packaging/void/vold-session` conflicts with SRS §2.5 Turnstile / user `runsvdir` supervision (`supervise/lock` collision and unconditional `sv -w 5 down` killing Turnstile-managed `vold`). | Decision: Adopt all 6 Neon blocker fixes + concerns; detect already-supervised `~/.local/service/vold` and only own/stop `runsv` when `vold-session` started it.
- Blocker: T4's Verification command never compiles T4's changes in `crates/vold/src/bin/vold.rs`, which are gated behind optional feature `native-capture`. | Decision: Adopt all 6 Neon blocker fixes + concerns; verify T4 with `--features native-capture` enabled (plus full workspace test run).
- Blocker: T5 violates `AGENTS.md` / `docs/rules.md:45` by putting `literal:docs/rules.md` (`R8`, AC-14) in a `ready-for-agent` ticket, and `bong_flow.py` reads rules from the main checkout. | Decision: Add `R8` directly to `docs/rules.md` on `main` upon plan approval and remove `docs/rules.md` from T5.
- Blocker: T5 AC-16 bans `anchors.verticalCenter` inside `Row`, which also exists in `VoldDashboardContent.qml:525`, `VoldBarWidget.qml:98,105,112,315,323`, and `tray-shell.qml:87,95,103`, while `tray-shell.qml` is missing from T5's `Touches`. | Decision: Adopt all 6 Neon blocker fixes + concerns; add `tray-shell.qml` to T5's `Touches` and convert those `Row`s to `RowLayout` + `Layout.alignment: Qt.AlignVCenter`.

## Tickets

### Ticket T1: Detect XWayland windows and auto-route text injection to `xdotool`
- Labels: ticket, ready-for-agent
- Blocked by: none
- Touches: literal:crates/vold-contract/src/lib.rs, literal:crates/vold-contract/tests/contracts.rs, literal:crates/vold/src/session/mod.rs, literal:crates/vold/src/session/niri.rs, literal:crates/vold/src/policy/mod.rs, literal:crates/vold/src/policy/engine.rs, literal:crates/vold/src/delivery/mod.rs, literal:crates/vold/src/delivery/controller.rs, literal:crates/vold/src/delivery/typing.rs, literal:crates/vold/src/delivery/wayland.rs, literal:crates/vold/src/daemon.rs, literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/bin/voldctl.rs, literal:crates/vold/src/client/doctor.rs, literal:crates/vold/tests/session.rs, literal:crates/vold/tests/policy.rs, literal:crates/vold/tests/delivery.rs, literal:crates/vold/tests/doctor.rs, literal:crates/vold/tests/desktop_integration.rs
- Method: check
- Verification: cargo test --workspace --offline --locked -- --test-threads=1
- Review depth: standard

**Scope**
- Write failing Rust tests first (TDD) in `crates/vold/tests/{session,policy,delivery,doctor,desktop_integration}.rs` and `crates/vold-contract/tests/contracts.rs` before implementing.
- Deserialize `NiriWindow.pid` as `Option<i32>` (converting positive values to `Option<u32>`) plus optional `is_xwayland: Option<bool>`, and store `pid: Option<u32>` and `is_xwayland: bool` on `WindowInfo` (updating existing struct literals in `crates/vold/tests/policy.rs`).
- Keep `WindowInfo.is_xwayland` pure (no process-global `DISPLAY` read during event parsing): set true iff `is_xwayland == Some(true)` or `/proc/<pid>` exe/argv0 basename matches `xwayland-satellite` or `Xwayland`.
- Carry `is_xwayland: bool` on `TargetDestination::Window` and lock `PasteTarget { app_id, is_xwayland }` in `StagedDispatch` and direct typing.
- Extend `ControlRequestWire::AttachSession` backward-compatibly with `#[serde(default, skip_serializing_if = "Option::is_none")] display: Option<String>`, forward `DISPLAY` in `voldctl attach-session`, and apply it in `vold.rs` `take_pending_attach()` so Turnstile-started `vold` sees `DISPLAY`.
- Add `DirectTypeBackend::Xdotool` and defaulted target-aware methods on `ClipboardAdapter` (`emit_paste_for_target`), `DirectTyper` (`type_chunk_for_target`, `supports_target`), and `DirectTypeController::type_text_for_target` (preserving `chunks_typed` on error). Keep `SystemDirectTyper::backend()` returning only Wayland backends (`wtype` > `ydotool`) so native Wayland `direct_type_available` never misreports `xdotool` (`REQ-PRV-02`).
- Check `DISPLAY` at dispatch time: when `target.is_xwayland`, `DISPLAY` is non-empty, and `xdotool` is on `PATH`, require non-empty `app_id` matching `xdotool getwindowfocus getwindowclassname` (case-insensitive; fail closed on mismatch/empty), then run `xdotool key --clearmodifiers --delay 35 ctrl+v` (or `ctrl+shift+v`) or `xdotool type --delay 0 -- <chunk>` (meets `>= 200` chars/s, prevents leading-hyphen flag parsing, zero raw text logging per `R4`).
- Add target-aware `execute_pre_paste_action_for_target`: if `emit_paste_for_target` returns `Err`, immediately restore/clear the owned clipboard source (`REQ-INJ-04`) and return the error; `DesktopDaemon::finish_pre_paste` emits `Outcome::TargetLostDiscarded` (never `PasteDispatched`) on paste failure. In `stage_or_deliver` direct-type error handling, emit `Outcome::PartialTypingAborted` if `chunks_typed > 0`, `Outcome::TargetLostDiscarded` on target mismatch with `0` chunks, and `Outcome::PrivacyNoDirectBackend` only when no backend is available.
- Report `xdotool` availability in `voldctl doctor` `direct_typing` detail alongside the primary Wayland backend.

**Acceptance Criteria**
- [ ] AC-1: `NiriSessionClient` preserves positive `pid` (`Option<i32>` → `Option<u32>`) and classifies `xwayland-satellite` / `Xwayland` (or `is_xwayland: true`) windows purely without reading `DISPLAY`, keeping native Wayland windows `false`.
- [ ] AC-2: Target-aware dispatch routes verified XWayland targets to `xdotool` when `DISPLAY` and `xdotool` are available, keeps native Wayland targets on `wtype` → `ydotool` (with `SystemDirectTyper::backend()` Wayland-only), and forwards `DISPLAY` via backward-compatible `AttachSession`.
- [ ] AC-3: Fail-closed X11 class mismatch or empty `app_id` aborts without injecting, restores/clears staged clipboard (`REQ-INJ-04`), never emits `PasteDispatched`, and maps mid-typing failures to `PartialTypingAborted` (`REQ-INJ-03`); `xdotool key` uses `--clearmodifiers` and `xdotool type` uses `--delay 0 -- <chunk>`.
- [ ] AC-4: Sensitive/focus-loss abort gates and `wtype` → `ydotool` priority for native Wayland targets remain enforced.
- [ ] AC-5: `voldctl doctor` reports `xdotool` availability in `direct_typing` detail alongside the primary Wayland direct-typing backend.

### Ticket T2: Package reliable graphical-session startup and daemon stderr logging
- Labels: ticket, ready-for-agent
- Blocked by: none
- Touches: literal:packaging/void/vold-session, literal:packaging/void/sv/vold/run, literal:packaging/void/niri/vold.kdl, literal:packaging/void/build-xbps.sh, literal:packaging/void/xbps/template, literal:scripts/setup-vold.sh, literal:packaging/void/README.md
- Method: check
- Verification: sh -n packaging/void/vold-session packaging/void/sv/vold/run packaging/void/build-xbps.sh
- Review depth: standard

**Scope**
- Also run `bash -n scripts/setup-vold.sh` during verification (kept out of single-command `Verification` line because `build-xbps.sh`/`sv/vold/run`/`vold-session` use `#!/bin/sh`).
- Add `packaging/void/vold-session` (`#!/bin/sh`, `umask 077` per `R5`): single-instance `flock` lock on `$XDG_RUNTIME_DIR/vold-session.lock`, clear exit if `$HOME/.local/service/vold/run` is missing/non-executable, bounded wait for `$NIRI_SOCKET` and `$WAYLAND_DISPLAY`, detect whether `~/.local/service/vold` is already externally supervised (`sv status "$service"` / live `supervise/ok` under Turnstile `runsvdir`):
  - If externally supervised: do NOT spawn a second `runsv` and do NOT call `sv -w 5 down` on exit; only run the bounded `voldctl attach-session` retry loop.
  - Otherwise: start `runsv "$service"` tied to `$NIRI_SOCKET` lifetime with `sv -w 5 down` cleanup trap and bounded `voldctl attach-session` retry loop.
- Update `packaging/void/sv/vold/run` with `exec 2>&1` so `svlogd` records `vold` warnings and errors.
- Update `packaging/void/niri/vold.kdl` to `spawn-at-startup "vold-session"`, stage `/usr/bin/vold-session` and add `xdotool` to runtime dependencies in both `packaging/void/build-xbps.sh` and `packaging/void/xbps/template`.
- Update `scripts/setup-vold.sh` to check/offer `xdotool` alongside `wtype` and note upgrade steps when existing `~/.local/service/vold/run` or `~/.config/niri/vold.kdl` differ from `/usr/share/vold/`.
- Update `packaging/void/README.md` from `v1.1.0` to `v1.1.2` and document `/usr/bin/vold-session` for both Turnstile and Niri `spawn-at-startup` setups.

**Acceptance Criteria**
- [ ] AC-6: `packaging/void/vold-session` sets `umask 077`, enforces single-instance locking, handles missing service files cleanly, avoids colliding with or shutting down an already-supervised Turnstile `runsvdir` service, attaches via `voldctl attach-session`, and cleanly stops self-owned `runsv`/`vold` on Niri exit.
- [ ] AC-7: `packaging/void/sv/vold/run` redirects stderr to stdout (`exec 2>&1`) so `svlogd` captures daemon warnings and errors.
- [ ] AC-8: `niri/vold.kdl`, `build-xbps.sh`, `xbps/template` (including `xdotool` runtime dep), `scripts/setup-vold.sh`, and `packaging/void/README.md` (`v1.1.2`) wire up `/usr/bin/vold-session` consistently and pass POSIX `sh -n` / `bash -n`.

### Ticket T3: Continuously reconnect DMS overlay and UI sockets when `vold` appears or restarts
- Labels: ticket, ready-for-agent
- Blocked by: none
- Touches: literal:ui/VoldStatusBar/VoldStatusBar.qml, literal:ui/VoldStatusBar/VoldBarWidget.qml, literal:ui/VoldStatusBar/VoldDashboardContent.qml, literal:ui/VoldStatusBar/tray-shell.qml, literal:acceptance/m3/test_harness.py
- Method: tdd
- Verification: ./acceptance/m3/verify.sh --self-test
- Review depth: standard

**Scope**
- Replace the broken one-shot `Timer { repeat: false }` reconnect logic in `VoldStatusBar.qml`, `VoldBarWidget.qml`, `VoldDashboardContent.qml`, and `tray-shell.qml` with a repeating retry loop (`running: !eventsSocket.connected`, `repeat: true`) plus an `onError` handler that sets `eventsSocket.connected = false` (never setting `connected = true` synchronously inside `onError`, avoiding tight spin loops) so the timer cleanly retries until `events.sock` accepts.
- On reconnect (`connected === true`), refresh live data (`refreshTelemetry()` in `VoldBarWidget.qml`, `refreshAll()` in `VoldDashboardContent.qml`); `VoldStatusBar.qml` receives an immediate `state_snapshot` from `EventBroadcaster`.
- Add regression tests in `acceptance/m3/test_harness.py` verifying all four QML socket clients use continuous repeating reconnect, handle `onError` without synchronous reconnect, and restore active state from `state_snapshot`.

**Acceptance Criteria**
- [ ] AC-9: All four QML `events.sock` clients (`VoldStatusBar.qml`, `VoldBarWidget.qml`, `VoldDashboardContent.qml`, `tray-shell.qml`) retry continuously on startup absence, socket error (no spin loop), and disconnect without stopping after one attempt.
- [ ] AC-10: `VoldBarWidget.qml` and `VoldDashboardContent.qml` refresh telemetry/dashboard state on reconnect, and `VoldStatusBar.qml` restores active state from `state_snapshot`.

### Ticket T4: Pre-warm CUDA models at startup and honor configured warmup/idle timeouts
- Labels: ticket, ready-for-agent
- Blocked by: T1
- Touches: literal:crates/vold/src/pipeline/daemon.rs, literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/config.rs, literal:crates/vold/tests/pipeline.rs
- Method: check
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: standard

**Scope**
- Write failing Rust tests first (TDD) in `crates/vold/tests/pipeline.rs` and run `cargo test --workspace --offline --locked -- --test-threads=1` in addition to the `native-capture` verification command so `vold-contract` and `vold-asr` stay green.
- Add non-breaking `DaemonPipeline::with_idle_unload(mut self, idle_unload: Option<Duration>) -> Self` builder (preserving `open` / `open_reference` signatures so `acceptance/m1/driver` outside the workspace continues compiling). `idle_unload_sec == 0` maps to `None` (disables idle unload explicitly) rather than unloading every 1s tick.
- Add non-blocking `DaemonPipeline::prewarm(&mut self, deadline: Deadline, enable_llm: bool)` that starts `vold-asr` warmup and (only when `enable_llm` is true) `llama-server` startup without setting an active utterance or emitting a spurious `COLD_WARMUP` notice; update `last_activity` when background prewarm completes.
- In `poll_workers()`, when `asr_task` finishes while `self.active.is_none()` with any non-Ready fault (`CudaUnavailable`, `Timeout`, `Crashed`, `Failed`), clear `self.asr_fault` so background prewarm cannot poison the next trigger (`REQ-OPS-03`).
- Validate `asr.warmup_timeout_ms > 0` in `VoldConfig::validate()` (keeping SRS §8.5 `10,000 ms` default) and call `config.validate()` when `vold.rs` loads `config.toml` (`load_or_default` currently skips validation).
- Wire `Duration::from_millis(config.asr.warmup_timeout_ms)` and `config.general.idle_unload_sec` and `config.cleanup_llm.enabled` in `crates/vold/src/bin/vold.rs` (for `open_native`, startup `prewarm`, `start`, and `tick`) instead of hardcoded `WARMUP_TIMEOUT` (`10s`) and `600s`.

**Acceptance Criteria**
- [ ] AC-11: `DaemonPipeline::prewarm` starts ASR (and LLM only when `enable_llm == true`) non-blockingly with no active utterance and no spurious notice; a subsequent `start()` arriving mid-prewarm reuses the in-flight task, emits `COLD_WARMUP`, and clears it when ready.
- [ ] AC-12: A transient `CUDA_UNAVAILABLE`, timeout, or crash fault during idle background prewarm does not poison the next unrelated trigger once `start()` runs.
- [ ] AC-13: `vold` compiles with `--features native-capture`, validates config at load time (rejecting `warmup_timeout_ms == 0` while keeping `10,000 ms` default), honors `config.asr.warmup_timeout_ms` and `config.general.idle_unload_sec` (`0` disables idle unload), and keeps `open`/`open_reference` signatures intact for `acceptance/m1/driver`.

### Ticket T5: Fix QML layout overlaps and out-of-bounds boxes across all UI surfaces (`R8`)
- Labels: ticket, ready-for-agent
- Blocked by: T3
- Touches: literal:ui/VoldStatusBar/VoldDashboardContent.qml, literal:ui/VoldStatusBar/VoldDashCard.qml, literal:ui/VoldStatusBar/VoldBarWidget.qml, literal:ui/VoldStatusBar/VoldStatusBar.qml, literal:ui/VoldStatusBar/tray-shell.qml, literal:acceptance/m3/test_harness.py
- Method: tdd
- Verification: ./acceptance/m3/verify.sh --self-test
- Review depth: standard

**Scope**
- Prerequisite (done on `main` at plan approval per user decision on Blocker 5): `R8` already exists in `docs/rules.md` §9; this ticket does not modify `docs/rules.md`.
- Convert every `Row` containing `anchors.verticalCenter` across `VoldDashboardContent.qml` (lines ~525, ~708), `VoldBarWidget.qml` (lines ~98, ~105, ~112, ~315, ~323), and `tray-shell.qml` (lines ~87, ~95, ~103) to `RowLayout` + `Layout.alignment: Qt.AlignVCenter` (or `y` positioning for waveform bars).
- Fix `VoldStatusBar.qml` `reducedMotion` static level bar (`Layout.preferredWidth: 32; Layout.preferredHeight: 4` inside `RowLayout`) and verify `copyText`, `Fallback` badge, and waveform stay strictly inside `container` at `1.0x` and `1.5x` `textScale` and `maxWidthPx: 420`.
- Fix all out-of-bounds / overlapping boxes in `VoldDashboardContent.qml`:
  - Left rail header (`210px`): constrain subtitle column with `Layout.fillWidth: true` and `wrapMode`/`elide`.
  - Header subtitle: `Layout.fillWidth: true` inside `ColumnLayout` so `elide: Text.ElideRight` prevents overlap with toast/buttons.
  - Overview KPI cards: `ColumnLayout` with explicit right/bottom margins, `Layout.fillWidth: true`, and `elide` on value and subtitle.
  - Doctor Health Matrix & Recent Outcomes cards: replace fixed `260px` overflow-prone height with content-driven `Layout.minimumHeight` / `implicitHeight`, `clip: true`, and responsive column widths for `760px`.
  - Hotkeys, Profiles, Audio/LLM/Paste, Privacy cards: replace non-wrapping `Row` button strips with `Flow` (`Layout.fillWidth: true`), switch Tab 6 to responsive 2-column/wrapping layout at `760px`, give every `CheckBox` `Layout.fillWidth: true` + wrapping `contentItem`, add `clip: true` + `wrapMode`/horizontal scroll on `keyd` & Niri snippet boxes, wrap error banner text, and fix `ScrollView` (`contentWidth: availableWidth`, wrapper padding instead of `y: 16` clipping offset so the bottom 16px clears the sticky footer).
- Fix `VoldDashCard.qml` (`GridLayout` column `Layout.fillWidth: true` + `elide`, title `elide`, `Flow`/flexible action button row) and `VoldBarWidget.qml` (elide VRAM/label texts inside `292px` popout).
- Add static/structural regression checks in `acceptance/m3/test_harness.py` (no `anchors.verticalCenter` inside `Row` across all QML files, no fixed-height overflow cards in `VoldDashboardContent.qml`, `reducedMotion` level bar specifies `Layout.preferredWidth`/`Height`, `R8` present in `docs/rules.md`), and verify live Quickshell loads emit zero QML errors/warnings as an explicit verification step when running the ticket.

**Acceptance Criteria**
- [ ] AC-14: `VoldDashboardContent.qml`, `VoldDashCard.qml`, `VoldBarWidget.qml`, `VoldStatusBar.qml`, and `tray-shell.qml` contain zero `anchors.verticalCenter` inside `Row`, fix the `reducedMotion` bar layout sizing and `ScrollView` bottom clipping offset, and keep all elements strictly inside their containers at `760x520`, `1080x680`, and `1.5x` overlay text scale.
- [ ] AC-15: Automated QML regression checks in `acceptance/m3/test_harness.py` pass (covering `Row` verticalCenter ban, `reducedMotion` sizing, non-overflowing card sizing, and `R8` presence in `docs/rules.md`).
