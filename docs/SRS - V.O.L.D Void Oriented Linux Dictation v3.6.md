# Software Requirements Specification (SRS) & System Architecture

**Project Name:** **V.O.L.D** — *Void Oriented Linux Dictation*

**Core Daemon & CLI:** `vold` / `voldctl`

**Document Version:** 3.6 (FROZEN for Milestone 1 prototype; Milestone 2 entry blocked by OQ-05; AS-11 and AS-12 await owner sign-off; final approval also needs OQ-01, OQ-03, OQ-04)

**Target Platform:** Void Linux (`x86_64`, `glibc`, `runit`), **Niri** Wayland Compositor + **DankMaterialShell (DMS)**

**Reference Hardware Profile:**

* **CPU:** AMD Ryzen 5 7535HS (Zen 3+, 6 Cores / 12 Threads, AVX2)

* **iGPU:** AMD Radeon 660M (Niri Wayland Compositor & DMS UI Rendering)

* **dGPU (Primary Compute):** NVIDIA GeForce RTX 2050 (4 GB GDDR6 VRAM, CUDA-first)

* **System Memory:** 16 GB DDR5 RAM

| Version | Date | Author | Status | Changes | 
| ----- | ----- | ----- | ----- | ----- | 
| 2.9 | 2026-12-09 | Project team | Draft | Restored config, schema, milestones, focus-lock; async `pending_restore`. | 
| 3.0 | 2026-12-09 | SRS Architect review | Draft (M1 handoff-ready) | Closed review gaps G1 to G4, traceability and sequencing errors, and minor inconsistencies. See delta summary below. | 
| 3.1 | 2026-12-09 | SRS Architect review | Draft (M1 handoff-ready) | Closed six external-review findings: Rule-Cleaner independence, snippet literalness, truncation, cancel during staging, no-window destination, notice clearing. See delta summary below. | 
| 3.2 | 2026-12-09 | SRS Architect review | Draft (M1 handoff-ready) | Closed five external-review findings: phase-scoped target loss, gate precedence, ASR deadline, multi-chunk fallback, status-bar output fallback. See delta summary below. | 
| 3.3 | 2026-12-09 | SRS Architect, owner sign-off session | Draft (M1 handoff-ready) | Owner decisions Q-001 to Q-011 applied: assumptions signed off, launcher dictation added, snippet line breaks in `code`, model and benchmark rules, OQ-02 closed. See delta summary below. | 
| 3.4 | 2026-12-09 | SRS Architect review | Draft (M1 handoff-ready) | Closed four integration findings (`LayerSurface` focus ambiguity, terminal multiline-snippet recheck, standalone `voldctl doctor`, provisional `AT-19a` limit) and two errata (`REQ-INJ-05`, §8.3 `COLD_WARMUP` `output`). See delta summary below. | 
| 3.5 | 2026-12-09 | SRS Architect review | Frozen for M1 | Closed three M2 desktop-dispatch gaps (single-`OnDemand` pop-up ambiguity, explicit Pre-Staging Gate, per-chunk terminal title recheck during direct typing) and decoupled `AT-49` from `events.sock` for M1. See delta summary below. | 
| 3.6 | 2026-12-09 | SRS Architect review | Frozen for M1 | Closed four M2 dispatch findings (always-mapped surfaces, terminal multi-line delivery by paste only, `Exclusive` surfaces on any output, cached gate state) and four inconsistencies; `OQ-05` pulled forward to a Milestone 2 entry criterion; target-loss outcomes added. See delta summary below. | 

### Delta Summary (v3.5 to v3.6)

| Type | IDs |
| ----- | ----- |
| **Changed (requirements)** | `REQ-PRV-04` (ignored persistent surfaces, any-output scope, cached gate state, target-loss outcomes, single `--draft` rule), `REQ-CTX-04` (terminal multi-line payloads by paste only; per-chunk title check removed), `REQ-INJ-03` (gate reads cached state), `REQ-INJ-05` (target-loss outcome selection) |
| **Added (outcomes)** | `TARGET_LOST_DISCARDED`, `TARGET_LOST_ABORTED_POST_STAGE` |
| **Added (tests)** | `AT-06k`, `AT-55`, `AT-56`, `AT-57` |
| **Withdrawn (tests)** | `AT-06j` (superseded by `AT-06k`: line breaks are no longer typed into terminals) |
| **Changed (tests)** | `AT-06g` (delivery by paste), `AT-45b`, `AT-45c`, `AT-52d`, `AT-52f`, `AT-52h`, `AT-52i` (outcome codes renamed to the target-loss outcomes; scenarios unchanged), `AT-52g` (made conditional on `OQ-05`, single outcome) |
| **Changed (config, format)** | `layer_ignore_namespaces`, `layer_poll_interval_ms` added; code-fence language tags restored |
| **Assumptions, questions, milestones** | `AS-11`, `AS-12` added (sign-off required); `OQ-05` extended with parts (c) and (d) and made a Milestone 2 entry criterion |

### Delta Summary (v3.4 to v3.5)

| Type | IDs | 
| ----- | ----- | 
| **Changed (requirements)** | `REQ-PRV-04` (count-independent `OnDemand` Surface-Ambiguity Gate; explicit Pre-Staging Gate + Pre-Paste Gate), `REQ-INJ-02` (explicit Pre-Staging Gate before clipboard publication), `REQ-INJ-03` & `REQ-CTX-04` (per-chunk live terminal editor-title check during direct typing of multiline snippets) | 
| **Added (tests)** | `AT-06j` (Neovim exits to shell mid-direct-typing before snippet newline), `AT-52h` (single `OnDemand` pop-up ambiguity at trigger and mid-inference), `AT-52i` (ambiguity arising post-staging during `paste_settle_ms`) | 
| **Changed (tests & milestones)** | `AT-49`, §9 (M1 & M2 exit criteria), and §10 verification-layer rule (M1 verifies `AT-49` via pipeline test harness; M2 verifies `events.sock` wire event) | 

### Delta Summary (v3.3 to v3.4)

| Type | IDs | 
| ----- | ----- | 
| **Changed (requirements)** | `REQ-PRV-04` (Surface-Ambiguity Gate for `Exclusive` / unverified `OnDemand` layer surfaces), `REQ-CTX-04` (live terminal title recheck before dispatching multiline snippets), `REQ-OPS-07` & `§8.1` (standalone `voldctl doctor` probe independent of `ctl.sock`), `REQ-INJ-05` (erratum: "each abort row" instead of "every row") | 
| **Changed (contracts & open questions)** | `§8.3` (erratum: added required `"output":"eDP-1"` to `COLD_WARMUP` example), `OQ-05` (clarified `niri-ipc` `LayerSurface` focus-proof limitation) | 
| **Added (tests)** | `AT-06i` (Neovim-to-shell transition during multiline snippet inference), `AT-52f` (stale `FocusedWindow` behind password prompt), `AT-52g` (focus switch between two already-mapped pop-ups) | 
| **Changed (tests & milestones)** | `AT-19a` (references owner-accepted `cold_start_target_ms` from `OQ-03`), `AT-54` (runs `voldctl doctor` after daemon exit), §9 Milestone 2 exit criteria updated | 

### Delta Summary (v3.2 to v3.3)

| Type | IDs | 
| ----- | ----- | 
| **Added (requirements)** | `REQ-OPS-07` (clipboard-protocol check) | 
| **Changed (requirements)** | `REQ-PRV-04` (allowlisted pop-up dictation), `REQ-CTX-03` (sixth attribute `allow_snippet_newlines`), `REQ-CTX-04` (step order, snippet line breaks), `REQ-CLN-03` (step 6 wording) | 
| **Added (outcomes)** | `DATA_CONTROL_UNAVAILABLE` (`voldctl doctor` code) | 
| **Added (tests)** | `AT-06g`, `AT-06h`, `AT-52a` to `AT-52e`, `AT-53`, `AT-54` | 
| **Withdrawn (tests)** | `AT-06e` (superseded by `AT-06g`), `AT-45a` (superseded by `AT-52a`, `AT-52e`), `AT-51` (superseded by `AT-53`) | 
| **Changed (config, scope, gates)** | `layer_allow_namespaces` added; `allow_snippet_newlines` added to every profile; Out of Scope narrowed; latency and memory targets made provisional; Milestone 1 exit criteria changed accordingly | 
| **Assumptions** | `AS-05`, `AS-06`, `AS-07`, `AS-10` approved as written; `AS-08`, `AS-09` approved as amended | 
| **Open questions** | `OQ-02` CLOSED; `OQ-01` and `OQ-03` given decision rules; `OQ-04`, `OQ-05` remain for Milestone 2 | 

### Delta Summary (v3.1 to v3.2)

| Type | IDs | 
| ----- | ----- | 
| **Added (requirements)** | `REQ-INJ-05` (gate resolution order), `REQ-OPS-06` (worker deadlines), `REQ-TOK-05` (multi-chunk fallback) | 
| **Changed (requirements)** | `REQ-PRV-04` (phase-scoped outcomes), `REQ-INJ-02`, `REQ-INJ-04` (defer to `REQ-INJ-05`) | 
| **Added (outcomes, events)** | `ASR_TIMEOUT`; `utterance_completed` gains `output`, `fallback_chunks`, `total_chunks`; `transient_notice` gains `output` | 
| **Added (tests)** | `AT-45c`, `AT-45d`, `AT-48a`, `AT-48b`, `AT-49`, `AT-50`, `AT-51` | 
| **Changed (config, UI)** | `[asr]` timeout keys added; §6 placement fallback output | 
| **Added (assumptions)** | `AS-10` | 

### Delta Summary (v3.0 to v3.1)

| Type | IDs | 
| ----- | ----- | 
| **Added (requirements)** | `REQ-CTX-04` (snippet literalness), `REQ-TOK-04` (truncation), `REQ-INJ-04` (staging abort cleanup) | 
| **Changed (requirements)** | `REQ-CLN-03` (no tokenizer dependency; step order), `REQ-CTX-02`, `REQ-TOK-01`, `REQ-CMD-04`, `REQ-OPS-03` (notice clearing), `REQ-OPS-04`, `REQ-PRV-04` (reject instead of type) | 
| **Added (outcomes)** | `NO_TARGET_WINDOW`; `fallback_reason = "truncated"` | 
| **Added (tests)** | `AT-06d` to `AT-06f`, `AT-34c`, `AT-43a`, `AT-43b`, `AT-44`, `AT-45a`, `AT-45b`, `AT-46`, `AT-47` | 
| **Withdrawn (tests)** | `AT-37` (superseded by `AT-45a`, `AT-45b`) | 
| **Changed (config, scope)** | `treat_no_window_as_sensitive` removed; dictation into layer-shell surfaces added to Out of Scope | 
| **Changed (assumptions, questions)** | `AS-08` reworded; `AS-09` added; `OQ-05` narrowed | 

### Delta Summary (v2.9 to v3.0)

| Type | IDs | 
| ----- | ----- | 
| **Added (requirements)** | `REQ-CAP-04`, `REQ-CAP-05`, `REQ-CLN-03`, `REQ-CTX-03`, `REQ-PRV-04`, `REQ-OPS-03`, `REQ-OPS-04`, `REQ-OPS-05` | 
| **Changed (requirements)** | `REQ-CTX-01` (match semantics), `REQ-CTX-02` (no-window target), `REQ-TOK-01` (cold pre-filter), `REQ-CMD-02`, `REQ-CMD-04`, `REQ-INJ-01` (HTML snapshot), `REQ-INJ-02`, `REQ-INJ-03` (typing rate), `REQ-PRV-01` (case-insensitive match), `REQ-OPS-01` | 
| **Added (outcomes)** | `LLM_UNAVAILABLE`; `fallback_reason = "llm_unavailable"`; event `transient_cleared` | 
| **Added (tests)** | `AT-30` to `AT-42` | 
| **Split (tests)** | `AT-06` (a to c), `AT-07` (a, b), `AT-11` (a, b), `AT-16` (a, b), `AT-20b` (b, c), `AT-21` (a to c), `AT-22` (a, b), `AT-26` (a, b). Unsuffixed parent IDs are WITHDRAWN. | 
| **Changed (data, config, IPC)** | `dictionary.case_insensitive` restored; `max_vram_mb` and `max_ram_mb` removed from config; profile attributes and `title_scope_app_ids` added; events contract made canonical in §8.3 | 
| **Added (assumptions, questions)** | `AS-05` to `AS-08`; `OQ-04`, `OQ-05` | 

## 1. Executive Summary, Scope & Foundations

### 1.1 Purpose

**V.O.L.D** is a native, offline-first, CUDA-accelerated voice dictation, AI text-cleanup, and command daemon engineered for **Void Linux** running the **Niri** Wayland compositor with **DankMaterialShell (DMS)**. V.O.L.D captures spoken audio via PipeWire, transcribes speech on the RTX 2050 via CUDA, strips vocal fillers and disfluencies, resolves mid-sentence self-corrections, formats output based on active Niri window context, expands custom dictionaries and voice snippets, and dispatches clean text into the focused window—accompanied by a non-focusable, click-through **IBM Carbon Design System (v11)** `VoldStatusBar` overlay.

### 1.2 Out of Scope (v1)

* Live streaming / partial-text dictation while speaking (v1 is strictly batch-on-release).

* Intra-window DOM field, browser tab, or `tmux` pane focus tracking (Niri IPC provides window-level focus only).

* Automatic destructive replacement of Wayland Primary Selection in Command Mode.

* Multilingual automatic language detection or code-switching (v1 is English-only; Faster-Whisper is a manual opt-in).

* Cloud transcription, telemetry, or remote LLM APIs.

* X11, GNOME, KDE, or `musl` Void Linux support.

* Dictation into any layer-shell surface that is not on `layer_allow_namespaces` (for example a polkit password prompt), and into an empty workspace (`REQ-PRV-04`).

### 1.3 Assumptions

`AS-01` to `AS-10` were signed off by the owner on 2026-12-09 (Appendix A). `AS-11` and `AS-12` await sign-off.

 1. **AS-01:** The host runs Void Linux (`glibc`) with proprietary NVIDIA drivers and CUDA runtime libraries installed and accessible to the user session.

 2. **AS-02:** PipeWire + WirePlumber are active in the user session.

 3. **AS-03:** User-level `runit` supervision is provided via **Turnstile** (`turnstiled`) or a session-launched per-user `runsvdir`.

 4. **AS-04:** The user has `input` group membership and `udev` rules for `/dev/uinput` (if `ydotool` fallback is used).

 5. **AS-05 (APPROVED, Q-001):** The four profiles (`default`, `code`, `prompt`, `document`) and their attribute values in `REQ-CTX-03` are the complete v1 profile behaviour.

 6. **AS-06 (APPROVED, Q-002):** Direct-typing throughput target is `≥ 200` characters/second with `type_chunk_delay_ms = 10`.

 7. **AS-07 (APPROVED as starting default, Q-003):** The default `ignorable_mimes` list in §8.5 is the starting default; `OQ-04` may adjust it.

 8. **AS-08 (APPROVED as amended, Q-004, Q-004b):** Dictation with no focused Niri window is a v1 requirement for allowlisted pop-ups (the DMS launcher). It is permitted only when Niri identifies the focused pop-up and that pop-up is on `layer_allow_namespaces`. If Niri cannot identify the focused pop-up, such dictation is refused (`REQ-PRV-04`).

 9. **AS-09 (APPROVED as amended, Q-005):** A snippet body is literal text. Profile attributes never alter it, except that its line breaks become single spaces in profiles where `allow_snippet_newlines == false`. The `code` and `document` profiles keep snippet line breaks; `prompt` and `default` do not (`REQ-CTX-04`).

10. **AS-10 (APPROVED, Q-006):** The worker deadlines in `REQ-OPS-06` (transcription `3,000 ms + 100 ms` per second of audio; warm-up `10,000 ms`) are the defaults, adjustable after the Milestone 1 benchmark.

11. **AS-11 (sign-off required):** Layer surfaces that DMS keeps mapped permanently (bar, dock) are listed in `layer_ignore_namespaces` and are excluded from the Surface-Ambiguity Gate. Accepted risk: if the user has clicked into a text field of an ignored surface, dictated text is delivered to that surface instead of the target window. Password prompts MUST NOT be listed.

12. **AS-12 (sign-off required):** In a terminal, a payload containing line breaks is delivered by paste only. When paste is not available for that utterance, the line breaks are replaced by single spaces and the text is typed (it is not aborted). Rationale: shells with bracketed paste hold pasted line breaks until the user presses Enter; typed line breaks execute immediately. Accepted risk: a shell without bracketed paste executes pasted line breaks.

### 1.4 Open Questions

The remaining questions need measurements, not decisions. Each has an owner-approved rule for what happens with the result.

1. **OQ-01 (Milestone 1; rule per Q-007):** Does `Qwen2.5-0.5B-Instruct (Q4_K_M)` pass **all** `REQ-CLN-02` thresholds on the reference laptop? *Rule:* if it does, it stays the v1 model on CPU. If it does not, `Qwen2.5-1.5B-Instruct (Q4_K_M)` is required and runs **on the RTX 2050** alongside ASR (`n_gpu_layers` set to offload all layers), with peak VRAM re-measured. Accuracy is the gate; latency is not. If both models do not fit in VRAM together, engineering raises a new open question to the owner; no CPU fallback for the 1.5B model is pre-approved.

2. **OQ-02 (CLOSED, Q-008):** Non-blocking. Both `ext-data-control-v1` and `zwlr_data_control_v1` are supported; `REQ-OPS-07` reports which is in use and fails clearly if neither exists.

3. **OQ-03 (Milestone 1; rule per Q-009):** What are the measured warm/cold `p50`/`p95` latencies and peak VRAM/RSS on the reference laptop? *Rule:* every latency and memory figure in §2 and §8.7 is **provisional**. The benchmark report goes to the owner, who either accepts the measured values as the new targets or requests optimisation, item by item.

4. **OQ-04 (Milestone 2; Q-010):** Which auxiliary MIME types do Firefox and one Chromium-based browser attach to an ordinary text copy on the reference system, and does the default `ignorable_mimes` list cover them (`REQ-INJ-01`, `AS-07`)? Does not block Milestone 1.

5. **OQ-05 (Milestone 2 ENTRY criterion; Q-011, Q-012):** Pulled forward: it now decides whether ordinary dictation works, so it MUST be closed before Milestone 2 dispatch work starts. Four parts, all answered on the reference laptop:

   * **(a)** While a layer-shell pop-up holds keyboard focus, does Niri IPC report the focused window as `None`?

   * **(b)** Does Niri IPC expose which layer surface currently holds keyboard focus, by namespace? (`niri-ipc` `LayerSurface` exposes `namespace`, `output`, `layer` and `keyboard_interactivity`, which alone do not establish which surface receives keystrokes.)

   * **(c)** Which layer surfaces does DMS keep mapped during normal use, and with which `keyboard_interactivity`? The answer populates `layer_ignore_namespaces` (`AS-11`) and supplies the DMS launcher's namespace for `layer_allow_namespaces`.

   * **(d)** Does the Niri event stream emit an event when the set of layer surfaces changes? If not, `vold` polls at `layer_poll_interval_ms` (`REQ-PRV-04`).

   * *Rule (Q-004b):* if (a) or (b) is not available, the allowlisted pop-up path of `REQ-PRV-04` is disabled and every trigger without a focused window ends in `NO_TARGET_WINDOW`; the Surface-Ambiguity Gate stays active on the ordinary window path for every surface not in `layer_ignore_namespaces`.

   * *Stop rule:* if (c) shows a permanently mapped keyboard-interactive surface that the owner will not add to `layer_ignore_namespaces`, ordinary dictation cannot work under `REQ-PRV-04`; engineering stops and returns the question to the owner before building dispatch.

### 1.5 Glossary

* **DMS:** DankMaterialShell (Quickshell/QML + Go shell for Wayland).

* **PTT:** Push-to-Talk (hold key to record, release to submit).

* **UDS:** Unix Domain Socket (`AF_UNIX`).

* **Sentinel:** An atomic placeholder (`__VOLD_SNIPPET_N__`) protecting a snippet body during Stage 2 LLM cleanup.

* **Sensitive Window:** Any Niri window matching `blacklist_app_ids` or `blacklist_title_regex`.

* **`pending_restore`:** An asynchronous background clipboard-restoration task spawned after paste dispatch so `vold` can immediately return to `IDLE`.

* **Profile:** A named set of output-formatting attributes selected from the focused window at trigger time (`REQ-CTX-01`, `REQ-CTX-03`).

* **Rule-Cleaner:** The deterministic, model-free cleanup path defined in `REQ-CLN-03`, used for every fallback and when Stage 2 is disabled or offline.

* **Restorable Clipboard:** A clipboard whose offered MIME types are all in `restorable_mimes` or `ignorable_mimes` and whose restorable payload is within `max_clipboard_snapshot_bytes`.

* **Protected Clipboard:** Any clipboard that is not a Restorable Clipboard.

* **No-Window Focus:** Niri reports no focused window (empty workspace, or a layer-shell surface holds keyboard focus).

* **Allowlisted Pop-up:** A layer-shell surface that currently holds keyboard focus and whose namespace is listed in `layer_allow_namespaces`.

* **Ignored Surface:** A layer surface whose namespace is in `layer_ignore_namespaces`; it never trips the Surface-Ambiguity Gate (`AS-11`).

* **Target Lost:** The latched per-utterance flag `target_lost`, set when the Surface-Ambiguity Gate trips or Niri reports no focused window during an utterance (`REQ-PRV-04`).

## 2. Locked Architectural Decisions & Hardware Constraints

1. **Daemon Language:** **Rust** (`vold` + `voldctl`) using `niri-ipc`, `evdev`, Wayland data-control, and PipeWire bindings (`< 30 MB` idle RSS).

2. **Compute Split:** **Stage 1 ASR (`Parakeet TDT 0.6B`, ONNX/CUDA)** pinned on **RTX 2050**; **Stage 2 Cleanup (`Qwen2.5-0.5B-Instruct Q4_K_M`, `llama-server`)** on **Ryzen 5 7535HS CPU (AVX2)** by default (`n_gpu_layers = 0`).

   * **Model escalation (per `OQ-01`):** If the Milestone 1 accuracy run requires `Qwen2.5-1.5B-Instruct`, Stage 2 moves to the RTX 2050 with all layers offloaded. The CPU default applies only to the 0.5B model.

3. **Trigger Ownership & Laptop PTT Configuration (`KEY_F13` + `keyd`):**

   * **Default PTT Key:** `KEY_F13` (sole default; `KEY_RIGHTALT` is **dropped** to avoid both `AltGr` conflicts and bare-Alt menu-bar focus in GTK/Qt/Electron apps).

   * **Laptop Remap via `keyd`:** On laptops lacking a physical `F13` key, users install Void's `keyd` package (`xbps-install -S keyd`, enable `/var/service/keyd`) and remap a physical key (e.g., `rightalt` or `capslock`) to `f13` in `/etc/keyd/default.conf`. `vold` listens to the allowlisted `keyd virtual keyboard` device via `ptt_device_match` in `config.toml` while excluding `vold`'s own virtual `uinput`/`ydotool` output device (by device name/VID:PID).

   * **Zero-`keyd` Alternative:** Users may configure `ptt_key = "KEY_PAUSE"` or `"BTN_EXTRA"` (mouse side button) with `ptt_device_match = "*"` in `config.toml`.

   * **PTT Device Health (`REQ-OPS-05`, MUST):** *Given* no `evdev` device matches `ptt_device_match` at startup or after a hotplug event, *Then* `voldctl status` and `voldctl doctor` report `PTT_DEVICE_NOT_FOUND` (`doctor` exits `1`) and `vold` logs one `WARN` line naming the configured match string. `vold` keeps running; Toggle and Command Mode remain usable.

   * **Toggle, Command Mode, Cancel:** Owned exclusively by **Niri `config.kdl`** (`spawn "voldctl" ...`). `vold` **NEVER** intercepts bare `KEY_ESC` via passive `evdev` (preventing leakage into Vim or dialogs).

4. **Hardware Targets *(Pending Milestone 1 Benchmark)*:**

   * Peak VRAM (RTX 2050): `≤ 3,200 MB` (target).

   * Combined System RAM (RSS): `≤ 2,200 MB` active; `≤ 150 MB` after `idle_unload_sec` (target).

5. **Void Linux Supervision, Worker Lifecycle & Suspend Recovery:**

   * User `runit` services run under Turnstile (`turnstiled`) or a user `runsvdir`. Niri `spawn-at-startup` runs `voldctl attach-session` to push `WAYLAND_DISPLAY`, `NIRI_SOCKET`, and `XDG_RUNTIME_DIR` to `vold`.

   * **Worker Lifecycle & Backoff (`REQ-OPS-01`, MUST):** `vold` supervises both `vold-asr` and `llama-server` as managed child processes.

     * *Idle Unload:* After `idle_unload_sec` (`600s`), `vold` sends `{"op":"unload"}` to `vold-asr` and terminates `llama-server` with `SIGTERM` (escalating to `SIGKILL` after `2,000 ms`).

     * *Parallel Cold Warm-Up:* On the next trigger, `vold` starts recording audio into RAM while simultaneously sending `{"op":"warmup"}` to `vold-asr` and lazily respawning `llama-server` (polling `GET /health` over `llm.sock`).

     * *Crash Recovery:* On unexpected exit of `vold-asr` or `llama-server`, `vold` restarts the worker with exponential backoff (`1s → 2s → 4s → 8s`, capped at `30s`) and circuit-breaks after `5` crashes within `60s`. While the breaker is open, `vold` does not restart that worker until `voldctl doctor` or a manual restart resets it. An open `vold-asr` breaker makes every trigger end in `ASR_CRASH`; an open `llama-server` breaker is handled by `REQ-OPS-04`.

   * **Suspend Recovery (`REQ-OPS-02`, MUST):** On `elogind` wake or monotonic clock jump (`> 5s`), `vold` recycles PipeWire capture and runs a 1-frame `vold-asr` health check.

   * **GPU Failure & Cold Warm-Up Signalling (`REQ-OPS-03`, MUST):**

     * *Given* `vold-asr` returns `CUDA_OOM` or `CUDA_INIT_FAILED` during `warmup` or `transcribe`, *Then* `vold` discards the active utterance, emits `CUDA_UNAVAILABLE`, and returns to `IDLE`. `vold` MUST NOT fall back to CPU ASR or to Faster-Whisper, and MUST NOT count this reply toward the crash circuit breaker. The next trigger retries normally.

     * *Given* a trigger arrives while either worker is not warm, *Then* `vold` emits transient `COLD_WARMUP` at trigger time and emits `transient_cleared` for it when both workers report ready. Audio capture MUST NOT be delayed by warm-up.

     * *Given* an utterance ends for any reason (delivery, fallback, cancellation, or error) while any transient notice for it is still open, *Then* `vold` emits `transient_cleared` for each open notice **before** `utterance_completed`. No notice outlives its utterance.

   * **Stage 2 Unavailable (`REQ-OPS-04`, MUST):** *Given* `llama-server` is not reachable when Stage 2 would be called (breaker open, respawn failed, or `GET /health` not ready by the Stage 2 deadline):

     * In **Dictation Mode**, *Then* `vold` delivers Rule-Cleaner output (`REQ-CLN-03`) for the **entire** ASR transcript, whatever its length, with `fallback_used = true` and `fallback_reason = "llm_unavailable"`. No call to `llm.sock` (including `POST /tokenize`) is required or attempted on this path.

     * In **Command Mode**, *Then* `vold` aborts with outcome `LLM_UNAVAILABLE` (exit `1`), leaves the clipboard and target window unchanged, and injects no text.

   * **Worker Deadlines (`REQ-OPS-06`, MUST; values per `AS-10`):** A live worker that does not answer is handled the same way as a crashed one, so `vold` can never remain in `TRANSCRIBING` indefinitely.

     * **Transcription deadline:** `transcribe_timeout_base_ms + transcribe_timeout_per_audio_sec_ms × post-VAD audio seconds` (defaults `3,000 ms + 100 ms/s`; a `120 s` utterance has a `15,000 ms` deadline). The clock starts when the `transcribe` request is sent to a warm worker.

     * **Warm-up deadline:** `warmup_timeout_ms` (default `10,000 ms`) from the `warmup` request to the worker's ready reply.

     * *Given* either deadline expires, *Then* `vold` (1) sends `{"op":"cancel"}`, (2) sends `SIGKILL` to `vold-asr` if no `cancelled` reply arrives within `500 ms`, (3) zeroes and unlinks the utterance's PCM file, (4) emits `ASR_TIMEOUT` and returns to `IDLE`, and (5) restarts the worker under the `REQ-OPS-01` backoff, counting the event toward the crash circuit breaker.

     * A reply that arrives after the deadline is dropped by `utterance_id` and never dispatched.

     * *Given* the worker restart succeeds, *Then* the next trigger is accepted (never `BUSY` because of the timed-out utterance).

   * **Clipboard Protocol Check & Standalone Doctor (`REQ-OPS-07`, MUST):**

     * `voldctl doctor` MUST perform platform capability checks directly in the client process (binding Wayland registry globals for `ext-data-control-v1` / `zwlr_data_control_v1`, checking `$NIRI_SOCKET`, PipeWire, CUDA/RTX 2050, `evdev`, and `models.toml`) and query `ctl.sock` only as an optional live-status section.

     * *Given* the compositor exposes `ext-data-control-v1` or `zwlr_data_control_v1`, *Then* `voldctl doctor` and `voldctl status` report which protocol `vold` is using.

     * *Given* the compositor exposes neither, *Then* `vold` logs one `ERROR` line naming both protocols and exits with a non-zero status at startup, AND `voldctl doctor` exits `1` with `DATA_CONTROL_UNAVAILABLE` even when `vold` is offline (never exit `3` `Daemon Offline` when a required platform capability is missing).

## 3. Pinned Tech Stack & Offline Provisioning

| Stage | Pinned v1 Model | Runtime & Transport | Compute Target | 
| ----- | ----- | ----- | ----- | 
| **VAD** | **Silero VAD v5** | ONNX Runtime (CPU, in-process) | CPU (`< 50 MB` RAM) | 
| **Stage 1: ASR** | **NVIDIA Parakeet TDT 0.6B** *(v1 English)* | ONNX Runtime (CUDA EP) over `asr.sock` (NDJSON) | **RTX 2050 (CUDA)** | 
| **Stage 2: Cleanup / Command** | **Qwen2.5-0.5B-Instruct (`Q4_K_M` GGUF)** | `llama-server` over `llm.sock` (**HTTP-over-UDS**) | **Ryzen 5 7535HS CPU (AVX2)** (`n_ctx = 1024`) |

* **Offline Provisioning:** Milestone 1 delivers `~/.config/vold/models.toml` (pinned revisions, filenames, runtime versions, `sha256` digests), `voldctl models install --from-dir <path>`, and `voldctl models verify`. Zero outbound network calls at runtime.

* **Ephemeral PCM Ownership:** `vold` creates `$XDG_RUNTIME_DIR/vold/tmp/{utterance_id}.pcm` (`0600`), passes the path to `vold-asr` (read-only), and zeroes/unlinks it on completion, cancellation, crash, or startup sweep.

## 4. Functional Requirements (FR)

### 4.1 State Machine, Capture & Async Restore (`REQ-CAP`)

States: `IDLE`, `LISTENING_PTT`, `LISTENING_TOGGLE`, `LISTENING_CMD_DRAFT`, `LISTENING_CMD_CLIP`, `TRANSCRIBING`, `FORMATTING`, `STAGING_DISPATCH`, `TYPING_IN_PROGRESS`, `COMMAND_COPIED`.

* **No Post-Paste Dead Zone (`REQ-CAP-01`, MUST):** Immediately after emitting the synthetic paste shortcut (`Ctrl+V` / `Ctrl+Shift+V`), `vold` spawns an async background `pending_restore` task (`restore_delay_ms = 300 ms`) and transitions directly to `IDLE`.

  * *Given* `vold` has just dispatched a paste and `pending_restore` is active, *When* the user presses PTT, `toggle`, or `command --draft`, *Then* `vold` transitions immediately to `LISTENING_*` (never `BUSY`) while `pending_restore` finishes in the background.

  * *Given* `pending_restore` is active, *When* the user invokes `voldctl command --from-clipboard`, *Then* `vold` awaits `pending_restore` completion (max `300 ms`) before snapshotting the clipboard so it never transforms the just-staged dictation text.

* **Forward Paths from `FORMATTING` (`REQ-CAP-02`, MUST):**

  * **Command Clipboard Mode (`LISTENING_CMD_CLIP`):** `FORMATTING` → `COMMAND_COPIED` (publishes result to clipboard if source unchanged; zero synthetic keystrokes) → `IDLE`.

  * **Direct Typing Path:** `FORMATTING` → `TYPING_IN_PROGRESS` → `IDLE` if `sensitive == true`, OR (`allow_rich_clipboard_overwrite == false` AND clipboard has rich/oversized content), OR `strategy == "direct_type"`.

  * **Standard Paste Path:** `FORMATTING` → *(Pre-Staging Gate per `REQ-INJ-02`)* → `STAGING_DISPATCH` → *(Pre-Paste Gate per `REQ-INJ-02`, emit paste shortcut, spawn `pending_restore`)* → `IDLE`.

* **Input Transition Table (`REQ-CAP-04`, MUST):** `vold` MUST respond to each input event in each state exactly as the table below specifies. `COMMAND_COPIED` is a transient state that lasts only for the clipboard publication.

| Input Event | `IDLE` | `LISTENING_PTT` | `LISTENING_TOGGLE` | `LISTENING_CMD_DRAFT` | `LISTENING_CMD_CLIP` | `TRANSCRIBING` / `FORMATTING` / `STAGING_DISPATCH` | `TYPING_IN_PROGRESS` | `COMMAND_COPIED` | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **`evdev` PTT Press (`val=1`)** | → `LISTENING_PTT` | Ignore | `BUSY` | `BUSY` | `BUSY` | `BUSY` | `BUSY` | `BUSY` | 
| **`evdev` Key Repeat (`val=2`)** | Ignore | Ignore | Ignore | Ignore | Ignore | Ignore | Ignore | Ignore | 
| **`evdev` PTT Release (`val=0`)** | No-op | **Stop & Submit** | Ignore | Ignore | Ignore | Ignore | Ignore | Ignore | 
| **`voldctl toggle`** | → `LISTENING_TOGGLE` | `BUSY` | **Stop & Submit** | `BUSY` | `BUSY` | `BUSY` | `BUSY` | `BUSY` | 
| **`voldctl command --draft`** | → `LISTENING_CMD_DRAFT` | `BUSY` | `BUSY` | **Stop & Submit** | `BUSY` | `BUSY` | `BUSY` | `BUSY` | 
| **`voldctl command --from-clipboard`** | *(await `pending_restore`)* → `LISTENING_CMD_CLIP` | `BUSY` | `BUSY` | `BUSY` | **Stop & Submit** | `BUSY` | `BUSY` | `BUSY` | 
| **`voldctl stop`** | No-op | **Stop & Submit** | **Stop & Submit** | **Stop & Submit** | **Stop & Submit** | No-op | No-op | No-op | 
| **`voldctl cancel`** *(Niri `Mod+Escape`)* | No-op | **Abort** → `IDLE` | **Abort** → `IDLE` | **Abort** → `IDLE` | **Abort** → `IDLE` | **Abort** → `IDLE` *(emit `CANCELLED`)* | **Halt next chunk** → `IDLE` *(exit `6`)* | Exit `5` (`ALREADY_COMMITTED`) | 
| **`max_utterance_sec` Reached** | N/A | **Auto-Submit** | **Auto-Submit** | **Auto-Submit** | **Auto-Submit** | N/A | N/A | N/A | 

* **Utterance Limits & Silence (`REQ-CAP-03`, MUST):**

  * *Given* `vold` is in `LISTENING_*` and `max(1, max_utterance_sec - 15)` seconds elapse, *Then* `vold` emits transient `MAX_UTTERANCE_WARNING`.

  * *Given* post-VAD speech is `< 150 ms`, *When* submitted, *Then* `vold` returns to `IDLE` with `NO_SPEECH`.

* **Capture Device Failures (`REQ-CAP-05`, MUST):**

  * *Given* a trigger arrives and no PipeWire capture source exists, or the capture stream fails to start within `500 ms`, *Then* `vold` returns to `IDLE` with `MIC_UNAVAILABLE`.

  * *Given* `vold` is in `LISTENING_*`, *When* the PipeWire capture node is removed, or the device that delivered the PTT press is removed during `LISTENING_PTT`, *Then* `vold` aborts the utterance, discards captured audio, and returns to `IDLE` with `DEVICE_DISCONNECTED`.

  * *Given* a matching keyboard or microphone is plugged in while `vold` is running, *Then* it becomes usable for the next trigger without restarting `vold`.

### 4.2 Disfluency Cleanup & Golden Accuracy (`REQ-CLN`)

* **Cleanup Rules (`REQ-CLN-01`, MUST):** Strip vocal fillers (`um`, `uh`, `er`, `ah`, `mm`, non-semantic `like`/`you know`), collapse false starts, and resolve inline self-corrections.

* **Golden Reference Suite (`REQ-CLN-02`, MUST):** ≥ 100 clips (≥ 20 clips per category):

  * Negations: **0% flip rate**.

  * Numbers & Amounts: **0% numeric corruption**.

  * CLI Flags & Identifiers: **0% corruption**.

  * Literal *"like"*: **≥ 95% preserved** (≥ 19/20).

  * Genuine self-corrections: **≥ 90% resolved** (≥ 18/20).

  * Raw ASR WER and post-LLM accuracy MUST be logged separately.

  * The suite additionally contains **≥ 10 clips per non-default profile** (`code`, `prompt`, `document`); **≥ 90%** of each profile's clips MUST conform to that profile's prompt-level attributes (`REQ-CTX-03`).

* **Rule-Cleaner (`REQ-CLN-03`, MUST):** The Rule-Cleaner is deterministic and uses no model. It is the output path for every fallback (`timeout`, `sentinel_error`, `invalid_output`, `truncated`, `llm_unavailable`) and for all dictation when `cleanup_llm.enabled = false` (in which case `fallback_used = false`). It has **no dependency on `llama-server`**: it does not tokenize, does not chunk, and has no input length limit other than `max_utterance_sec`. When the Rule-Cleaner is selected before Stage 2 starts (Stage 2 disabled or unavailable), `REQ-TOK-01` and `REQ-TOK-03` do not apply to that utterance. It performs exactly these steps, in order:

  1. Remove whole-token fillers from the fixed list `um`, `uh`, `er`, `ah`, `mm`, `hmm` (case-insensitive), together with one adjoining comma.

  2. Collapse an immediately repeated token only when the token is in the fixed list `the`, `a`, `an`, `i`, `to`, `and`, `of`, `in`, `it`, `is`, `that`, `we`, `you`.

  3. Collapse runs of whitespace to one space and trim the ends.

  4. Apply dictionary replacements deterministically (`REQ-TOK-02` normalization, longest phrase first).

  5. Apply `ascii_punctuation` (`REQ-CTX-03`) to the text outside snippet sentinels.

  6. Apply the remaining deterministic steps (line-break handling, sentinel expansion, trailing space) exactly as ordered in `REQ-CTX-04`.

  * The Rule-Cleaner MUST NOT remove `like` or `you know`, MUST NOT attempt self-correction resolution, and MUST NOT alter digits, number words, negations, or any token containing `-` or `_`.

  * *Given* the full golden suite is run with `cleanup_llm.enabled = false`, *Then* negation flip rate, numeric corruption and flag/identifier corruption are each **0%**. The literal-*"like"* and self-correction thresholds do not apply to the Rule-Cleaner.

### 4.3 Niri Context Profiles & Focus-Lock Invariant (`REQ-CTX`)

* **Profile Selection (`REQ-CTX-01`, MUST):** Subscribe to Niri `WindowFocusChanged` and `WindowOpenedOrChanged`. The profile is resolved once, at trigger time, and is fixed for the utterance (subject to the terminal multiline-snippet recheck in `REQ-CTX-04`). `app_id` comparison is exact and case-insensitive. Evaluate in strict order, taking profiles in their declaration order in `config.toml` within each step:

  1. **Scoped title match:** the window's `app_id` is in the profile's `title_scope_app_ids` AND its title matches any of the profile's `match_title_regex`. A title regex is never evaluated for an `app_id` outside `title_scope_app_ids`.

  2. **`app_id` match:** the window's `app_id` is in the profile's `match_app_ids`.

  3. **`default` profile.**

  * *Given* `foot` with title `nvim main.rs`, *Then* the profile is `code`. *Given* `foot` with a shell title, *Then* the profile is `prompt`. *Given* a browser tab titled `vim tutorial`, *Then* the profile is `default`.

  * `command --from-clipboard` always uses the `default` profile, because its result is not delivered to a window.

* **Focus-Lock Latch Invariant (`REQ-CTX-02`, MUST):**

  * At trigger time, `vold` records `target_window_id = FocusedWindow.id` and initializes `focus_invalidated = false`. A trigger with no focused window never reaches this step (`REQ-PRV-04`).

  * *Given* an active utterance, *When* Niri emits `WindowFocusChanged` with any `window_id != target_window_id` (including `None`), *Then* `focus_invalidated` **permanently latches to `true`** for that utterance—even if focus subsequently returns to `target_window_id`.

  * *Given* `focus_invalidated == true` at dispatch (for Dictation or `command --draft`), *Then* `vold` MUST NOT paste or type into any window; in non-sensitive mode it copies to clipboard (`FOCUS_CHANGED_COPIED`, unless blocked by rich clipboard protection → `RECOVERY_BLOCKED_RICH_CLIPBOARD`), and in sensitive mode it discards (`FOCUS_CHANGED_DISCARDED`).

* **Profile Behaviour (`REQ-CTX-03`, MUST; values per `AS-05`):** Each profile is a fixed set of six attributes. No other per-profile behaviour exists in v1.

  | Attribute | Enforcement | `default` | `code` | `prompt` | `document` | 
  | ----- | ----- | ----- | ----- | ----- | ----- | 
  | `capitalize_sentences` (capitalize the first letter of each sentence) | Stage 2 prompt | `true` | `false` | `true` | `true` | 
  | `terminal_punctuation` (end the output with sentence punctuation) | Stage 2 prompt | `true` | `false` | `true` | `true` | 
  | `allow_newlines` (output may contain line breaks) | Deterministic | `false` | `false` | `false` | `true` | 
  | `allow_snippet_newlines` (a snippet body keeps its own line breaks) | Deterministic | `false` | `true` | `false` | `true` | 
  | `ascii_punctuation` (fold typographic quotes, dashes and ellipsis to ASCII) | Deterministic | `false` | `true` | `true` | `false` | 
  | `trailing_space` (append one space after the output) | Deterministic | `true` | `false` | `false` | `true` | 

  * **Prompt-level attributes** select the Stage 2 system-prompt variant (counted inside the `220`-token system budget). When `false`, Stage 2 is instructed to leave the ASR casing and final punctuation unchanged. Conformance is verified statistically by `REQ-CLN-02`.

  * **Deterministic attributes** are applied by `vold` after Stage 2 (and by the Rule-Cleaner) and hold for 100% of outputs.

  * *Given* `allow_newlines == false`, *When* the cleaned output contains `\n` or `\r`, *Then* `vold` replaces each run of line breaks with one space before dispatch, so that dictated text can never submit a shell command or a chat message.

  * *Given* `allow_newlines == true`, *Then* the spoken phrases `new line` and `new paragraph` produce `\n` and `\n\n` respectively.

* **Snippet Literalness, Deterministic Order & Terminal Multiline Recheck (`REQ-CTX-04`, MUST; per `AS-09`):** On both the Stage 2 path and the Rule-Cleaner path, `vold` applies the deterministic attributes in exactly this order:

  1. `ascii_punctuation` folding on the text **outside** snippet sentinels.

  2. If `allow_newlines == false`: replace each run of `\n` / `\r` in the text **outside** snippet sentinels with one space. Dictated speech therefore never produces a line break in such a profile.

  3. Sentinel expansion: each snippet body is inserted byte-identical to the stored `body`, with one exception: if `allow_snippet_newlines == false`, each run of `\n` / `\r` inside the body is replaced with one space. This is the only rule that may alter a snippet body.

  4. If `trailing_space == true`: append one space after the whole output.

  * **Terminal Multi-Line Delivery (Paste Only; per `AS-12`):** Whenever the final payload contains `\n` or `\r` and the target window's `app_id` is in `terminal_app_ids`:

    * `vold` MUST deliver it through the Standard Paste Path (`Ctrl+Shift+V`). `vold` MUST NOT type a line break into a terminal under any circumstance.

    * *Given* the Standard Paste Path is not available for the utterance (`sensitive == true`, a Protected Clipboard with `allow_rich_clipboard_overwrite == false`, or `strategy == "direct_type"`), *Then* `vold` replaces each run of `\n` / `\r` in the payload with one space and delivers the result by Direct Typing.

    * **Title recheck (defence in depth):** at the Pre-Staging Gate and at the Pre-Paste Gate, `vold` validates the window's last title received from the Niri event stream against the `code` profile's `match_title_regex` that granted `allow_snippet_newlines`. *Given* the title no longer matches or is unavailable (for example Neovim exited to a shell during inference), *Then* `vold` latches `focus_invalidated = true`, emits zero paste keystrokes, and routes to the recovery policy (`FOCUS_CHANGED_COPIED`, unless blocked by rich clipboard protection → `RECOVERY_BLOCKED_RICH_CLIPBOARD`).

    * **Stated limits:** a window title is evidence, not proof, that an editor is running (a shell in a directory named `nvim-config` also matches), and a title update can arrive after the editor has exited. The paste-only rule exists so that these two cases cannot type a line break into a shell.

  * `capitalize_sentences`, `terminal_punctuation` and `ascii_punctuation` MUST NOT change any byte inside a snippet body.

  * *Given* a snippet whose body is `“Bug”⏎Steps:` (typographic quotes, one line break), *Then* the delivered bytes are: in `document`, the body unchanged followed by one space; in `code` (inside a terminal: delivered by paste, or flattened to `“Bug” Steps:` when paste is unavailable), the body unchanged (line break intact) with no trailing space; in `prompt` (terminal shell) and `default`, `“Bug” Steps:` with no line break (no trailing space in `prompt`, one in `default`).

  * *Given* the `code` profile, *When* the user dictates the words `new line` outside any snippet, *Then* no line break is delivered.

### 4.4 Token Budgets, Tokenizer, Dictionary/Snippets & Chunking (`REQ-TOK`)

* **Tokenizer & Full-Prompt Budget (`REQ-TOK-01`, MUST):**

  * Token counts MUST be computed using the active GGUF model's tokenizer via `llama-server` `POST /tokenize` over `llm.sock`, and the exact count is the only basis for the `300`- and `400`-token limits. If `llama-server` is cold at trigger time, `vold` MUST NOT reject on an estimate, with one exception: plain text longer than `4,000` characters is rejected immediately as `SELECTION_TOO_LARGE`. All other input is accepted provisionally and checked exactly once the server is warm, before `/v1/chat/completions` is called.

  * Full-prompt budget (`n_ctx = 1024`, including template & special tokens): System Prompt + Matched Dictionary + Template `≤ 220` tokens; Input `≤ 400` tokens; Output `max_tokens` (`120` `< 5s`, `250` `5–15s`, `340` `> 15s` chunk / Command Mode); Headroom `≥ 64` tokens.

* **Dictionary & Snippet Matching (`REQ-TOK-02`, MUST):**

  * Normalize with Unicode NFKC, lowercase, and stripped outer punctuation. If matched dictionary entries exceed the `220`-token system budget, sort by **longest exact phrase first** and drop overflow entries.

  * If preceded by `"literally <trigger>"`, strip `"literally"` and emit the trigger as plain text. Otherwise replace matched triggers with atomic sentinels (`__VOLD_SNIPPET_N__`) before chunking or Stage 2.

  * If Stage 2 drops, alters, or duplicates any sentinel: in **Dictation Mode**, fall back to rule-cleaned ASR + deterministic expansion (`fallback_used = true`, `fallback_reason = "sentinel_error"`); in **Command Mode**, **hard abort** (`COMMAND_INVALID_OUTPUT`).

* **Long Dictation Chunking & Progress (`REQ-TOK-03`, MUST):**

  * Transcripts `> 300` tokens split on sentence boundaries (or non-overlapping word boundaries, `0`-token overlap, if unpunctuated), treating `__VOLD_SNIPPET_N__` as indivisible.

  * `vold` emits `chunk_progress` (`current_chunk`, `total_chunks`) over `events.sock` before each chunk (`"Formatting 2/3..."`). Per-chunk deadline is `6,000 ms`; total formatting ceiling is `≤ N × 6,000 ms`.

* **Stage 2 Completion & Truncation (`REQ-TOK-04`, MUST):** A Stage 2 response counts as a completed cleanup only if it is non-empty, its `finish_reason` is `stop`, and it passes the sentinel check.

  * *Given* a Stage 2 response whose `finish_reason` is `length` (the `max_tokens` cap was reached), *Then* `vold` discards that response in full. No part of a truncated response is ever delivered.

  * In **Dictation Mode**, *Then* the affected chunk is delivered through the Rule-Cleaner with `fallback_used = true`, `fallback_reason = "truncated"`.

  * In **Command Mode**, *Then* `vold` hard-aborts with `COMMAND_INVALID_OUTPUT` and leaves the clipboard and target window unchanged.

  * A truncated response counts as **not completed** in `cleanup_completed_rate`.

* **Multi-Chunk Fallback & Accounting (`REQ-TOK-05`, MUST):**

  * Fallback is decided **per chunk**. A chunk whose Stage 2 response completes (`REQ-TOK-04`) contributes its Stage 2 output; a chunk that fails for any reason contributes the Rule-Cleaner output for that chunk's own text. Completed chunks are never re-processed.

  * The final text is the chunk outputs in original order, joined by single spaces, and is delivered exactly once, after the last chunk resolves. No partial delivery occurs between chunks.

  * After a chunk fails with `llm_unavailable`, the remaining chunks skip Stage 2 and use the Rule-Cleaner. After any other failure reason, the remaining chunks still attempt Stage 2.

  * **Utterance summary:** `fallback_used = true` if at least one chunk fell back; `fallback_reason` is the reason of the **first** fallen-back chunk in transcript order; `fallback_chunks` and `total_chunks` report the counts (§8.3).

  * **Benchmark accounting:** completion is scored once per utterance. An utterance counts as completed in `cleanup_completed_rate` only if `fallback_chunks == 0`.

### 4.5 Command Mode (`REQ-CMD`)

* **Draft at Cursor (`REQ-CMD-01`, MUST):** `voldctl command --draft` ignores clipboard/selection, executes the spoken drafting instruction, and dispatches via the target application's standard insertion behavior (subject to `REQ-CTX-02` focus-drift and `REQ-PRV` privacy rules). *Note:* If text is highlighted in the target editor, standard insertion replaces it; users requiring guaranteed preservation MUST use `--from-clipboard`.

* **Transform Clipboard Pre-Recording Guards (`REQ-CMD-02`, MUST):** Before entering `LISTENING_CMD_CLIP`, `vold` inspects clipboard MIME types and content:

  * *Given* clipboard has `x-kde-passwordManagerHint` (or configured secret MIME), *Then* reject immediately with `COMMAND_BLOCKED_SENSITIVE_CLIPBOARD` (exit `7`).

  * *Given* clipboard has no `text/plain` MIME type (e.g., `image/png` only), *Then* reject immediately with `COMMAND_NON_TEXT_CLIPBOARD` (exit `1`).

  * *Given* clipboard plain text is empty or whitespace-only, *Then* reject immediately with `COMMAND_EMPTY_CLIPBOARD` (exit `1`).

  * *Given* clipboard plain text exceeds `400` tokens by exact count (or exceeds `4,000` characters while `llama-server` is cold, per `REQ-TOK-01`), *Then* reject immediately with `SELECTION_TOO_LARGE` (exit `1`).

* **Transform Clipboard Execution & Guard (`REQ-CMD-03`, MUST):**

  * After ASR, verify exact `tokens(clipboard + spoken_instruction) ≤ 400` via `/tokenize`; if exceeded, hard-abort with `SELECTION_TOO_LARGE`.

  * Before publishing, verify no new clipboard selection occurred since trigger. If changed, preserve the user's newer clipboard, emit zero keystrokes, and emit `COMMAND_ABORTED_CLIPBOARD_CHANGED`.

  * Otherwise publish transformed result (`FORMATTING` → `COMMAND_COPIED` → `IDLE`) with zero synthetic keystrokes.

* **Command Failure Rule (`REQ-CMD-04`, MUST — CRITICAL):** On timeout, cancellation, `SELECTION_TOO_LARGE`, `COMMAND_ABORTED_CLIPBOARD_CHANGED`, `LLM_UNAVAILABLE`, truncated output (`REQ-TOK-04`), or invalid/mutated-sentinel output, Command Mode **MUST NEVER** inject raw, cleaned, truncated, or Rule-Cleaner text.

### 4.6 Dispatch, Clipboard Snapshot Caps, Ownership & Direct Typing (`REQ-INJ`)

* **Clipboard Snapshot Policy (`REQ-INJ-01`, MUST):** Before staging, inspect the offered clipboard MIME types via `ext-data-control-v1` (fallback `zwlr_data_control_v1`) without reading any payload that will not be restored.

  * **Restorable types (`restorable_mimes`):** plain text (`text/plain;charset=utf-8`, `text/plain`, `UTF8_STRING`, `STRING`, `TEXT`, treated as one payload) and `text/html`.

  * **Ignorable types (`ignorable_mimes`):** auxiliary types that may be dropped on restore without loss the user can observe (defaults in §8.5, per `AS-07`).

  * *Given* every offered type is restorable or ignorable AND the combined restorable payload is `≤ 1 MiB`, *Then* the clipboard is a **Restorable Clipboard**: `vold` snapshots every restorable payload and uses the Standard Paste Path.

  * *Given* any other offered type (for example `image/png`, `text/uri-list`) OR a combined restorable payload `> 1 MiB`, *Then* the clipboard is a **Protected Clipboard**. When `allow_rich_clipboard_overwrite == false`, `vold` routes to Direct Typing instead of staging.

* **Pre-Staging Gate, Staging, Pre-Paste Gate & Async Restore (`REQ-INJ-02`, MUST):**

  * **Pre-Staging Gate (Before Clipboard Publication):** Immediately before publishing any payload to the clipboard, `vold` MUST re-evaluate `cancel_requested`, `sensitive`, `focus_invalidated`, the Surface-Ambiguity Gate (`REQ-PRV-04`), and (for multiline terminal payloads) the terminal editor-title check (`REQ-CTX-04`). If any condition fails, `vold` MUST NOT enter `STAGING_DISPATCH` and MUST perform **zero clipboard writes** (except non-sensitive focus-drift recovery where permitted by `REQ-PRV-03`).

  * **Staging:** Stage payload with `x-kde-passwordManagerHint` (`"secret"`) so DMS clipboard history ignores ephemeral dictation payloads. Wait `paste_settle_ms` (`20 ms`).

  * **Pre-Paste Gate (Before Paste Keystroke):** Immediately before the keystroke, `vold` evaluates, at one instant, `cancel_requested`, ownership (whether V.O.L.D's data-control source has received a compositor `cancelled` event), `sensitive` (including any newly tripped Surface-Ambiguity Gate), and `focus_invalidated` (including any terminal editor-title loss), and resolves them in the fixed order of `REQ-INJ-05`. The paste keystroke is emitted only if all four are clear.

  * Emit **`Ctrl+Shift+V`** if `app_id` is in `terminal_app_ids`, else **`Ctrl+V`**. Spawn async `pending_restore` (`300 ms`) and transition to `IDLE`. `pending_restore` re-offers every snapshotted restorable payload (plain text and `text/html`, byte-identical) **only if** V.O.L.D's data-control source has still NOT received `cancelled`.

* **Direct Typing Backend & Chunked Interruption (`REQ-INJ-03`, MUST):**

  * Priority: (1) `wtype` (Wayland virtual-keyboard, layout-independent), (2) `ydotool` fallback (US-QWERTY kernel-keymap dependent).

  * Emit in atomic chunks (`≤ 4` chars) separated by `type_chunk_delay_ms` (default `10 ms`), checking `focus_invalidated`, `target_lost` (Surface-Ambiguity Gate, `REQ-PRV-04`) and `cancel_requested` before **every** chunk. These checks read state that `vold` maintains from the Niri event stream (and the layer poll, if `OQ-05` (d) requires one); `vold` MUST NOT issue a Niri IPC request per chunk. Focus loss or target loss → halt, zero remainder, `PARTIAL_TYPING_ABORTED`. Cancel → halt before next chunk, zero remainder, exit `6`, `PARTIAL_TYPING_CANCELLED`.

  * Sustained throughput MUST be `≥ 200` characters/second on the reference laptop (`AS-06`).

* **Staging Abort Cleanup (`REQ-INJ-04`, MUST):** Whenever `STAGING_DISPATCH` ends without a paste keystroke, the staged payload MUST NOT remain on the clipboard under V.O.L.D's ownership, except where it is the intended recovery copy.

  * *Given* `voldctl cancel` is accepted during `STAGING_DISPATCH` (including the `paste_settle_ms` window), *Then* `vold` emits zero paste keystrokes and exactly one `CANCELLED` outcome. *If* V.O.L.D's data-control source has not received `cancelled`, it immediately re-offers the snapshotted previous clipboard; *otherwise* it leaves the user's newer clipboard untouched.

  * *Given* the Pre-Paste Gate resolves to the focus-loss row of `REQ-INJ-05` (V.O.L.D still owns the clipboard, utterance not sensitive), *Then* `vold` emits zero paste keystrokes, re-publishes the text **without** the `x-kde-passwordManagerHint` type as the recovery copy, does not restore the previous clipboard, and emits `FOCUS_CHANGED_COPIED`.

* **Gate Resolution Order (`REQ-INJ-05`, MUST):** When more than one gate condition holds, exactly one row applies: the first matching row from the top. Each abort row (rows 1–4) emits zero paste keystrokes, and every row emits exactly one final outcome.

  | Order | Condition at the gate | Clipboard action | Outcome | 
  | ----- | ----- | ----- | ----- | 
  | 1 | Ownership lost (user copied something newer), any other condition | **None.** The user's newer clipboard is never read, cleared, restored over, or overwritten. | `CANCELLED` if `cancel_requested`; else `TARGET_LOST_ABORTED_POST_STAGE` if `target_lost`; else `PRIVACY_ABORTED_POST_STAGE` if `sensitive`; else `DISPATCH_ABORTED_CLIPBOARD_CHANGED` | 
  | 2 | Owned, `cancel_requested` | Re-offer the previous clipboard snapshot | `CANCELLED` | 
  | 3 | Owned, `sensitive` | Re-offer the previous clipboard snapshot (clear if none) | `TARGET_LOST_ABORTED_POST_STAGE` if `target_lost`; else `PRIVACY_ABORTED_POST_STAGE` | 
  | 4 | Owned, `focus_invalidated` | Re-publish text as recovery copy (`REQ-INJ-04`) | `FOCUS_CHANGED_COPIED` | 
  | 5 | None of the above | Emit paste keystroke, spawn `pending_restore` | `PASTE_DISPATCHED` | 

  * **Ownership loss always takes precedence over recovery copying:** a focus change combined with a newer user copy, in either order, resolves to row 1 and the transcript is discarded.

### 4.7 Privacy Latching & Precedence (`REQ-PRV`)

* **One-Way Latch (`REQ-PRV-01`, MUST):** Evaluate `blacklist_app_ids` (exact, case-insensitive) and `blacklist_title_regex` at trigger, on every `WindowFocusChanged` / `WindowOpenedOrChanged`, at the Pre-Staging Gate, and at the Pre-Paste Gate. Once `sensitive = true`, it latches for the entire utterance.

* **Split Guarantee Around Publication (`REQ-PRV-02`, MUST):**

  * *Detected Pre-Staging:* Guaranteed **zero clipboard writes ever**. Must use direct typing (unavailable → `PRIVACY_NO_DIRECT_BACKEND`). Focus drift → discard (`FOCUS_CHANGED_DISCARDED`). Command Mode & SQLite history blocked (`PRIVACY_BLOCKED`).

  * *Detected Post-Staging (during `paste_settle_ms`):* Suppress paste keystrokes, immediately clear/restore staged clipboard *only if* V.O.L.D still owns the data-control source, skip history logging, emit `PRIVACY_ABORTED_POST_STAGE`.

* **Rich Clipboard Precedence (`REQ-PRV-03`, MUST):** In non-sensitive mode, if `allow_rich_clipboard_overwrite == false` and the clipboard is rich/protected, focus-drift recovery MUST NOT overwrite it; discard and emit `RECOVERY_BLOCKED_RICH_CLIPBOARD`.

* **Destinations Without a Focused Window & Surface-Ambiguity Gate (`REQ-PRV-04`, MUST; per `AS-08`, `AS-11`; conditional on `OQ-05`):**

  * **Gate state source:** `vold` maintains the set of mapped layer surfaces (namespace, output, `keyboard_interactivity`) and the focused window from the Niri event stream. If `OQ-05` (d) finds no layer-change event, `vold` refreshes the layer set every `layer_poll_interval_ms` (default `50 ms`); a surface that maps and takes focus inside one interval is an accepted residual race. Every gate evaluation reads this cached state.

  * **Ignored surfaces:** surfaces whose namespace is in `layer_ignore_namespaces`, and `vold-overlay` itself, are excluded from every rule below (`AS-11`).

  * **Surface-Ambiguity Gate (Window & Pop-up Paths; Evaluated at Trigger, Pre-Staging Gate, Pre-Paste Gate & Per-Chunk):** the gate trips when, on **any** output:

    * a mapped, non-ignored `LayerSurface` has `Exclusive` keyboard interactivity (for example a polkit password prompt) and is not the allowlisted pop-up established as holding focus, **even if `FocusedWindow` still reports an underlying window**; OR

    * one or more mapped, non-ignored `LayerSurface`s have `OnDemand` keyboard interactivity and Niri IPC does not establish whether the `FocusedWindow` or a specific allowlisted pop-up currently holds keyboard focus.

  * **Gate tripped at trigger time:** `vold` does not start recording and stays in `IDLE` with zero audio captured. PTT and `voldctl toggle` end in `NO_TARGET_WINDOW` (exit `1`); `voldctl command --draft` is governed by the single rule below.

  * **Gate tripped, or no focused window reported, mid-utterance:** `target_lost`, `focus_invalidated` and `sensitive` all latch to `true`; `vold` never falls back to the ordinary window path. The outcome depends on how far delivery has progressed, and the zero-side-effect guarantee applies only to the first phase:

    | Phase when the target is lost | Result | Outcome |
    | ----- | ----- | ----- |
    | Before staging/delivery begins (`LISTENING_*`, `TRANSCRIBING`, `FORMATTING`, Pre-Staging Gate) | Zero clipboard writes, zero keystrokes | `TARGET_LOST_DISCARDED` |
    | After staging, before the paste keystroke (`STAGING_DISPATCH`, Pre-Paste Gate) | Zero paste keystrokes; ownership-checked cleanup per `REQ-INJ-05` | `TARGET_LOST_ABORTED_POST_STAGE` |
    | After the first typed character (`TYPING_IN_PROGRESS`) | No further chunk starts; remainder zeroed; zero clipboard writes | `PARTIAL_TYPING_ABORTED` |

  * **Allowlisted pop-up (launcher dictation):** *Given* Niri reports no focused window AND identifies the pop-up holding keyboard focus AND that pop-up's namespace is in `layer_allow_namespaces`, *When* PTT or `voldctl toggle` is triggered, *Then* `vold` accepts the trigger with these fixed conditions:

    * The destination is recorded as that pop-up (namespace and output). The `default` profile applies.

    * `sensitive` is latched to `true` from the trigger: delivery is by Direct Typing only, with zero clipboard writes and no history row.

    * *When* the set of mapped, non-ignored keyboard-interactive layer surfaces changes in any way, or focus moves to another mapped surface, or any window gains focus during the utterance, *Then* `target_lost` and `focus_invalidated` latch: before the first typed character the utterance ends in `TARGET_LOST_DISCARDED`; after it, in `PARTIAL_TYPING_ABORTED`.

  * **`--draft` (single rule):** `voldctl command --draft` is rejected with `PRIVACY_BLOCKED` (exit `7`), with no recording, whenever there is no focused window or the Surface-Ambiguity Gate is tripped at trigger time. It never produces `NO_TARGET_WINDOW`.

  * **Any other case:** *Given* Niri reports no focused window and the allowlisted conditions are not all met (empty workspace, pop-up not identifiable, or pop-up not allowlisted, such as a polkit password prompt), *When* PTT or `voldctl toggle` is triggered, *Then* `vold` does not start recording, stays in `IDLE`, and emits `NO_TARGET_WINDOW` (`voldctl` exits `1`). No audio is captured and nothing is typed or copied.

  * **Fallback (Q-004b):** if `OQ-05` finds that Niri cannot identify the focused pop-up, the allowlisted path is disabled, every trigger without a focused window follows "Any other case", and the Surface-Ambiguity Gate remains active on the ordinary window path.

  * `command --from-clipboard` needs no destination window and is not affected by this requirement.

## 5. Unified Event, UI Copy, Destination & Test Matrix

**Fallback Detail Rule:** `fallback_used: true` (`"timeout" | "sentinel_error" | "invalid_output" | "truncated" | "llm_unavailable"`) is attached as metadata to the single final delivery outcome and rendered as a secondary `Fallback` badge—never emitted as a standalone outcome.

**Copy Ownership Rule:** `events.sock` carries codes only. `VoldStatusBar` maps each code to the copy, icon, accent and duration in this table, which is the single source for all four.

| Daemon Outcome / Event Code | Visible `VoldStatusBar` Copy | Carbon Icon + Accent | Text Destination | Duration | Test ID | 
| ----- | ----- | ----- | ----- | ----- | ----- | 
| `state: LISTENING_PTT / TOGGLE` | `"Listening"` *(+ profile)* | Red Mic Dot + `#4589ff` | N/A | Active | `AT-10`, `AT-12` | 
| `state: LISTENING_CMD_*` | `"Command"` *(+ mode)* | Terminal Icon + `#a56eff` | N/A | Active | `AT-11a`, `AT-11b` | 
| `state: TRANSCRIBING / FORMATTING` | `"Processing..."` / `"Formatting 2/3..."` | Spinner + `#33b1ff` | N/A | Active | `AT-12`, `AT-29` | 
| `transient: COLD_WARMUP` | `"Warming up..."` | Info Icon + `#33b1ff` | N/A | Until warm | `AT-19a` | 
| `transient: MAX_UTTERANCE_WARNING` | `"Recording limit approaching"` | Warning Icon + `#f1c21b` | N/A | `2,000 ms` | `AT-18b` |
| `transient: BUSY` | `"Busy"` *(inline badge)* | Warning Icon + `#f1c21b` | Unchanged | `1,500 ms` | `AT-14` | 
| `outcome: PASTE_DISPATCHED` | `"Text sent."` | Checkmark + `#42be65` | Active window (paste) | `1,200 ms` | `AT-01`, `AT-03` | 
| `outcome: TYPED_DIRECTLY` | `"Typed directly."` | Checkmark + `#42be65` | Active window (keys) | `1,200 ms` | `AT-16a` | 
| `outcome: COMMAND_COPIED` | `"Command result copied."` | Copy Icon + `#42be65` | Clipboard | `2,500 ms` | `AT-11a` | 
| `outcome: CANCELLED` | `"Cancelled."` | Stop Icon + `#c6c6c6` | Discarded | `1,500 ms` | `AT-01` | 
| `outcome: NO_SPEECH` | `"No speech detected."` | Info Icon + `#c6c6c6` | None | `1,500 ms` | `AT-18a` | 
| `outcome: DISPATCH_ABORTED_CLIPBOARD_CHANGED` | `"Clipboard changed. Paste aborted."` | Warning Icon + `#f1c21b` | Discarded; user copy kept | `3,500 ms` | `AT-23` | 
| `outcome: COMMAND_ABORTED_CLIPBOARD_CHANGED` | `"Clipboard changed. Result discarded."` | Warning Icon + `#f1c21b` | Discarded; user copy kept | `4,000 ms` | `AT-25` | 
| `outcome: COMMAND_EMPTY_CLIPBOARD` | `"Clipboard is empty."` | Warning Icon + `#f1c21b` | None | `3,000 ms` | `AT-27a` | 
| `outcome: COMMAND_NON_TEXT_CLIPBOARD` | `"Clipboard has no text."` | Warning Icon + `#f1c21b` | None | `3,000 ms` | `AT-27b` | 
| `outcome: COMMAND_BLOCKED_SENSITIVE_CLIPBOARD` | `"Secret clipboard blocked."` | Shield Icon + `#fa4d56` | None | `3,500 ms` | `AT-27c` | 
| `outcome: PRIVACY_ABORTED_POST_STAGE` | `"Window became private. Paste aborted."` | Shield Icon + `#fa4d56` | Discarded; staged cleared | `4,000 ms` | `AT-24` | 
| `outcome: TARGET_LOST_DISCARDED` | `"Target lost focus. Dictation discarded."` | Warning Icon + `#f1c21b` | Discarded | `4,000 ms` | `AT-45b`, `AT-52d`, `AT-52f`, `AT-52h` |
| `outcome: TARGET_LOST_ABORTED_POST_STAGE` | `"Target lost focus. Paste aborted."` | Warning Icon + `#f1c21b` | Discarded; staged cleared | `4,000 ms` | `AT-45c`, `AT-52i` | 
| `outcome: FOCUS_CHANGED_COPIED` | `"Focus changed. Text copied."` | Copy Icon + `#f1c21b` | Clipboard | `3,500 ms` | `AT-04`, `AT-06i` | 
| `outcome: RECOVERY_BLOCKED_RICH_CLIPBOARD` | `"Rich clipboard protected. Text discarded."` | Shield Icon + `#f1c21b` | Discarded | `4,000 ms` | `AT-17` | 
| `outcome: FOCUS_CHANGED_DISCARDED` | `"Private dictation discarded."` | Shield Icon + `#fa4d56` | Discarded | `4,000 ms` | `AT-05a` | 
| `outcome: PARTIAL_TYPING_ABORTED` | `"Focus lost. Partial text typed."` | Error Icon + `#fa4d56` | Partial keys; rest discarded | `4,500 ms` | `AT-08`, `AT-45d` | 
| `outcome: PARTIAL_TYPING_CANCELLED` | `"Cancelled. Partial text typed."` | Stop Icon + `#f1c21b` | Partial keys; rest discarded | `3,500 ms` | `AT-15` | 
| `outcome: COMMAND_TIMEOUT` | `"Command timed out. Clipboard unchanged."` | Error Icon + `#fa4d56` | None (preserved) | `4,500 ms` | `AT-02` | 
| `outcome: COMMAND_INVALID_OUTPUT` | `"Command failed. Clipboard unchanged."` | Error Icon + `#fa4d56` | None (preserved) | `4,500 ms` | `AT-13` | 
| `outcome: SELECTION_TOO_LARGE` | `"Input too large. Unchanged."` | Error Icon + `#fa4d56` | None (preserved) | `4,000 ms` | `AT-18c` | 
| `outcome: PRIVACY_BLOCKED` | `"Blocked in private window."` | Shield Icon + `#fa4d56` | None | `3,500 ms` | `AT-05b` | 
| `outcome: PRIVACY_NO_DIRECT_BACKEND` | `"Private typing unavailable. Discarded."` | Shield Icon + `#fa4d56` | Discarded | `4,000 ms` | `AT-05c` | 
| `outcome: MIC_UNAVAILABLE` | `"Microphone unavailable."` | Error Icon + `#fa4d56` | None | `3,500 ms` | `AT-19b` | 
| `outcome: DEVICE_DISCONNECTED` | `"Input device lost. Aborted."` | Error Icon + `#fa4d56` | Discarded | `3,500 ms` | `AT-19c` | 
| `outcome: TRANSCRIPTION_FAILED` | `"Transcription failed. Try again."` | Error Icon + `#fa4d56` | Discarded | `4,000 ms` | Recoverable request failure |
| `outcome: CLEANUP_FAILED` | `"Formatting failed. Nothing sent."` | Error Icon + `#fa4d56` | Discarded | `4,000 ms` | Recoverable request failure |
| `outcome: CAPTURE_FAILED` | `"Audio capture failed. Try again."` | Error Icon + `#fa4d56` | Discarded | `4,000 ms` | Recoverable request failure |
| `outcome: ASR_CRASH` | `"Speech engine crashed. Restarting."` | Error Icon + `#fa4d56` | Discarded | `4,000 ms` | `AT-20a` | 
| `outcome: ASR_TIMEOUT` | `"Speech engine timed out. Restarting."` | Error Icon + `#fa4d56` | Discarded | `4,000 ms` | `AT-49` | 
| `outcome: CUDA_UNAVAILABLE` | `"GPU unavailable. Check CUDA."` | Error Icon + `#fa4d56` | Discarded | `4,500 ms` | `AT-20b` | 
| `outcome: LLM_UNAVAILABLE` | `"Language model offline. Command aborted."` | Error Icon + `#fa4d56` | None (preserved) | `4,500 ms` | `AT-34b` | 
| `outcome: NO_TARGET_WINDOW` | `"No target window. Not started."` | Warning Icon + `#f1c21b` | None | `3,000 ms` | `AT-52a`, `AT-52e`, `AT-52f`, `AT-52h`, `AT-53` | 

## 6. UI & Visual Design Specification — IBM Carbon Design System (v11)

Component: **`VoldStatusBar`** (Layer-Shell `namespace = "vold-overlay"`, `keyboardInteractivity = None`, **click-through**).

| Role | Carbon Gray 100 (`g100`) Token | Hex Value | Usage | 
| ----- | ----- | ----- | ----- | 
| **Surface / Border** | `$layer-01` / `$border-subtle-01` | `#262626` / `#393939` | Container background, `1px solid`, `border-radius: 0px` | 
| **Primary / Secondary Text** | `$text-primary` / `$text-secondary` | `#f4f4f4` / `#c6c6c6` | Outcome copy (never elided) / metadata (elides first) | 
| **Listening Accent** | `$interactive` (`Blue 50`) | `#4589ff` | `3px` left accent bar + 30 Hz RMS waveform bars | 
| **Command / Processing** | `Purple 50` / `Cyan 40` | `#a56eff` / `#33b1ff` | Command accent / `2px` bottom indeterminate bar | 
| **Status Support** | `$support-success` / `warning` / `error` | `#42be65` / `#f1c21b` / `#fa4d56` | Outcome icon + `3px` left accent bar | 

* **Geometry, Motion & Accessibility:**

  * Placement: The Niri output named in the event's `output` field (`bottom-center`, `24px` bottom margin). `vold` sets `output` to the trigger window's output; when there is no trigger window (`NO_TARGET_WINDOW`, or a notice outside any utterance), it sets `output` to Niri's currently focused output, and to the first connected output if Niri reports none.

  * Dimensions: `min-height: 36px`, padding `8px 16px`, internal gap `12px`, `max-width: 420px`.

  * Motion (Carbon Productive): Entrance `150ms` (`cubic-bezier(0.2, 0, 0.38, 0.9)`), Exit `110ms` (`cubic-bezier(0.2, 0, 1, 0.9)`). When `reduced_motion = true`, disable slide/fade and replace 30 Hz waveform with a static level bar.

  * Typography: **IBM Plex Sans** (`12px` Regular/Medium) for status copy; **IBM Plex Mono** (`12px`) for profile, chunk count, and `Fallback` badge. Outcome copy wraps up to 2 lines at `150%` text scale; metadata elides first.

* **Reference Frames:**

  * *Listening:* `[3px #4589ff] [Red Dot] Listening  [30Hz Bars]  code`

  * *Processing (Multi-chunk):* `[3px #33b1ff] [Spinner] Formatting 2/3...  [2px bottom bar]`

  * *Recovery + Fallback:* `[3px #f1c21b] [Copy Icon] Focus changed. Text copied.  [Fallback]`

## 7. Security & Threat Model

* **Threat Model:** Same-user local desktop session. `vold` protects against accidental leakage to clipboard managers, wrong windows, and disk history—not against a compromised root user or malicious processes running as the same UID.

* **Privilege Minimization:** `input` group membership grants read access to `/dev/input/event*`. `vold` MUST NEVER log raw keystrokes, MUST only inspect configured PTT keycodes, and MUST drop all other `evdev` events immediately.

* **Socket & File Permissions:** `$XDG_RUNTIME_DIR/vold/` MUST be `0700`; all sockets (`ctl.sock`, `events.sock`, `asr.sock`, `llm.sock`) and ephemeral PCM files MUST be `0600`.

* **Transcript Logging:** `history_enabled = false` by default. Daemon logs (`runit`/`svlogd`) MUST NEVER print raw or cleaned transcript text at `INFO`/`WARN`/`ERROR` levels.

## 8. IPC Contracts, Data Schemas, Configuration & Benchmarks

### 8.1 Control Socket (`$XDG_RUNTIME_DIR/vold/ctl.sock`, NDJSON) & Exit Codes

```jsonc
// Requests:
{"cmd":"toggle"}
{"cmd":"stop"}
{"cmd":"cancel"}
{"cmd":"command","mode":"draft"|"from_clipboard"}
{"cmd":"status"}
{"cmd":"attach-session","wayland_display":"wayland-1","niri_socket":"/run/user/1000/niri.sock"}
{"cmd":"doctor"}
{"cmd":"models","action":"verify"|"list"|"install","from_dir":"/path/to/dir"}
{"cmd":"dict","action":"add"|"remove"|"list","spoken":"...","canonical":"..."}
{"cmd":"snippet","action":"add"|"remove"|"enable"|"disable"|"list","trigger":"...","body":"..."}
{"cmd":"history","action":"list"|"purge","limit":20}

// Response / Error:
{"ok":true,"state":"LISTENING_TOGGLE","utterance_id":42}
{"ok":false,"code":"BUSY","exit_code":4,"message":"Utterance 42 active"}

```

* **Standalone `voldctl doctor`:** `voldctl doctor` runs local platform probes (Wayland data-control protocol check per `REQ-OPS-07`, `$NIRI_SOCKET`, PipeWire, CUDA, `evdev`, `models.toml`) directly before optionally querying `{"cmd":"doctor"}` on `ctl.sock` (which resets crash circuit breakers and returns live worker status when the daemon is running). If a required platform capability fails while `vold` is offline, `voldctl doctor` exits `1` with the specific diagnostic code (e.g., `DATA_CONTROL_UNAVAILABLE`) rather than exit `3`.

**`voldctl` Exit Codes:** `0` Success, `1` General/IPC/Validation/Platform-Capability Error, `2` Invalid Args, `3` Daemon Offline, `4` `BUSY`, `5` `ALREADY_COMMITTED`, `6` `PARTIAL_TYPING_CANCELLED`, `7` `PRIVACY_BLOCKED`, `8` `MODEL_VERIFY_FAILED`.

### 8.2 Worker Contracts (`asr.sock` NDJSON & `llm.sock` HTTP-over-UDS)

* **`asr.sock` (NDJSON):**

  * Requests: `{"op":"transcribe","utterance_id":42,"pcm_path":"..."}`, `{"op":"cancel","utterance_id":42}`, `{"op":"warmup"}`, `{"op":"unload"}`.

  * Responses: `{"utterance_id":42,"status":"ok","text":"...","latency_ms":210}` | `{"utterance_id":42,"status":"cancelled"}` | `{"utterance_id":42,"status":"error","code":"CUDA_OOM","message":"..."}`.

* **`llm.sock` (HTTP-over-UDS):** `llama-server --host $XDG_RUNTIME_DIR/vold/llm.sock` serving `GET /health`, `POST /tokenize`, and `POST /v1/chat/completions`. Cancellation aborts the in-flight HTTP request and closes the UDS stream.

### 8.3 Events Socket (`$XDG_RUNTIME_DIR/vold/events.sock`, NDJSON Payloads)

The key `event` and the event names below are canonical and supersede the `type` / `outcome` naming of v2.6. Every line is one JSON object. `state_snapshot` is sent once on client connect.

```json
{"event":"state_snapshot","state":"LISTENING_PTT","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":false,"output":"eDP-1"}
{"event":"state_changed","state":"FORMATTING","mode":"ptt","utterance_id":42,"profile":"code","app_id":"foot","sensitive":false,"output":"eDP-1"}
{"event":"audio_level","utterance_id":42,"rms":0.42}
{"event":"chunk_progress","utterance_id":42,"current_chunk":2,"total_chunks":3}
{"event":"transient_notice","code":"BUSY","utterance_id":42,"duration_ms":1500,"output":"eDP-1"}
{"event":"transient_notice","code":"COLD_WARMUP","utterance_id":42,"duration_ms":null,"output":"eDP-1"}
{"event":"transient_cleared","code":"COLD_WARMUP","utterance_id":42}
{"event":"utterance_completed","utterance_id":42,"outcome":"FOCUS_CHANGED_COPIED","destination":"clipboard","fallback_used":true,"fallback_reason":"timeout","fallback_chunks":1,"total_chunks":1,"output":"eDP-1","duration_ms":3500}

```

* `mode` is one of `ptt`, `toggle`, `command_draft`, `command_clip`. When `state` is `IDLE`, `utterance_id`, `mode`, `profile` and `app_id` are `null`.

* `destination` is one of `window_paste`, `window_keys`, `clipboard`, `none`, `discarded`, `partial_keys`.

* `output` is present on every `state_snapshot`, `state_changed`, `transient_notice` and `utterance_completed`, and is resolved as §6 specifies. For `NO_TARGET_WINDOW`, `utterance_id` is `null` and `output` is Niri's focused output.

* `fallback_chunks` and `total_chunks` follow `REQ-TOK-05`; an unchunked utterance reports `total_chunks = 1`.

* A `transient_notice` with `duration_ms: null` stays visible until the matching `transient_cleared`. `vold` clears every open notice of an utterance before its `utterance_completed` (`REQ-OPS-03`); independently, `VoldStatusBar` MUST drop all notices for an `utterance_id` when it receives that utterance's `utterance_completed`.

* `app_id` MUST be `null` in every event of an utterance whose `sensitive` flag is `true`.

### 8.4 SQLite Schema (`~/.local/share/vold/vold.db`, WAL Mode)

```sql
CREATE TABLE IF NOT EXISTS dictionary (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    spoken_norm TEXT NOT NULL UNIQUE,
    canonical TEXT NOT NULL,
    case_insensitive INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS snippets (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    trigger_norm TEXT NOT NULL UNIQUE,
    body TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    utterance_id INTEGER NOT NULL,
    mode TEXT NOT NULL,
    app_id TEXT,
    profile TEXT NOT NULL,
    raw_asr TEXT NOT NULL,
    final_text TEXT NOT NULL,
    outcome TEXT NOT NULL,
    fallback_used INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

```

### 8.5 Complete Reference Configuration (`~/.config/vold/config.toml`)

Every key below has a requirement that defines its effect. `max_vram_mb` and `max_ram_mb` are removed: the §2 memory figures are benchmark targets, not runtime limits.

```toml
[general]
ptt_key = "KEY_F13"                           # Sole default; use keyd on laptops without F13
ptt_device_match = "keyd virtual keyboard"    # Glob or exact evdev device name; "*" = any keyboard. No match -> REQ-OPS-05
max_utterance_sec = 120                       # REQ-CAP-03, 5–120 seconds
idle_unload_sec = 600                         # REQ-OPS-01
history_enabled = false                       # Normative default: disabled

[hardware]
cuda_device = "0"                             # CUDA device index passed to vold-asr

[asr]
engine = "parakeet-tdt-0.6b"                  # v1 pinned English baseline
language = "en"
vad_threshold = 0.5                           # Silero speech-probability threshold used to trim silence
transcribe_timeout_base_ms = 3000             # REQ-OPS-06
transcribe_timeout_per_audio_sec_ms = 100     # REQ-OPS-06
warmup_timeout_ms = 10000                     # REQ-OPS-06

[cleanup_llm]
enabled = true                                # false -> all dictation uses the Rule-Cleaner (REQ-CLN-03); Command Mode -> LLM_UNAVAILABLE
model_path = "~/.local/share/vold/models/qwen2.5-0.5b-instruct-q4_k_m.gguf"
n_gpu_layers = 0                              # CPU default for the 0.5B model; all layers offloaded if OQ-01 selects 1.5B
n_ctx = 1024
temperature = 0.05

[injection]
strategy = "clipboard_paste"                  # "clipboard_paste" | "direct_type"
paste_settle_ms = 20
restore_delay_ms = 300
type_chunk_delay_ms = 10                      # REQ-INJ-03
max_clipboard_snapshot_bytes = 1048576        # 1 MiB, combined restorable payload
restorable_mimes = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT", "text/html"]
ignorable_mimes = ["TARGETS", "TIMESTAMP", "MULTIPLE", "SAVE_TARGETS", "text/_moz_htmlcontext", "text/_moz_htmlinfo", "chromium/x-*"]  # AS-07, OQ-04
allow_rich_clipboard_overwrite = false
terminal_app_ids = ["foot", "Alacritty", "kitty", "org.wezfurlong.wezterm", "ghostty", "herdr-app"]

[privacy]
blacklist_app_ids = ["org.keepassxc.KeePassXC", "bitwarden", "1password"]   # exact, case-insensitive
blacklist_title_regex = ["(?i)incognito", "(?i)private browsing", "(?i)\\bsudo\\b"]
secret_clipboard_mimes = ["x-kde-passwordManagerHint"]
layer_allow_namespaces = []                   # REQ-PRV-04; DMS launcher namespace supplied by OQ-05. Empty = launcher dictation off
layer_ignore_namespaces = []                  # REQ-PRV-04, AS-11; persistent DMS surfaces (bar, dock) supplied by OQ-05 (c). Never list a password prompt
layer_poll_interval_ms = 50                   # REQ-PRV-04; used only if OQ-05 (d) finds no layer-change event

[ui]
reduced_motion = false

# Profiles are evaluated in declaration order (REQ-CTX-01). Attributes: REQ-CTX-03.
[profiles.code]
match_app_ids = ["code", "dev.zed.Zed", "neovide"]
title_scope_app_ids = ["foot", "Alacritty", "kitty", "org.wezfurlong.wezterm", "ghostty", "herdr-app"]
match_title_regex = ["(?i)\\b(nvim|vim|helix)\\b"]
capitalize_sentences = false
terminal_punctuation = false
allow_newlines = false
allow_snippet_newlines = true
ascii_punctuation = true
trailing_space = false

[profiles.prompt]
match_app_ids = ["foot", "Alacritty", "kitty", "org.wezfurlong.wezterm", "ghostty", "herdr-app"]
title_scope_app_ids = ["firefox", "chromium", "google-chrome", "brave-browser"]
match_title_regex = ["(?i)(ChatGPT|Claude|Gemini|Perplexity)"]
capitalize_sentences = true
terminal_punctuation = true
allow_newlines = false
allow_snippet_newlines = false
ascii_punctuation = true
trailing_space = false

[profiles.document]
match_app_ids = ["obsidian", "libreoffice-writer"]
title_scope_app_ids = []
match_title_regex = []
capitalize_sentences = true
terminal_punctuation = true
allow_newlines = true
allow_snippet_newlines = true
ascii_punctuation = false
trailing_space = true

[profiles.default]
capitalize_sentences = true
terminal_punctuation = true
allow_newlines = false
allow_snippet_newlines = false
ascii_punctuation = false
trailing_space = true

```

### 8.6 Reference Niri `config.kdl`

```kdl
spawn-at-startup "voldctl" "attach-session"
binds {
    Mod+Shift+V { spawn "voldctl" "toggle"; }
    Mod+Alt+V   { spawn "voldctl" "command" "--draft"; }
    Mod+Alt+C   { spawn "voldctl" "command" "--from-clipboard"; }
    Mod+Escape  { spawn "voldctl" "cancel"; }
}
layer-rule {
    match namespace="^vold-overlay$"
    block-out-from "screencast"
}

```

### 8.7 Realistic Deadlines & Benchmark Methodology *(Targets Pending Milestone 1)*

| Band / Mode | `max_tokens` | Stage 2 Deadline | Warm `p50` / `p95` Target *(n ≥ 50 runs/band)* | 
| ----- | ----- | ----- | ----- | 
| **Short (`< 5.0s`)** | `120` | `1,500 ms` | `p50 ≤ 1,100 ms` / `p95 ≤ 1,800 ms` | 
| **Medium (`5.0s – 15.0s`)** | `250` | `3,500 ms` | `p50 ≤ 2,500 ms` / `p95 ≤ 4,000 ms` | 
| **Long (`> 15.0s`, per 300-tok chunk)** | `340` | `6,000 ms` | `≤ N × 6,000 ms` total; reported per chunk | 
| **Command Mode** | `340` | `8,000 ms` | `p50 ≤ 4,500 ms` / `p95 ≤ 8,500 ms` | 
| **Cold Start (post-`idle_unload_sec`)** | `120` | `1,500 ms` | `≤ cold_start_target_ms` (provisional: `4,000 ms`, with parallel warm-up) | 

* **Denominator:** All non-cancelled runs with post-VAD speech `≥ 150 ms`.

* **Latency Endpoints:** Stage pipeline, used for Milestone 1 before dispatch exists (`t_stage2_done - t_stop`); Paste (`t_paste_key_emitted - t_stop`); Direct Typing (Time-to-First-Char `t_first_char - t_stop`, total duration logged separately); Command `--from-clipboard` (`t_clipboard_published - t_stop`). The `p50`/`p95` targets in the table apply to the end-to-end endpoints; the stage-pipeline figure is reported against the same targets minus `50 ms`.

* **Release Gates (Reported Separately):** `cleanup_completed_rate ≥ 90%` (fallback runs of any reason count as not completed); `golden_accuracy_pass = 100%` of `REQ-CLN-02`; Rule-Cleaner safety thresholds of `REQ-CLN-03` met; `p95` latency and peak VRAM/RSS within the targets the owner accepts after Milestone 1 (`OQ-03`).

* **Provisional Targets (`OQ-03`, Q-009):** Every latency and memory figure in this section and in §2 is provisional until the owner reviews the Milestone 1 benchmark report. Missing a provisional figure does not fail Milestone 1; it triggers the owner's accept-or-optimise decision for that figure.

## 9. Engineering Milestones & Exit Criteria

Each milestone's exit criteria use only tests whose subject is delivered in that milestone or earlier.

1. **Milestone 1 — Core CUDA Pipeline, Rule-Cleaner, Manifest & Reference Benchmark:**

   * *Deliverables:* PipeWire + Silero VAD + `vold-asr` (Parakeet TDT 0.6B ONNX/CUDA) + managed `llama-server` (`llm.sock`), Rule-Cleaner, `models.toml` + offline installer, and a measured benchmark report on the Ryzen 5 7535HS + RTX 2050 closing `OQ-01` to `OQ-03`.

   * *Exit Criteria:* `AT-07a`, `AT-22a`, `AT-33`, `AT-34c`, `AT-43a`, `AT-49` *(verified via the stage-pipeline test harness; `events.sock` wire verification deferred to Milestone 2)* pass; `OQ-01` resolved by its rule; the benchmark report (latency, VRAM, RSS) delivered to the owner and each provisional figure either accepted or assigned for optimisation (`OQ-03`).

2. **Milestone 2 — Niri IPC, `evdev`/`keyd`, Wayland Dispatch & Void `runit`:**

   * *Deliverables:* Full `vold` state machine, profiles, `pending_restore`, `wtype`/`ydotool` direct typing, data-control ownership checks, privacy latching, Turnstile/`runit` service, `udev` rules, `voldctl` CLI, and `events.sock`. Closes `OQ-04`. **Entry criterion:** `OQ-05` closed, and `layer_ignore_namespaces` and `layer_allow_namespaces` populated from it, before dispatch work starts.

   * *Exit Criteria:* `AT-01` to `AT-06k`, `AT-07b`, `AT-08` to `AT-11b`, `AT-13` to `AT-21c`, `AT-22b`, `AT-23` to `AT-28`, `AT-31`, `AT-32`, `AT-34a`, `AT-34b`, `AT-35`, `AT-36a`, `AT-36b`, `AT-38a` to `AT-42`, `AT-43b` to `AT-46`, `AT-48a`, `AT-48b`, `AT-49` *(wire event on `events.sock`)*, `AT-50`, `AT-52a` to `AT-52i`, `AT-54`, `AT-55` to `AT-57` pass (withdrawn IDs excluded; `AT-52b` to `AT-52d` and `AT-52g` apply only if `OQ-05` enables the allowlisted path).

3. **Milestone 3 — Carbon `VoldStatusBar` (DMS/Quickshell) & Polish:**

   * *Deliverables:* Quickshell `VoldStatusBar` widget wired to `events.sock` with Carbon `g100` tokens, `chunk_progress`, `Fallback` badge, and multi-monitor/reduced-motion support.

   * *Exit Criteria:* `AT-12`, `AT-29`, `AT-30`, `AT-47`, `AT-53` pass; full acceptance suite green.

## 10. Acceptance-Test Matrix

**Verification-layer rule:** Unless a row says otherwise, an outcome or transient code in a pass criterion means the corresponding `events.sock` payload (`utterance_completed.outcome`, `transient_notice.code`, `fallback_used`, `duration_ms`). For Milestone 1 tests run before `events.sock` exists (such as `AT-49`), the pipeline test harness verifies the daemon's internal outcome, cleanup, and recovery state directly, and Milestone 2 verifies the `events.sock` wire event. Rendered copy, icon, accent and on-screen duration are verified once, for every §5 row, by `AT-30`.

**Granularity:** Suffixed IDs are single-scenario tests. `AT-07a`, `AT-07b`, `AT-12` and `AT-30` are suites by design.

| Test ID | Requirement | Scenario & Explicit Pass Criterion | 
| ----- | ----- | ----- | 
| **AT-01** | `REQ-CAP-04` | Cancel utterance A mid-inference (`Mod+Escape`), immediately trigger B. **Pass:** A emits `CANCELLED`, A's late worker reply is dropped, only B dispatches. | 
| **AT-02** | `REQ-CMD-04` | `command --from-clipboard` with a forced 8 s Stage 2 timeout. **Pass:** Original clipboard byte-identical; `COMMAND_TIMEOUT` with `duration_ms = 4500`; zero synthetic keystrokes. | 
| **AT-03** | `REQ-INJ-02` | Dictate text; copy `"KEEP_ME"` during the 300 ms `pending_restore`. **Pass:** Compositor `cancelled` fires; `"KEEP_ME"` preserved; DMS clipboard history has no dictation entry. | 
| **AT-04** | `REQ-CTX-02` | Switch window A → B → A during inference, with a forced Stage 2 timeout. **Pass:** `focus_invalidated` latches; zero paste keystrokes; `FOCUS_CHANGED_COPIED` with `fallback_used = true`, `fallback_reason = "timeout"`. | 
| **AT-05a** | `REQ-PRV-02` | Dictate in KeePassXC and switch focus away before dispatch. **Pass:** Zero clipboard writes; `FOCUS_CHANGED_DISCARDED`. | 
| **AT-05b** | `REQ-PRV-02` | Invoke `command --draft` while KeePassXC is focused. **Pass:** Rejected immediately with exit `7` and `PRIVACY_BLOCKED`. | 
| **AT-05c** | `REQ-PRV-02` | Dictate in KeePassXC with both `wtype` and `ydotool` unavailable. **Pass:** Zero clipboard writes; `PRIVACY_NO_DIRECT_BACKEND`. | 
| **AT-06a** | `REQ-TOK-02` | Dictate `"insert bug template"` (single-line snippet body) in the `default` profile. **Pass:** Snippet body delivered byte-identical, followed by the profile's one trailing space; `fallback_used = false`. | 
| **AT-06b** | `REQ-TOK-02` | Dictate `"literally insert bug template"`. **Pass:** The words `insert bug template` delivered as plain text; `"literally"` absent; no expansion. | 
| **AT-06c** | `REQ-TOK-02` | Dictate a snippet trigger with Stage 2 stubbed to mutate the sentinel. **Pass:** Rule-Cleaner output with exact snippet expansion; `fallback_reason = "sentinel_error"`. | 
| **AT-07a** | `REQ-CLN-02`, `§8.7` | Run the golden suite (≥ 100 clips, plus ≥ 10 per non-default profile) and ≥ 50 runs/band through the stage pipeline. **Pass:** 0% negation/number/flag corruption; ≥ 95% literal *"like"*; ≥ 90% self-correction; ≥ 90% profile conformance; `cleanup_completed_rate ≥ 90%`; stage-pipeline `p50`/`p95` and peak VRAM/RSS measured and reported against the provisional targets (`OQ-03`). | 
| **AT-07b** | `§8.7` | Run ≥ 50 runs/band end to end for Paste, Direct Typing and `--from-clipboard`. **Pass:** Each endpoint's `p50`/`p95` within the §8.7 targets. | 
| **AT-08** | `REQ-INJ-03` | Dictate a paragraph in KeePassXC; switch focus mid-direct-typing. **Pass:** No chunk starts after the focus event; zero clipboard writes; `PARTIAL_TYPING_ABORTED`. | 
| **AT-09** | `REQ-INJ-02` | Dictate `"approved"`; manually copy `"approved"` during `pending_restore`. **Pass:** Compositor `cancelled` fires; restore skipped. | 
| **AT-10** | `REQ-CAP-04` | `voldctl toggle` starts; a second `voldctl toggle` stops and submits. **Pass:** Second call exits `0`; state becomes `TRANSCRIBING`; no `BUSY`. | 
| **AT-11a** | `REQ-CMD-03` | `command --from-clipboard` with a plain-text clipboard and a spoken instruction. **Pass:** Transformed result on clipboard; `COMMAND_COPIED`; zero synthetic keystrokes. | 
| **AT-11b** | `REQ-CMD-01` | `command --draft` with a paragraph highlighted in a GUI editor. **Pass:** Draft inserted through the standard path; the highlighted paragraph is replaced; `PASTE_DISPATCHED` or `TYPED_DIRECTLY`. | 
| **AT-12** | `§6`, `§8.3` | Render `VoldStatusBar` on 2 monitors (`1.0x`/`1.5x`), at `150%` text scale, with `reduced_motion`, and reconnect it mid-recording. **Pass:** Bar appears on the trigger window's output; outcome copy never elided; no slide or 30 Hz animation under `reduced_motion`; `state_snapshot` restores `"Listening"`; pointer events pass through; keyboard focus never moves to the bar. | 
| **AT-13** | `REQ-CMD-04` | Command Mode with Stage 2 stubbed to duplicate a sentinel. **Pass:** Clipboard unchanged; `COMMAND_INVALID_OUTPUT`; zero synthetic keystrokes. | 
| **AT-14** | `REQ-CAP-04` | Invoke `command --draft` while `LISTENING_CMD_CLIP` is active. **Pass:** Exit `4`; `transient_notice` `BUSY` with `duration_ms = 1500`; state remains `LISTENING_CMD_CLIP`. | 
| **AT-15** | `REQ-INJ-03` | Invoke `voldctl cancel` (`Mod+Escape`) mid-direct-typing. **Pass:** No further chunk starts; exit `6`; `PARTIAL_TYPING_CANCELLED`. | 
| **AT-16a** | `REQ-INJ-03` | Complete uninterrupted direct typing via `wtype`. **Pass:** Full text delivered; `TYPED_DIRECTLY` with `duration_ms = 1200`. | 
| **AT-16b** | `REQ-INJ-03` | Repeat with `wtype` absent and `ydotool` present (US-QWERTY). **Pass:** Full text delivered; `TYPED_DIRECTLY`. | 
| **AT-17** | `REQ-PRV-03` | Place `image/png` on the clipboard (`allow_rich_clipboard_overwrite = false`), dictate, switch focus away. **Pass:** Image preserved; `RECOVERY_BLOCKED_RICH_CLIPBOARD`. | 
| **AT-18a** | `REQ-CAP-03` | Submit `< 150 ms` of speech. **Pass:** Returns to `IDLE` with `NO_SPEECH`. | 
| **AT-18b** | `REQ-CAP-03` | Record continuously to `max_utterance_sec`. **Pass:** `MAX_UTTERANCE_WARNING` at `max_utterance_sec - 15`; auto-submit at the cap. | 
| **AT-18c** | `REQ-CMD-03` | `--from-clipboard` with a `390`-token clipboard and a `30`-token spoken instruction. **Pass:** Exact post-ASR check fails; clipboard unchanged; `SELECTION_TOO_LARGE`. | 
| **AT-19a** | `REQ-OPS-01`, `REQ-OPS-03` | Wait `idle_unload_sec`, then press `KEY_F13` via `keyd` and dictate. **Pass:** `COLD_WARMUP` notice at trigger; `transient_cleared` when both workers are ready; dispatch `≤ cold_start_target_ms` (owner-accepted limit from `OQ-03`; provisional default `4,000 ms`) after stop. | 
| **AT-19b** | `REQ-CAP-05` | Trigger dictation with no PipeWire capture source. **Pass:** Returns to `IDLE` with `MIC_UNAVAILABLE` within `500 ms`. | 
| **AT-19c** | `REQ-CAP-05` | Unplug the active USB microphone mid-recording, then replug and dictate. **Pass:** First utterance ends in `DEVICE_DISCONNECTED`; second succeeds without restarting `vold`. | 
| **AT-20a** | `REQ-OPS-01` | `SIGKILL` `vold-asr` mid-transcription. **Pass:** `ASR_CRASH`; worker restarted after `1 s`; next utterance succeeds. | 
| **AT-20b** | `REQ-OPS-03` | Stub `vold-asr` to return `CUDA_OOM`. **Pass:** `CUDA_UNAVAILABLE`; no CPU or Whisper fallback; crash counter unchanged; next trigger retries. | 
| **AT-20c** | `REQ-OPS-02` | Suspend and resume the laptop, then dictate. **Pass:** PipeWire capture recycled; `vold-asr` health check passes; dictation succeeds without manual action. | 
| **AT-21a** | `REQ-CTX-01`, `REQ-INJ-02` | Dictate in `foot` running `nvim`. **Pass:** Profile `code`; `Ctrl+Shift+V` emitted. | 
| **AT-21b** | `REQ-CTX-01`, `REQ-INJ-02` | Dictate in `foot` at a shell prompt. **Pass:** Profile `prompt`; `Ctrl+Shift+V` emitted. | 
| **AT-21c** | `REQ-CTX-01`, `REQ-INJ-02` | Dictate in a browser text field on an ordinary page. **Pass:** Profile `default`; `Ctrl+V` emitted. | 
| **AT-22a** | `§3`, `§7` | Run `voldctl models install --from-dir` and `models verify`, then run the stage pipeline in an isolated network namespace. **Pass:** Exit `0`; 0 outbound packets; `asr.sock` and `llm.sock` are `0600`. | 
| **AT-22b** | `§7` | Inspect the runtime directory with the full daemon running. **Pass:** `$XDG_RUNTIME_DIR/vold/` is `0700`; `ctl.sock`, `events.sock` and every PCM file are `0600`. | 
| **AT-23** | `REQ-INJ-02` | Dictate text; copy `"KEEP_ME"` during the 20 ms `paste_settle_ms`. **Pass:** Zero paste keystrokes; `"KEEP_ME"` preserved; `DISPATCH_ABORTED_CLIPBOARD_CHANGED`. | 
| **AT-24** | `REQ-PRV-02` | Browser title changes to Incognito after staging and before the paste keystroke. **Pass:** Paste suppressed; staged clipboard cleared (ownership-checked); `PRIVACY_ABORTED_POST_STAGE`. | 
| **AT-25** | `REQ-CMD-03` | Run `--from-clipboard`; copy `"NEWER_COPY"` during inference. **Pass:** Zero keystrokes; `"NEWER_COPY"` preserved; `COMMAND_ABORTED_CLIPBOARD_CHANGED`. | 
| **AT-26a** | `REQ-CAP-01` | Press PTT `50 ms` after paste dispatch, during `pending_restore`. **Pass:** State becomes `LISTENING_PTT` immediately; no `BUSY`; restore still completes. | 
| **AT-26b** | `REQ-CAP-01` | Invoke `command --from-clipboard` `50 ms` after paste dispatch. **Pass:** Snapshot taken after restore completes; snapshot equals the pre-dictation clipboard. | 
| **AT-27a** | `REQ-CMD-02` | `--from-clipboard` with an empty or whitespace-only clipboard. **Pass:** Exit `1`; `COMMAND_EMPTY_CLIPBOARD`. | 
| **AT-27b** | `REQ-CMD-02` | `--from-clipboard` with an `image/png`-only clipboard. **Pass:** Exit `1`; `COMMAND_NON_TEXT_CLIPBOARD`. | 
| **AT-27c** | `REQ-CMD-02` | `--from-clipboard` when the clipboard carries `x-kde-passwordManagerHint`. **Pass:** Exit `7`; `COMMAND_BLOCKED_SENSITIVE_CLIPBOARD`. | 
| **AT-28** | `REQ-INJ-01` | Place `> 1 MiB` of plain text on the clipboard (`allow_rich_clipboard_overwrite = false`) and dictate. **Pass:** Treated as Protected; `TYPED_DIRECTLY`; original clipboard untouched. | 
| **AT-29** | `REQ-TOK-03` | Dictate a `650`-token passage (3 chunks). **Pass:** `chunk_progress` `1/3`, `2/3`, `3/3` emitted in order; bar shows `"Formatting 2/3..."`; delivered text equals the three cleaned chunks joined by single spaces. | 
| **AT-30** | `§5`, `§6` | Replay one recorded `events.sock` line for every §5 row into `VoldStatusBar`. **Pass:** For each row, the rendered copy, icon, accent hex and on-screen duration equal the table values; the `Fallback` badge appears only when `fallback_used = true`. | 
| **AT-31** | `§7` | Dictate a unique canary phrase three times, then search all `svlogd` output for it. **Pass:** 0 matches at `INFO`, `WARN` and `ERROR` levels. | 
| **AT-32** | `§7`, `§8.4` | With default config, complete ten dictations, then query `history`. **Pass:** 0 rows. | 
| **AT-33** | `REQ-CLN-03` | Run the full golden suite with `cleanup_llm.enabled = false`. **Pass:** 0% negation flips, 0% numeric corruption, 0% flag/identifier corruption; no `like` or `you know` removed; identical output on a second run. | 
| **AT-34a** | `REQ-OPS-04` | Stop `llama-server` and block its respawn, then dictate. **Pass:** Rule-Cleaner text delivered; `fallback_used = true`; `fallback_reason = "llm_unavailable"`. | 
| **AT-34b** | `REQ-OPS-04`, `REQ-CMD-04` | Same setup, then run `command --from-clipboard`. **Pass:** Exit `1`; `LLM_UNAVAILABLE`; clipboard unchanged; zero synthetic keystrokes. | 
| **AT-35** | `REQ-OPS-01` | `SIGKILL` `vold-asr` five times within `60 s`. **Pass:** No sixth restart; next trigger ends in `ASR_CRASH`; `voldctl doctor` resets the breaker and the following utterance succeeds. | 
| **AT-36a** | `REQ-INJ-01`, `REQ-INJ-02` | Copy formatted text in Firefox (plain + `text/html`), then dictate into another window. **Pass:** `PASTE_DISPATCHED`; after `pending_restore`, `text/plain` and `text/html` payloads are byte-identical to the originals. | 
| **AT-36b** | `REQ-INJ-01`, `REQ-INJ-02` | Repeat `AT-36a` with a Chromium-based browser. **Pass:** Same criteria. | 
| **AT-37** | `REQ-PRV-04` | **WITHDRAWN in v3.1.** Superseded by `AT-45a` and `AT-45b`. | 
| **AT-38a** | `REQ-CTX-01` | Dictate in a browser tab titled `vim tutorial`. **Pass:** `profile` in `state_changed` is `default`. | 
| **AT-38b** | `REQ-CTX-03` | In `foot` at a shell prompt, dictate `"echo one new line echo two"`. **Pass:** Delivered text contains no `\n` or `\r`; no shell command is executed. | 
| **AT-38c** | `REQ-CTX-03` | In `libreoffice-writer`, dictate `"first new paragraph second"`. **Pass:** Delivered text contains exactly one `\n\n` between `first` and `second`. | 
| **AT-39** | `REQ-TOK-02` | Load 60 dictionary entries that all match one utterance. **Pass:** System prompt `≤ 220` tokens by `/tokenize`; retained entries are the longest phrases; no error outcome. | 
| **AT-40** | `REQ-OPS-05` | Start `vold` with `ptt_device_match` set to a non-existent device name. **Pass:** `voldctl doctor` exits `1` and reports `PTT_DEVICE_NOT_FOUND`; one `WARN` log line; `voldctl toggle` still works. | 
| **AT-41** | `REQ-INJ-03` | Direct-type a 1,000-character dictation uninterrupted. **Pass:** `t_last_char - t_first_char ≤ 5,000 ms`. | 
| **AT-42** | `REQ-TOK-01`, `REQ-CMD-02` | With `llama-server` cold, run `--from-clipboard` on a 1,500-character clipboard that is `≤ 400` tokens exactly. **Pass:** Not rejected at trigger; exact check passes once warm; `COMMAND_COPIED`. | 
| **AT-06d** | `REQ-CTX-04` | In `libreoffice-writer` (`document`), trigger a snippet whose body is `“Bug”⏎Steps:`. **Pass:** Delivered bytes equal the stored body followed by one space; typographic quotes and the line break intact. | 
| **AT-06e** | `REQ-CTX-04` | **WITHDRAWN in v3.3.** Superseded by `AT-06g`. | 
| **AT-06f** | `REQ-CTX-04` | Trigger the same snippet in `foot` at a shell prompt (`prompt`). **Pass:** Delivered bytes are `“Bug” Steps:` with no trailing space; no `\n` or `\r` reaches the terminal; no command executes. | 
| **AT-34c** | `REQ-OPS-04`, `REQ-CLN-03` | With `llm.sock` unreachable, submit a transcript longer than `300` tokens (≥ 60 s of speech) through the stage pipeline. **Pass:** The full transcript is returned by the Rule-Cleaner in one piece; zero requests to `llm.sock`; `fallback_reason = "llm_unavailable"`; no error outcome. | 
| **AT-43a** | `REQ-TOK-04` | Dictation with Stage 2 stubbed to return `finish_reason = "length"`. **Pass:** Output equals the Rule-Cleaner output for that transcript; no byte of the truncated response is present; `fallback_reason = "truncated"`; the run counts as not completed in `cleanup_completed_rate`. | 
| **AT-43b** | `REQ-TOK-04`, `REQ-CMD-04` | `command --from-clipboard` with Stage 2 stubbed to return `finish_reason = "length"`. **Pass:** Clipboard byte-identical to the original; `COMMAND_INVALID_OUTPUT`; zero synthetic keystrokes. | 
| **AT-44** | `REQ-INJ-04` | With `"ORIGINAL"` on the clipboard, dictate and invoke `voldctl cancel` inside the 20 ms `paste_settle_ms` window (test hook extends the window). **Pass:** Zero paste keystrokes; exactly one `CANCELLED`; clipboard reads `"ORIGINAL"`. Repeat with `"NEWER"` copied before the cancel: clipboard reads `"NEWER"`. | 
| **AT-45a** | `REQ-PRV-04` | **WITHDRAWN in v3.3.** Superseded by `AT-52a` and `AT-52e`. | 
| **AT-45b** | `REQ-PRV-04` | Start dictation in a normal window, open the DMS launcher while still recording (before delivery begins), then stop. **Pass:** `TARGET_LOST_DISCARDED`; zero keystrokes; zero clipboard writes. | 
| **AT-46** | `REQ-OPS-03`, `REQ-OPS-04` | After idle unload, block `llama-server` respawn and dictate. **Pass:** `COLD_WARMUP` notice at trigger; `transient_cleared` for it precedes `utterance_completed`; outcome is a delivery outcome with `fallback_reason = "llm_unavailable"`. | 
| **AT-47** | `§5`, `§8.3` | Replay the `AT-46` event sequence into `VoldStatusBar`. **Pass:** `"Warming up..."` is gone when the delivery outcome renders; the outcome copy and the `Fallback` badge are shown. | 
| **AT-45c** | `REQ-PRV-04`, `REQ-INJ-05` | With `"ORIGINAL"` on the clipboard, dictate in a normal window and open the DMS launcher inside the `paste_settle_ms` window (test hook extends the window). **Pass:** Zero paste keystrokes; clipboard reads `"ORIGINAL"`; exactly one outcome, `TARGET_LOST_ABORTED_POST_STAGE`. | 
| **AT-45d** | `REQ-PRV-04`, `REQ-INJ-03` | Direct-type a paragraph into a normal window and open the DMS launcher after the first chunk. **Pass:** No chunk starts after the focus event; zero clipboard writes; exactly one outcome, `PARTIAL_TYPING_ABORTED`. | 
| **AT-48a** | `REQ-INJ-05` | During the `paste_settle_ms` window (test hook extends it), switch to another window and **then** copy `"KEEP_ME"`. **Pass:** Zero paste keystrokes; clipboard reads `"KEEP_ME"`; exactly one outcome, `DISPATCH_ABORTED_CLIPBOARD_CHANGED`; no `FOCUS_CHANGED_COPIED`. | 
| **AT-48b** | `REQ-INJ-05` | Same window, reverse order: copy `"KEEP_ME"` and **then** switch to another window. **Pass:** Identical to `AT-48a`. | 
| **AT-49** | `REQ-OPS-06` | Stub `vold-asr` to accept `transcribe` and never reply; submit a 5 s utterance, then dictate again with the real worker. **Pass:** `ASR_TIMEOUT` within `3,500 ms + 500 ms` of the request; PCM file removed; state `IDLE`; worker restarted; the second dictation succeeds and is not answered with `BUSY`. *(M1 verifies via the pipeline test harness; M2 also verifies the `events.sock` wire event.)* | 
| **AT-50** | `REQ-TOK-05` | Dictate a 3-chunk passage with Stage 2 stubbed to return `finish_reason = "length"` for the middle chunk only. **Pass:** One delivery; text equals Stage 2 output for chunks 1 and 3 and Rule-Cleaner output for chunk 2, in order, joined by single spaces; `fallback_used = true`, `fallback_reason = "truncated"`, `fallback_chunks = 1`, `total_chunks = 3`; the utterance counts once as not completed. | 
| **AT-51** | `§6`, `REQ-PRV-04` | **WITHDRAWN in v3.3.** Superseded by `AT-53`. | 
| **AT-06g** | `REQ-CTX-04` | Trigger the `“Bug”⏎Steps:` snippet in `foot` running `nvim` in insert mode (`code`). **Pass:** Delivered by paste (`Ctrl+Shift+V`, `PASTE_DISPATCHED`), with zero typed line breaks; delivered bytes equal the stored body, line break intact, quotes not folded, no trailing space. | 
| **AT-06h** | `REQ-CTX-04` | In the same `code` window, dictate `"alpha new line beta"` with no snippet. **Pass:** Delivered text contains no `\n` or `\r`. | 
| **AT-06i** | `REQ-CTX-04` | Trigger the `“Bug”⏎Steps:` snippet in `foot` running `nvim` (`code`), then exit `nvim` to the shell during inference. **Pass:** Live terminal title recheck fails at the Pre-Staging Gate; zero paste/typing into the shell; no `\n` reaches the shell; routes to recovery (`FOCUS_CHANGED_COPIED`, or `RECOVERY_BLOCKED_RICH_CLIPBOARD` if clipboard is protected). | 
| **AT-06j** | `REQ-CTX-04`, `REQ-INJ-03` | **WITHDRAWN in v3.6.** Superseded by `AT-06k`: line breaks are no longer typed into terminals. | 
| **AT-06k** | `REQ-CTX-04` | Place `image/png` on the clipboard (`allow_rich_clipboard_overwrite = false`), then trigger the `“Bug”⏎Steps:` snippet in `foot` running `nvim` (`code`). **Pass:** `TYPED_DIRECTLY`; typed bytes are `“Bug” Steps:` with no `\n` or `\r` and no trailing space; the image is still on the clipboard. | 
| **AT-52a** | `REQ-PRV-04` | With a polkit password prompt holding keyboard focus (not allowlisted), press PTT. **Pass:** `NO_TARGET_WINDOW`; state stays `IDLE`; no PCM file created; zero keystrokes and zero clipboard writes. | 
| **AT-52b** | `REQ-PRV-04` | With the DMS launcher allowlisted and focused, dictate a phrase via PTT. **Pass:** Phrase typed into the launcher; `TYPED_DIRECTLY`; zero clipboard writes; no history row; `profile` is `default`. | 
| **AT-52c** | `REQ-PRV-04` | With the DMS launcher allowlisted and focused, run `voldctl command --draft`. **Pass:** Exit `7`; `PRIVACY_BLOCKED`; no recording starts. | 
| **AT-52d** | `REQ-PRV-04` | Start dictation in the allowlisted DMS launcher; open a polkit prompt before releasing PTT. **Pass:** `TARGET_LOST_DISCARDED`; zero keystrokes; zero clipboard writes. | 
| **AT-52e** | `REQ-PRV-04` | On an empty workspace with no pop-up open, run `voldctl toggle`. **Pass:** Exit `1`; `NO_TARGET_WINDOW`; state stays `IDLE`. | 
| **AT-52f** | `REQ-PRV-04`, `REQ-INJ-02` | With a polkit password prompt (`Exclusive` layer surface) holding keyboard focus while Niri `FocusedWindow` still reports an underlying editor, press PTT (and separately open the prompt mid-inference, before staging). **Pass:** Surface-Ambiguity Gate blocks dispatch at Trigger / Pre-Staging Gate; zero keystrokes and zero clipboard writes (`NO_TARGET_WINDOW` at trigger; `TARGET_LOST_DISCARDED` mid-inference). | 
| **AT-52g** | `REQ-PRV-04` | *(Applies only if `OQ-05` establishes pop-up focus.)* Start dictation in the allowlisted DMS launcher while a second, non-ignored `OnDemand` pop-up B is already mapped; move keyboard focus from the launcher to B during the utterance without changing the set of mapped surfaces. **Pass:** zero keystrokes and zero clipboard writes; exactly one outcome, `TARGET_LOST_DISCARDED`. | 
| **AT-52h** | `REQ-PRV-04`, `REQ-INJ-02` | With a **single** `OnDemand` pop-up mapped while Niri `FocusedWindow` still reports an underlying editor (keyboard focus ownership unestablished), press PTT (and separately map the pop-up mid-inference, before staging). **Pass:** Surface-Ambiguity Gate blocks automatic delivery; zero keystrokes and zero clipboard writes (`NO_TARGET_WINDOW` at trigger; `TARGET_LOST_DISCARDED` mid-inference). | 
| **AT-52i** | `REQ-PRV-04`, `REQ-INJ-02`, `REQ-INJ-05` | With `"ORIGINAL"` on the clipboard, dictate in an editor and open a polkit password prompt or unverified `OnDemand` pop-up **after** staging, inside the `paste_settle_ms` window (test hook extends the window). **Pass:** Pre-Paste Gate suppresses paste keystrokes; ownership-checked clipboard cleanup restores `"ORIGINAL"`; exactly one outcome, `TARGET_LOST_ABORTED_POST_STAGE`. | 
| **AT-53** | `§6`, `REQ-PRV-04` | On two monitors, focus an empty workspace on monitor 2 and press PTT. **Pass:** `utterance_completed.output` names monitor 2; `VoldStatusBar` shows `"No target window. Not started."` on monitor 2 for `3,000 ms`. | 
| **AT-54** | `REQ-OPS-07`, `§8.1` | Run `voldctl doctor` on the reference system, then start `vold` under a compositor exposing neither data-control protocol, wait for `vold` to exit non-zero after one `ERROR` line, and run `voldctl doctor` **after** the daemon has exited. **Pass:** First run names the protocol in use; second run exits `1` with `DATA_CONTROL_UNAVAILABLE` (not exit `3` `Daemon Offline`). | 
| **AT-55** | `REQ-PRV-04` | With the DMS bar's namespace in `layer_ignore_namespaces` and the bar mapped with `OnDemand` interactivity, dictate into an editor. **Pass:** The gate does not trip; `PASTE_DISPATCHED`; the same run with the list emptied ends in `NO_TARGET_WINDOW`. |
| **AT-56** | `REQ-PRV-04` | On two monitors, focus an editor on monitor 1, open a polkit password prompt (`Exclusive`) on monitor 2, then press PTT. **Pass:** `NO_TARGET_WINDOW`; state stays `IDLE`; no PCM file created; zero keystrokes and zero clipboard writes. |
| **AT-57** | `REQ-INJ-03`, `REQ-PRV-04` | Direct-type a 1,000-character dictation while recording every request `vold` sends on the Niri socket. **Pass:** Zero requests issued per chunk (only the event stream and, if enabled, polls at `layer_poll_interval_ms`); `AT-41` throughput still met. | 

## Appendix A. Owner Sign-Off Log (2026-12-09)

| ID | Item | Question | Owner answer | Produced | 
| ----- | ----- | ----- | ----- | ----- | 
| Q-001 | `AS-05` | Approve the four profiles and their attribute table? | Approved as written | `REQ-CTX-03` | 
| Q-002 | `AS-06` | Approve `≥ 200` characters/second with a `10 ms` chunk pause? | Approved | `REQ-INJ-03`, `AT-41` | 
| Q-003 | `AS-07` | Approve the default `ignorable_mimes` list, subject to `OQ-04`? | Approved | `REQ-INJ-01` | 
| Q-004 | `AS-08` | Approve refusing dictation when no window is focused? | Not approved: launcher dictation is required in v1 | `REQ-PRV-04` rewritten | 
| Q-004b | `AS-08` | Approve the allowlist design, and which fallback if Niri cannot identify the pop-up? | Design approved; fallback is to refuse | `REQ-PRV-04`, `AT-52a` to `AT-52e`, `OQ-05` rule | 
| Q-005 | `AS-09` | Snippets literal, multi-line only in `document`, or also in `code`? | Also keep snippet line breaks in `code` | `REQ-CTX-03` (`allow_snippet_newlines`), `REQ-CTX-04`, `AT-06g`, `AT-06h` | 
| Q-006 | `AS-10` | Approve the worker deadlines as defaults? | Approved | `REQ-OPS-06` | 
| Q-007 | `OQ-01` | If the 1.5B model is required, where does it run? | On the RTX 2050 alongside ASR | `OQ-01` rule, §2 model escalation | 
| Q-008 | `OQ-02` | Check the clipboard protocol now, or close as non-blocking? | Close as non-blocking | `REQ-OPS-07`, `AT-54` | 
| Q-009 | `OQ-03` | Are the latency and memory targets hard gates or provisional? | Provisional; owner decides case by case after the benchmark | §8.7 provisional rule, Milestone 1 exit criteria | 
| Q-010 | `OQ-04` | Check browser clipboard types now, or in Milestone 2? | Milestone 2 | `OQ-04` | 
| Q-011 | `OQ-05` | Check Niri pop-up focus now, or in Milestone 2? | Milestone 2 | `OQ-05` | 
| Q-012 | v3.5 review | Accept the three review recommendations (pull `OQ-05` forward; multi-line text in terminals by paste only; a distinct outcome for pop-up interruptions)? | Accepted | `OQ-05` entry criterion, `REQ-CTX-04`, `AS-11`, `AS-12`, `TARGET_LOST_DISCARDED`, `TARGET_LOST_ABORTED_POST_STAGE` | 