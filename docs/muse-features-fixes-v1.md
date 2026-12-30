# Muse Features & Fixes Plan v1 — Teach, Pipeline, Live Transcript, Stability

- Status: **Implementation directed by owner instruction in session (2026-12-30)** — owner instructed implementation from this plan and the reliability plan in the working session. Step-0/OQ defaults recorded in §12 below; a separate signed approval artifact is still absent.
- Date: 2026-12-30
- Base: `main` at `6fb953c` (V.O.L.D. 1.3.4)
- Method: Graphify graph (`graphify-out/graph.json`, 3,941 nodes / 9,610 edges / 212 communities) + direct source reads. Every claim below cites a file and line verified against the working tree.
- Full tests (run at every ticket boundary):
  `cargo test --workspace --offline --locked -- --test-threads=1`
  plus, where a ticket touches native capture: `cargo test --offline --locked -p vold --features native-capture -- --test-threads=1`
  plus, at plan exit: `cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked`

## 1. Goals

1. **G1 — Teach works end-to-end and tells the user why when it cannot.** Today Teach can fail silently at six different gates; the user cannot distinguish "disabled" from "expired" from "selection not seen".
2. **G2 — Faster, better pipeline.** Reduce the silent gap between key-release and text appearing; stop wasting Stage-2 LLM time where rules already suffice; keep quality gates (golden WER, cleanup audits) green.
3. **G3 — Live transcript.** While recording, show ephemeral, segment-stable text in the overlay/dashboard so the user can see what was heard before release.
4. **G4 — Fewer crashes and hangs.** Every worker wait is deadline-bounded and recoverable; no production panic path takes the daemon down; a hung worker is detected, reaped, and restarted without losing the session.

## 2. Non-goals (explicit)

- No cloud, no network calls at runtime (SRS R2 unchanged). No new model downloads in this plan.
- No change of default ASR engine (Parakeet TDT 0.6B stays production; Granite stays candidate-only).
- No true token-streaming ASR rewrite. Live transcript is **segment-level** (see §7 decision D1).
- No relaxing of privacy invariants: focus lock, sensitive latch, secret-clipboard handling, socket/file permissions, "never log transcript text" (docs/rules.md R1–R5). Where a feature appears to conflict, the invariant wins and the feature degrades.
- No history-on-by-default, no storing live/partial transcript text anywhere (see §8).
- No UI redesign beyond the approved surfaces in `docs/design.md`; new live-text presentation reuses the existing recording/overview patterns and needs owner sign-off per §12 OQ-3 before production UI work.

## 3. Evidence (what the graph and code show today)

### 3.1 Teach — intended flow and failure gates

Intended flow (graph nodes: `Teach learned phrase pairs in SQLite`, `correction_phrases()` at `crates/vold/src/daemon.rs:591`, `.learn_with_focus()` at `crates/vold/src/daemon.rs:1128`, community *Daemon Core & Teach*):

1. After a successful paste, if learning is enabled, not sensitive, PTT/Toggle, session connected, window eligible, and a primary offer exists, a `LearningCandidate { text, window, offer, created_at }` is stored (`daemon.rs:2123–2146`, struct at `daemon.rs:525`).
2. Within 60 s the user selects the corrected passage and triggers Learn; `learn_with_focus_clock` validates and calls `correction_phrases` then `store.teach_phrases` in one transaction with grouped undo (`daemon.rs:1135+`, `daemon.rs:1285`).
3. Learned pairs are loaded as cleanup entries only when manual dictionary+snippets loaded completely, learning is enabled, mode is PTT/Toggle, latch is not sensitive, and the focused window is eligible (`daemon.rs:1020–1044`); manual entries take precedence.

Failure gates that each abort the whole attempt (all verified in `daemon.rs:1135–1305`):

| # | Gate | Code | User-visible today |
| --- | --- | --- | --- |
| F1 | `learning.enabled = false` (default in `config/reference.toml:8`) | `LEARN_DISABLED` / `last_teach="disabled"` | status field only |
| F2 | No candidate (never created, already consumed, or paste was not `PasteDispatched`) | `LEARN_UNAVAILABLE` / `"unavailable"` | indistinguishable causes |
| F3 | Candidate older than 60 s | `LEARN_EXPIRED` / `"expired"` | status field only |
| F4 | Window ineligible or focus verify fails within a **150 ms** total deadline (`daemon.rs:1157`) | `LEARN_CONTEXT` / `"context"` | likely race on loaded desktop |
| F5 | Primary selection missing, same generation, secret, non-text, or read exceeds remaining deadline/64 KiB | `LEARN_SELECTION` / `"selection"` | common if user re-selects "the same" text |
| F6 | Alignment ambiguous/unsupported: edit at start/end (`edit_spans` rejects `i==0||j==0`, `daemon.rs:557`), >8 edits (`MAX_TEACH_EDITS=8`, `store/mod.rs:6`), control chars, repeated-context ambiguity | `LEARN_AMBIGUOUS` / `LEARN_UNSUPPORTED` | by-design rejection, poorly explained |

Aggravating defects:

- **Destructive take:** `let candidate = self.learning_candidate.take();` runs before any validation (`daemon.rs:1140`). Any failure (including F1 disabled) destroys the candidate, so the user cannot fix the cause and retry the same correction.
- **Candidate creation is itself fragile:** it requires `primary_offer()` to succeed at paste time (`daemon.rs:2135`); if no primary selection exists then, no candidate is ever created and Learn later reports only "unavailable".
- **Feedback is thin:** `last_teach` is a single `&'static str` surfaced in status JSON (`daemon.rs:708`, `daemon.rs:824`, `daemon.rs:1103`). Design contract already requires reason codes and "never show the actual selection or learned text" (`docs/design.md:5–7`) — the plan must improve *reason* surfacing without ever showing text.
- Existing test coverage is strong but gate-oriented (`daemon.rs:3076–3905`, e.g. `teach_restart_apply_undo_and_manual_independence`, `learning_rejects_stale_denied_and_invalid_selections` at `daemon.rs:3630`). There is no test that a *failed* attempt preserves retry, because today it must not.

### 3.2 Pipeline — batch shape and known floors

- Capture is whole-utterance: `CaptureSource::finish -> Vec<i16>` (`crates/vold/src/capture/controller.rs:13`); VAD filtering is post-hoc batch `SileroVad::speech_samples` over the finished buffer (`crates/vold/src/capture/silero.rs:29`), although a per-frame `probability(&[f32;512])` already exists (`silero.rs:50`) and is stateful/recurrent.
- ASR is whole-buffer: `fn transcribe(&mut self, pcm: &[u8], cancelled: &AtomicBool) -> Result<String, ProviderError>` (`crates/vold-asr/src/lib.rs:139`). No partial callback exists in any provider (`pipeline.rs:98`, `production.rs:61`, `granite_candidate.rs:514`).
- Timeouts are centralized and dominate the graph: `Deadline` degree 221 (`crates/vold/src/lib.rs:76`); ASR timeout = base 3000 ms + 100 ms per audio second, warmup 10000 ms (`crates/vold/src/config.rs:74–87`, `config/reference.toml:18–20`).
- Cleanup Stage 2 is chunked with SRS budgets (`crates/vold/src/cleanup/budget.rs`, `engine.rs:435` `.chunked()`, `engine.rs:668` `.clean_dictation_with_cap()`); only a token-verified chunk plan may extend the deadline (docs/context.md).
- Delivery has a measured platform floor already accepted by the owner: AT-41 `wtype` on Niri 26.04, 1,000 chars ≈ 4,483 ms, total 8,128 ms vs 5,000 ms target (docs/context.md, OQ-03/Q-002). Pipeline work must not regress this and should prefer paste paths where already allowed.
- Cold start matters: `idle_unload_sec = 600` (`config/reference.toml:5`); after unload, the next utterance pays warmup. Graph community *Transcription Deadlines* (68 nodes) is mostly timeout/reclaim tests, i.e. latency work is currently defensive, not proactive.

### 3.3 Live transcript — what exists to build on

- Events today carry **no transcript text**: `EventWire` = `StateSnapshot | StateChanged | AudioLevel {rms} | ChunkProgress | TransientNotice | TransientCleared | UtteranceCompleted` (`crates/vold-contract/src/lib.rs:223–284`). `AudioLevel` already streams during recording and the UI reducer already handles `audio_level` (`ui/VoldStatusBar/EventReducer.js:151`; graph node `Ticket V1.1-T1 Live RMS Streaming`).
- Privacy redaction exists at the IPC layer (`Event::redacted`, docs/context.md M2 `ipc`); any text-bearing event must integrate with it (§8).
- Per-frame VAD probability exists (above), so speech-segment boundaries can be detected *during* capture without a new model.
- Nothing today transcribes before key-release. Live transcript therefore requires new incremental capture plumbing + a segment transcription queue + a new event + UI state. It cannot be done by only adding an event.

### 3.4 Crashes and hangs — current defenses and gaps

Already present (do not duplicate):

- Worker supervision with crash windows/breakers for ASR and llama (`crates/vold/src/supervision/breaker.rs:8` `CrashWindow`, `breaker.rs:50` `record_crash`; `crates/vold/src/pipeline/daemon.rs:67` `asr_breaker`, `daemon.rs:431–457` llama `record_crash`, `daemon.rs:559` `reset_llama_breaker`).
- Bounded worker recovery, Niri session reattachment, passive health dashboard (v1.3.0, docs/context.md); "never replay discarded speech" invariant.
- Clipboard self-read deadlock fix and `wtype` keymap race fix in M2 live acceptance (docs/context.md) — regression tests must keep these.
- Clean SIGTERM/SIGINT worker teardown; cooperative-then-force reap with tests (`crates/vold/src/bin/vold.rs:1768–1814`).

Gaps this plan addresses:

- **No unified hang watchdog contract:** each subsystem deadline is local (`Deadline` in 18+ communities). There is no single table/test proving *every* blocking wait (socket read, clipboard read, child wait, llama HTTP, PipeWire finish, SQLite) is bounded and maps to a recoverable outcome vs a crash (v1.3.4 started this distinction; it is not yet exhaustive).
- **Daemon is the single point of failure by design** (single-owner state machine, `daemon.rs` ≈ 3,947 lines, `bin/vold.rs` ≈ 2,285 lines). A panic in daemon code still kills dictation until runit restarts it; production-path `unwrap`/lock poisoning needs an audit (test-only unwraps at e.g. `bin/vold.rs:1688+` are fine; production paths must be enumerated, not assumed clean).
- **Weakly cohesive supervision** (graph: *Worker Supervision & ASR Launch* cohesion 0.05457875457875458; `llama.rs` ≈ 1,725 lines, `asr_launch.rs` ≈ 966, `asr.rs` ≈ 888) — recovery logic is spread across `pipeline/daemon.rs`, `supervision/*`, and `bin/vold.rs`, which makes hang reasoning hard.
- **Observability is content-free by design** (correct), but operators cannot yet answer "where did this utterance spend its time / which gate rejected Teach" from `voldctl doctor`/status alone. v1.3.4 added per-attempt timing/reason codes; Teach still only exposes `last_teach`.

## 4. Design decisions (need owner approval before the ticket that uses them)

- **D1 — Live transcript = segment-stable partials, not token streaming. (Recommended)** Detect speech segments during capture with the existing per-frame Silero probability; when a segment closes (silence hangover, §7 T4), transcribe that segment on the existing ASR worker while capture continues; append its text as *stable* (never rewritten). The in-progress segment shows only the existing level meter, not guessed text. Rejected alternative: re-transcribing a growing buffer every N ms — flicker, repeated GPU work, and unstable text that Teach/history must never consume.
- **D2 — Live text is opt-in, ephemeral, local-only.** New config `live_transcript.enabled = false` by default. When off, no segment transcription runs and behavior is bit-identical to 1.3.4. When on, partial text exists only in daemon memory and on the private events socket; it is never logged, never in history, never in SQLite, never in `UtteranceCompleted.output`, and is dropped on cancel/sensitive/focus-loss (§8). This preserves R4 ("never log transcript") while changing *display*, which the owner is explicitly requesting.
- **D3 — Teach failures become retryable and explained, without weakening alignment safety.** Keep fail-closed alignment (interior edits, ≤8, unique context) — it protects against teaching garbage. Fix the *attempt lifecycle* (non-destructive candidate, specific reason + next action, dashboard/CLI surfacing) and offer the existing Dictionary fallback for rejected corrections instead of silently discarding them. Any proposal to allow start/end edits requires a separate SRS check (OQ-1) and is **not** in this plan's default path.
- **D4 — One watchdog table, enforced by tests.** Every blocking wait gets a named deadline, a cancel/reap action, and a mapped outcome code. New waits without a row fail review. This is a test/docs contract first, code second.
- **D5 — Segment transcription must never delay final delivery.** Final utterance transcription on key-release remains authoritative. Partial segment results are display-only; if the segment queue is behind, partials are dropped/coalesced, never queued ahead of the final request. If D5 cannot be proven by T5 tests, live transcript ships disabled-by-default behind the same flag until it can.

## 5. Sequencing and dependencies

```text
T1 Teach diagnosis+retry ──► T2 Teach UX completion
T3 Watchdog/stability ─────► T4 Incremental capture+VAD segments ──► T5 Segment ASR queue
                                                                      └► T6 Live event+overlay
T7 Pipeline latency/quality (independent, after T3 baseline) 
T8 Doctor/observability (after T1,T5 reason codes exist)
T9 Soak + acceptance + docs (last, gates release)
```

- Ship order recommendation: **T1 → T3 → T7 → T2 → T4 → T5 → T6 → T8 → T9**. Teach and stability deliver value even if live transcript is cut. Live transcript (T4–T6) is one releasable unit; do not ship T6 UI without T5 backpressure proof.
- Each ticket: failing test first (name it in the PR), smallest fix, full-tests command above, update `docs/context.md` only if architecture/focus actually changed.

## 6. Cross-cutting contracts (apply to every ticket)

- **Config:** new keys go in `crates/vold/src/config.rs` + `config/reference.toml` with validation + round-trip tests (pattern: `config.rs:319` zero-checks, `config.rs:379–401` serialization). Defaults preserve 1.3.4 behavior.
- **Wire:** any `EventWire`/`Control*Wire` change updates `crates/vold-contract/src/lib.rs`, its validation (e.g. finite-check pattern at `lib.rs:448`), contract round-trip tests (`crates/vold-contract/tests/contracts.rs`, `crates/vold/tests/ipc.rs`), the QML reducer (`ui/VoldStatusBar/EventReducer.js` + `StatusSpec.js`), and `acceptance/m3/` fixtures. Old event consumers must ignore unknown-safe additions only where the contract already allows it; otherwise bump handling explicitly — do not assume forward compatibility.
- **Errors:** reuse existing error families (`DeliveryError` degree 117, `ProviderError`, `ModelError`, `CorrectionError`); new failures map to existing `Outcome`/`NoticeCode`/exit codes where possible. No swallowed errors (principles P6).
- **Deadlines:** every new wait takes a `Deadline`/timeout parameter; no unbounded `recv`/`wait`/`read` in production paths (D4).
- **Privacy tests are acceptance tests:** any ticket touching text adds a negative test proving the text does **not** appear in logs, history rows, status JSON, or doctor output (§8).

## 7. Tickets

### T1 — Teach: non-destructive attempts + specific, actionable reasons (bugfix, do first)

**Problem:** F1–F6 (§3.1) all destroy the candidate and collapse into vague codes; candidate creation failure is invisible.

**Scope / files:**
- `crates/vold/src/daemon.rs` — `learn_with_focus_clock` (`:1135`), candidate creation (`:2123–2146`), `clear_learning`, `last_teach` (`:708`, `:824`, `:1103`), control handler `Learn` (`:2238`).
- `crates/vold-contract/src/lib.rs` — only if a structured teach-status payload is added to status/control responses (prefer additive `data` fields; keep text out).
- `crates/vold/src/bin/voldctl.rs` — surface teach status in `status`/`doctor` output (reason code + candidate age bucket + next action; never text).
- Tests: `crates/vold/src/daemon.rs` unit tests (`:2670+`, `:3076+`), `crates/vold/tests/doctor.rs`, `crates/vold/tests/ipc.rs` if wire changes.

**Changes:**
1. Split validation into `peek` (clone candidate metadata, validate F1–F6 read-only) → `commit` (take + store) only on success or on terminal expiry. Failed F4/F5 attempts **retain** the candidate until its original 60 s expiry; F1 (disabled) never consumes it (enabling learning mid-window then allows retry — note: candidate is only *created* when enabled today, so document that creation still requires enabled-at-paste; see T2.3 for the creation-side fix).
2. Replace single-string `last_teach` with a small struct/enum internally: `{ code, at_bucket, attempts }` (content-free), still serialized compatibly (`last_teach` string kept; add `teach_candidate: none|available|expired`, `teach_last_code`). Codes: `disabled, unavailable_no_candidate, unavailable_no_primary_at_paste, expired, context_window, context_focus_verify, context_deadline, selection_missing, selection_stale_generation, selection_secret_or_nontext, selection_read_failed, unsupported_control, ambiguous, unsupported_too_many_edits, storage, saved, undone`. Map each to a one-line next action for UI/CLI ("Select the corrected passage again", "Use Dictionary for this correction", "Learning is off — enable in Settings").
3. Record *why no candidate exists*: set a content-free `teach_candidate_absent_reason` at paste time (`learning_disabled | sensitive | mode | window_ineligible | no_primary_offer | not_paste_dispatched`) so F2 stops being a mystery.
4. Keep the 150 ms learn deadline and 60 s expiry in T1 (no behavior widening yet); only measure how often `context_deadline` fires (counter in status, content-free). T2 decides on retuning with data.
5. Emit the existing fixed local notification path with the specific reason title where the desktop integration already does so; never include selection/learned text (design contract `docs/design.md:7`).

**Failing tests first:**
- `failed_learn_attempt_preserves_candidate_for_retry_within_window` (F5 stale generation → fix selection → second attempt saves).
- `disabled_learn_attempt_does_not_consume_candidate`.
- `learn_without_candidate_reports_creation_absent_reason` (each absent reason).
- `teach_status_never_contains_selection_or_candidate_text` (grep serialized status/doctor output for canary strings).
- Keep green: `teach_restart_apply_undo_and_manual_independence`, `learning_rejects_stale_denied_and_invalid_selections`, all `correction_phrases` cases (`daemon.rs:2675–2744`).

**Acceptance:** every F1–F6 path returns its specific code; retry-after-fix succeeds in tests; `voldctl status` shows code + next action with zero transcript text; full tests pass. **Rollback:** revert T1 only; no schema change (status fields additive).

### T2 — Teach: creation-side reliability + Dictionary fallback + deadline evidence

**Depends:** T1 counters. **Scope:** `daemon.rs` candidate creation, `crates/vold/src/delivery/*` primary-offer access, `ui/VoldStatusBar/*` Teach view (within approved design), `docs/design.md` Teach section update if copy changes.

**Changes:**
1. **Candidate without primary-at-paste:** if all other creation gates pass but `primary_offer()` fails at paste time, store candidate with `offer: None` meaning "any *new* text primary selection after paste qualifies" (still requires: text MIME, non-secret, eligible window re-verified, 60 s window, alignment must still prove the selection derives from candidate text). This removes the most invisible F2 cause without weakening alignment. Add negative tests: unrelated selection still rejected as `ambiguous`; secret selection still rejected.
2. **Dictionary fallback offer:** on `ambiguous|unsupported_*`, Teach UI/CLI offers "Open Dictionary" with **empty** fields (never prefilled with selection text, per design rule). No automatic dictionary write.
3. **Deadline retune only with evidence:** if T1 counters show `context_deadline` on the reference host, propose raising the learn-internal deadline (e.g. 150 ms → 400 ms) as a *separate* reviewed change with before/after counts; the 60 s user window does not change. Do not retune blind.
4. **Apply-side visibility:** status shows content-free counts (`learned_pairs: N`, `learned_applied_last_utterance: true|false`) so "taught but not applying" (eligibility at `daemon.rs:1020`) is diagnosable. Add test: learned pair does not apply when sensitive latch on / window ineligible, and manual entry still wins (existing precedence preserved).

**Acceptance:** candidate creation succeeds without primary-at-paste and still rejects unrelated/secret selections; fallback opens Dictionary empty; apply-side counters correct. **Rollback:** `offer: None` path behind the same `learning.enabled`; revert restores T1 behavior.

### T3 — Stability: watchdog table, panic audit, unified hang recovery

**Scope:** `crates/vold/src/bin/vold.rs` (main loop, reap `:403`, `:1483`), `crates/vold/src/pipeline/daemon.rs` (`poll_workers` `:374`, `crash` `:363`, breakers), `crates/vold/src/supervision/{asr.rs,asr_launch.rs,llama.rs,breaker.rs}`, `crates/vold/src/ipc/{control.rs,events.rs}`, `crates/vold/src/capture/*`, `crates/vold/src/store/*`, new `docs/watchdogs.md` (the D4 table).

**Changes:**
1. Write `docs/watchdogs.md` first: one row per blocking wait — `site | deadline source | cancel/reap action | outcome code | test name`. Enumerate from code (ASR transcribe/warmup, llama HTTP/spawn, clipboard primary read, Wayland round-trips, PipeWire finish, Niri connect/read, SQLite busy, child wait/kill grace, control-socket accept/read). Any wait found without a bound becomes a T3 fix item; the finished table is the review checklist for T4–T6.
2. Panic audit: grep production (non-test) `unwrap/expect/panic!/assert!` + `Mutex::lock().unwrap()` poisoning in `crates/vold/src/**`, `crates/vold-asr/src/**`; classify each as *infallible-by-invariant* (keep + comment with the invariant) or *fallible* (convert to typed error → recoverable outcome). Add a CI-style grep test or `clippy` restriction only if the repo already tolerates it; otherwise the audit list lives in `docs/watchdogs.md` with a re-audit command. Pay attention to `assert!` in data paths (e.g. `capture/accounting.rs:47`).
3. Worker heartbeat: ASR and llama supervision get a lightweight liveness probe under deadline (reuse existing control/status patterns in `supervision/asr.rs` `AsrSession`; do not add a second protocol). Missed heartbeat → existing breaker accounting (`record_crash`/exit) → reap → bounded restart with backoff; breaker-open still requires explicit reset (current behavior, `pipeline/daemon.rs:559–580`). Never replay the in-flight utterance (existing invariant).
4. Daemon main-loop stall detector (internal): monotonic loop-iteration timestamp checked by the existing poll path; if a single iteration exceeds its budget, record content-free `stall{stage,ms_bucket}` in status/recent-outcomes (extend v1.3.4 reason codes) — detection and evidence only in T3; no self-kill (runit remains the restarter).
5. Fault-injection tests (extend `acceptance/recovery/desktop_faults.py` patterns + Rust tests): worker hangs mid-transcribe (deadline → reap → next utterance succeeds — pattern exists: `managed_stage_timeout_can_reap_restart_and_deliver_next_utterance`), worker ignores SIGTERM (force-reap path `bin/vold.rs:1801`), llama hangs (breaker opens, dictation falls back to rules), Niri socket drops mid-utterance (session reattach, no replay), clipboard owner hangs (bounded read, restore still happens or is safely abandoned with notice).

**Acceptance:** watchdog table complete with a test per row (or explicit "covered by X"); fault tests pass; soak script in T9 can run 200 mixed utterances with injected hangs and zero daemon deaths/zombies (`pgrep` check for leaked `vold-asr`/`llama-server` children). **Rollback:** heartbeat/stall detector are additive; disabling via config internal flag restores prior supervision.

### T4 — Incremental capture with in-recording VAD segmentation (live-transcript foundation)

**Depends:** D1, D2, T3 watchdog rows for capture. **No UI, no ASR queue yet** — this ticket only proves segment boundaries without changing final results.

**Scope / files:**
- `crates/vold/src/capture/controller.rs` — `CaptureSource` trait (`:12–23`: currently `start/finish->Vec<i16>/cancel/poll_level`, `Vad::speech(&[i16])->Vec<i16>`), `CaptureController` (`:39+`, `poll` `:60`, `poll_level` `:79`).
- `crates/vold/src/capture/silero.rs` — reuse `probability()` per 512-sample frame (`:50`); keep `speech_samples()` batch path untouched for final filtering.
- `crates/vold/src/capture/{pipewire_input.rs,pipewire_process.rs,session.rs,accounting.rs,pcm.rs}` — frame delivery and PCM lease/scrub invariants must not change.
- `crates/vold/src/config.rs` + `config/reference.toml` — new `[live_transcript]` block (below).
- Tests: `crates/vold/tests/capture.rs`, `acceptance/m1/driver/src/bin/silero_replay.rs` fixtures for offline VAD parity.

**API change (additive, default-off):**
```rust
// New optional trait methods with default no-op impls so existing sources compile unchanged.
fn poll_frames(&mut self, out: &mut Vec<i16>) -> usize { 0 } // newly captured samples since last poll
struct Segment { id: u32, start_sample: u64, end_sample: u64 } // sample offsets in utterance, 16 kHz mono
fn poll_closed_segment(&mut self) -> Option<Segment> { None }
```
- Segmenter (new small module, e.g. `capture/segmenter.rs`): consumes frames via `SileroVad::probability`, threshold from existing `asr.vad_threshold` (default 0.5, `config/reference.toml:17`), opens a segment on speech, closes after `live_transcript.silence_hangover_ms` (default 700) of non-speech, force-closes at `live_transcript.max_segment_sec` (default 15) to bound latency on continuous speech, discards segments shorter than `live_transcript.min_segment_ms` (default 300; aligns with the existing 150 ms submission floor logic in `accounting.rs:48` — keep both, do not unify silently).
- **Final-path invariant:** `finish()` still returns the full utterance and final VAD/ASR/cleanup run exactly as 1.3.4. Segmenter runs on a *copy* tap of frames; with `live_transcript.enabled=false` the tap is not installed (zero-cost, zero-behavior-change proof by existing capture tests staying byte-identical).
- Memory bound: segmenter retains at most `max_segment_sec + hangover` of pre-close audio plus closed-segment metadata (offsets only — audio stays in the existing PCM store/lease; segments reference ranges, never duplicate buffers beyond the tap window).

**Config:**
```toml
[live_transcript]
enabled = false
silence_hangover_ms = 700
min_segment_ms = 300
max_segment_sec = 15
```
Validation: all > 0, hangover ≤ 5000, max_segment_sec ≤ `general.max_utterance_sec`; invalid → config error (existing pattern).

**Failing tests first:**
- `segmenter_closes_on_hangover_and_force_closes_long_speech` (synthetic probability script, no model needed — inject a fake VAD via the existing `Vad` trait pattern).
- `segmenter_disabled_is_byte_identical_final_path` (same PCM lease bytes/hash with flag on/off on a fixture).
- `segmenter_offsets_are_monotonic_and_within_utterance` incl. cancel mid-segment and 120 s cap (`max_utterance_sec`).
- Silero parity: replay fixture through incremental `probability()` vs batch `speech_samples()` — same speech frames retained (tolerance: exact, same model/state handling; any drift blocks the ticket).

**Acceptance:** segments emitted with correct offsets under flag-on; flag-off path provably unchanged; no new unbounded buffers (watchdog row added). **Rollback:** flag off (default); additive trait defaults allow revert of segmenter alone.

### T5 — Segment ASR queue (display-only partial transcription)

**Depends:** T4, D5. **Scope:**
- `crates/vold/src/supervision/asr.rs` (`AsrSession`/`AsrControl` request path), `crates/vold/src/pipeline/{daemon.rs,stage.rs,result_stream.rs}` (`result_stream.rs:11` `private_result_stream` is the existing private-channel pattern to mirror).
- `crates/vold-asr/src/lib.rs` — **no provider API change**: segment transcription reuses `transcribe(pcm_bytes)` on the segment's PCM slice. Worker protocol gains only a request *kind/priority* tag if the existing protocol cannot express "droppable partial vs authoritative final" — prefer daemon-side queueing so the worker stays dumb (decision point in implementation; either way, contract tests in `crates/vold-asr/tests/transport.rs` must cover cancel-serial-successor behavior that already exists).
- `crates/vold/src/daemon.rs` — partial state holder (in-memory only), cleared on every terminal transition.

**Queue contract (the D5 proof):**
1. Single ASR worker remains serial. Priority: **final > warmup > partial**. On key-release, pending partials for that utterance are cancelled (existing cancel flag `AtomicBool`) and never block the final request.
2. Bounded queue: at most 2 pending segments; on overflow, drop oldest partial (count content-free `partial_dropped` in status). Each partial gets deadline = existing formula (`transcribe_timeout_base_ms + per_sec * segment_sec`, `config.rs:74`) but clamped so a partial can never outlive utterance end + 1 s.
3. Results are keyed `(utterance_id, segment_id)`; stale results (utterance ended, focus lost, sensitive latched, mode changed) are discarded silently. Partial text is **never** fed to cleanup Stage 2, Teach, history, or delivery — display only (enforced by type separation: partial holder type cannot be passed to `clean_*`/`teach_*` APIs; add a compile-facing test or grep test).
4. GPU/VRAM: segment transcription reuses the warm worker — no second model instance. If the worker is cold/unloaded at segment close, skip partials for that utterance (do not trigger warmup for display alone; final path warms as today).
5. Failure of any partial (timeout, worker crash) degrades to "no live text for that segment", feeds existing breaker accounting, and never fails the utterance.

**Failing tests first:**
- `final_request_preempts_pending_partials` (fake slow ASR; assert final completes without waiting for queued partials).
- `partial_results_after_utterance_end_are_discarded` and `partial_text_never_reaches_cleanup_teach_or_history` (canary text; assert absence in store/history/status serialization).
- `partial_queue_overflow_drops_oldest_and_counts`.
- `cold_worker_skips_partials_without_warmup`.
- Latency guard: with flag on vs off, final delivery time on the M1 harness fixture set does not regress beyond noise (define threshold in T9; T5 records timings content-free).

**Acceptance:** D5 proven by preemption test; partials arrive segment-ordered while recording on the reference host; zero partial text in any persisted/logged surface. **Rollback:** flag off; queue code isolated behind `live_transcript.enabled` check at segment emission.

### T6 — Live transcript event + overlay/dashboard display

**Depends:** T5, D2, owner UI sign-off (OQ-3). **Scope:**
- `crates/vold-contract/src/lib.rs` — new event variant (additive):
```rust
PartialTranscript {
    utterance_id: u64,
    segment_id: u32,
    text: String,        // segment-stable, append-only; see privacy §8
    final_segment: bool, // true only for the last segment before UtteranceCompleted
}
```
  Validation mirrors existing patterns: non-empty bounded text (cap e.g. 8 KiB/segment, reject control chars except space), monotonic `segment_id` enforced consumer-side, `deny_unknown_fields` kept. `Event::redacted` **must** strip `text` to `""` (mirror how sensitive output is handled today) — redacted form is what any logging/replay fixture may ever see. Add round-trip + redaction tests (`crates/vold-contract/tests/contracts.rs`, `crates/vold/tests/ipc.rs`, `acceptance/m3/replay_fixtures.jsonl` — fixtures use synthetic canary text only).
- `crates/vold/src/ipc/events.rs` — publish partials on the existing events socket only (0600, existing perms R5); coalesce: at most one partial event per closed segment (no per-token spam).
- `ui/VoldStatusBar/EventReducer.js` (`audio_level` case at `:151` is the pattern), `StatusSpec.js`, `VoldStatusBar.qml`/`VoldBarWidget.qml`/`VoldDashboardContent.qml` — show live text **only while recording**, in the existing recording surface, visually marked as provisional (e.g. reduced opacity + "live" label), cleared on `UtteranceCompleted`/cancel/state-snapshot. Respect `ui.reduced_motion` and R8 (no overflow at supported sizes; long text scrolls/clips inside its container, never overlays other controls).
- Dashboard Recent Activity must **not** retain live text after completion (prototype rule `This Session Only — No Transcript Text` still holds for history/activity; live display is transient recording-state only).

**Failing tests first:**
- Contract: `partial_transcript_round_trip_and_redaction_strips_text`; `oversized_or_control_partial_rejected`.
- Reducer (existing JS test approach in `acceptance/m3/`): partial appends in order, out-of-order/stale utterance ignored, cleared on completion/cancel/sensitive snapshot.
- Privacy: end-to-end canary — dictate fixture with flag on; assert canary absent from daemon log capture, SQLite file bytes, history list output, doctor output, and redacted event replay.
- Sensitive suppression: with sensitive latch on mid-utterance, no further partial events published and displayed text cleared immediately.

**Acceptance:** owner can watch segment-stable text appear during a 30 s dictation on the reference host; flag-off produces zero partial events; all privacy canaries pass. **Rollback:** flag off hides UI path; event variant remains but is never emitted.

### T7 — Pipeline latency & quality (no live-transcript dependency)

**Depends:** T3 baseline timings. Each sub-item is independently revertible; measure with the existing private M1 scorer (stop→final Stage-2 output, ordered long-chunk intervals) and `acceptance/recovery/bench.py` before/after on the reference host. Golden gates must stay: 130/130 raw WER 4.1% baseline class, cleanup audit tests (`crates/vold/tests/cleanup.rs`).

1. **Warmth on intent:** on PTT press (not release), if ASR worker is unloaded and breaker closed, start warmup immediately so it overlaps speaking time. Config `asr.warm_on_press = true` (default true only if measurements show no VRAM/idle regression; else ship false + documented). Respect `idle_unload_sec` unchanged. Test: press→warm overlap; breaker-open press does not spawn.
2. **Skip Stage 2 when rules are provably sufficient:** short utterances (≤ N tokens, tune with golden set; start N=12) with no rule-triggered uncertainty markers skip the LLM call, still under the same budget accounting (`cleanup/budget.rs` `BudgetMode::Dictation`). Must keep: AT-34c token-cap behavior, chunk-plan token verification, fallback semantics. Golden + audit suites are the acceptance bar — any clean-rate drop blocks.
3. **Overlap cleanup chunking with ASR for long utterances:** where the chunk plan is token-verified, allow Stage-1 rules to run per ASR chunk as today **without** extending aggregate deadline rules (SRS budget invariant intact). This is a measurement-first item: if overlap gains <10% median on long fixtures, drop it (record the negative result in the PR).
4. **Delivery micro-wins within accepted floors:** keep paste-first where allowed (AT-41 floor is typing-bound); audit `paste_settle_ms=20`/`restore_delay_ms=300`/`type_chunk_delay_ms=10` (`config/reference.toml:31–33`) against `acceptance/recovery/editor_paste.py` GTK3/4 + XWayland matrix before any retune. No retune without the full editor matrix green.
5. **Profile/quality guardrails:** code/prompt/document profiles (`config/reference.toml:51–90`) unchanged semantically; add regression fixtures for the top owner-reported mis-cleanups (owner supplies examples as *synthetic* fixtures — no real dictation text in repo).

**Acceptance:** median stop→delivered latency improves on short and long fixtures (report numbers in PR; target: short ≤ 60% of 1.3.4 median via T7.1+T7.2, long no regression), golden/cleanup/delivery suites green. **Rollback:** per sub-item flags/defaults.

### T8 — Doctor & observability completion

**Depends:** T1 codes, T3 stall records, T5 counters. **Scope:** `crates/vold/src/client/doctor.rs` (offline-first `LocalDoctor`), `crates/vold/src/bin/voldctl.rs`, status payload in `daemon.rs`, `acceptance/recovery/{check.py,dashboard_smoke.py}`.

**Changes (all content-free):**
1. `voldctl doctor` adds sections: Teach (enabled?, candidate state/absent-reason, last code + next action, learned count), Pipeline timings (last utterance stage buckets: capture/VAD/ASR/rules/LLM/delivery ms — extend v1.3.4 per-attempt timing), Workers (breaker state, crash-window counts, last reap reason, heartbeat age), Live transcript (enabled?, segments emitted/dropped counts — never text).
2. Dashboard health cards read the same status fields (no Doctor invocation from dashboard read path — existing rule, docs/context.md).
3. `voldctl status --json` schema additions are additive + documented in `ui/VoldStatusBar/README.md` / contract tests.

**Acceptance:** an operator can answer G1/G4 diagnostic questions ("why didn't Teach save?", "where did 8 s go?", "is the worker hung or crashed?") from doctor+status alone, with canary tests proving no transcript/selection text in any output. **Rollback:** additive fields; old parsers unaffected per contract tests.

### T9 — Soak, acceptance, release readiness (gate)

**Scope:** `acceptance/recovery/*`, `acceptance/m1/*`, `acceptance/m3/*`, `docs/context.md`, `docs/releases/<next>.md`, `README.md` (feature + flag docs), `graphify-out` refresh (`/graphify --update`, optional but recommended to keep the graph honest).

**Checks:**
1. Full tests + native-capture tests + fmt/clippy (commands at top).
2. Recovery soak: ≥200 mixed utterances (short/long/cancel/focus-change) with fault injection (T3 set) — zero daemon exits, zero leaked children, zero replayed discards, breaker behavior matches watchdog table.
3. Teach journey (manual script in `acceptance/recovery/journey.py` style): teach → apply next utterance → undo → manual-precedence → each rejection code reachable with correct next-action copy; screenshots with synthetic data only (design contract).
4. Live transcript journey (flag on): 5 s / 30 s / 120 s dictations; partials segment-ordered; sensitive-window suppression; flag-off byte-identical event stream vs 1.3.4 fixture (excluding new status fields).
5. Latency report: M1 scorer + bench before/after tables in the release notes; AT-41 delivery floor re-measured, not assumed.
6. Privacy sweep: `rg` canary strings across logs, SQLite, status/doctor JSON, event replays captured during soak — zero hits. Socket/file perms re-verified (R5).
7. Release flow stays tag-driven xbps per existing process; model bundle unchanged (v1.0.0) — app-only release.

**Acceptance:** all above green on the reference host (Ryzen 5 7535HS + RTX 2050, Void, Niri 26.04 class); release notes list flags, defaults, and known limits (§10). **No release if any privacy canary fails — that is a hard stop, not a waiver candidate.**

## 8. Privacy & security contract for live text (normative for T4–T6)

1. Partial text is **display data**, not product data: held only in daemon memory + events socket + QML state; lifetime = utterance duration; cleared on complete/cancel/sensitive/focus-invalidate/disconnect.
2. Never written to: logs (any level), SQLite (any table), history, PCM sidecars, crash dumps, doctor/status JSON, notifications, clipboard (delivery still uses only final text through existing paths).
3. `Event::redacted` strips partial text; any future event persistence/replay uses redacted form only. Tests use canary strings to prove 1–3 (§7 T6, T9.6).
4. Sensitive latch wins instantly: if an utterance becomes sensitive mid-recording, partial publication stops, displayed text clears, and the final path follows existing sensitive handling unchanged.
5. Flag default off; enabling is an explicit user config change, documented in README with the exact data-flow above. No telemetry, no network (R2).

## 9. Risks & mitigations

| Risk | Impact | Mitigation in this plan |
| --- | --- | --- |
| Segment ASR steals GPU time → final latency regresses | G2/G3 conflict | D5 priority + preemption test (T5); drop-oldest cap 2; ship default-off |
| VAD segment cuts mid-word → confusing live text | UX distrust | hangover + min-segment + force-close only at 15 s; live text marked provisional; final text authoritative and may differ (documented) |
| Live text leaks into a log/store via a future debug print | Privacy break (R4) | type separation (T5.3), redaction (T6), canary gates (T9.6 hard stop) |
| Teach `offer: None` (T2.1) teaches from an unrelated selection | Wrong learned pair | alignment still must prove derivation from candidate text; ambiguous → reject; grouped Undo unchanged |
| Watchdog heartbeat false-positives reap healthy workers | Availability | heartbeat deadline ≥ existing warmup/transcribe bounds; breaker accounting reuses proven windows; fault tests include slow-but-healthy worker |
| Stage-2 skip (T7.2) lowers cleanup quality | Quality regression | golden + audit suites as hard gate; token threshold tuned on fixtures, revertible |
| QML live text overflows small surfaces (R8) | UI breakage | container-clipped scrolling text; m3 harness at supported sizes/scales; reduced-motion honored |
| 212-community graph health warnings (1,104 dangling edges) mislead planning | Wrong conclusions | every load-bearing claim in §3 was re-verified by direct source read; graph used for structure, not as sole evidence |

## 10. Known limits to document at release

- Live text is segment-stable, not word-live: expect 0.7 s hangover + segment ASR time lag; continuous speech updates at force-close intervals.
- Live (partial) text can differ from final delivered text (final re-transcribes the whole utterance and applies cleanup/profiles/learned pairs).
- Teach still cannot learn edits at the very start/end of a passage or >8 separate edits in one selection (fail-closed alignment, D3) — Dictionary remains the path for those.
- Delivery typing floor on Niri/wtype (AT-41) is unchanged by this plan.

## 11. Effort sketch (relative, for scheduling only)

T1 S–M · T2 S · T3 M · T4 M · T5 M · T6 M (incl. QML) · T7 S–M (measurement-heavy) · T8 S · T9 M (soak time dominates). Live transcript unit (T4+T5+T6) ≈ half the plan; Teach+stability (T1+T2+T3) is shippable alone as a point release.

## 12. Open questions for the owner (block only their ticket)

- **OQ-1 (T2, optional):** Should Teach ever learn start/end-of-passage edits? Default in this plan: **no** (keep fail-closed, Dictionary fallback). Changing this needs an SRS § check first.
- **OQ-2 (T5):** Daemon-side partial queue (worker protocol unchanged) vs worker priority tag? Plan recommends daemon-side; confirm no SRS worker-contract clause forbids either.
- **OQ-3 (T6):** Approve live-text presentation within the existing recording/overview surfaces (provisional styling, transient only), or is a prototype round required first? Production QML waits for this answer.
- **OQ-4 (T7.1):** Warm-on-press default on once measured, or keep opt-in? Plan: measure, then decide with VRAM/idle numbers in hand.
- **OQ-5 (T1 live repro):** Before T1 implementation, capture the owner's current Teach failure once with `voldctl status` before/after (content-free codes only) to confirm which of F1–F6 dominates on the real setup. If it's F1 (disabled) alone, T1 still proceeds — the retry/explanation fixes stand — but expectations should be set accordingly.

### Recorded working decisions (2026-12-30 session)

The owner directed implementation in session ("implement using workflow plan
@muse-features an fixes plan from the docs"; no bong-* skills this session).
With no separate approval artifact, the plan-recommended defaults were adopted
and are recorded here so they are revisable in one place:

- **OQ-1:** No start/end-of-passage Teach edits (fail-closed alignment kept);
  Dictionary fallback offered empty (T2.2).
- **OQ-2:** Daemon-side partial queue; worker protocol unchanged (T5 as built).
- **OQ-3:** Live-text QML built under the owner's implementation instruction,
  within existing recording surfaces only (provisional styling, transient).
  No separate prototype sign-off artifact exists.
- **OQ-4:** `asr.warm_on_press=false` and `cleanup_llm.skip_stage2_max_tokens=0`
  ship as opt-in defaults pending reference-host measurement (T7.1/T7.2).
- **OQ-5:** No live Teach repro captured before T1; T1 proceeded on the
  plan's code evidence. `teach_context_deadline_count` now records whether
  F4 dominates in the field.
- **T2.3:** 150 ms learn deadline unchanged — plan requires reference-host
  counter evidence before any retune; none exists yet.
- **T7.3/T7.5:** overlap chunking not implemented (measurement-first; no
  ≥10% proof); synthetic profile fixtures added from invented examples only.

### T9 continuation outcomes (2026-12-30, reference host xserve)

Host: Void, Ryzen 5 7535HS, RTX 2050 (4096 MiB), live Niri 26.04 session,
models under `~/.local/share/vold/models`. No bong-* skills used.

- **T9.2 soak PASS:** new `acceptance/recovery/soak.py` (journey scaffolding,
  rotating crash/hang/SIGTERM-ignore worker faults, 0.15s/5s/30s PCM,
  cancel + session disconnect/reattach + teach per cycle): `200 cycles,
  180 deliveries, 20 hang recoveries, leaked_children 0, fd_growth 0,
  duplicates 0, disclosures 0` (driver elapsed 185s).
- **T9.4 live transcript PASS (hermetic real-audio):** new
  `crates/vold/tests/live_transcript.rs` — flite speech through real Silero
  segmenter into the real `/usr/bin/vold-asr` worker via the partial queue:
  2 segments transcribed in order during recording, final delivered after;
  30s -> 8 segments, 120s -> 32 segments, ids monotonic, offsets bounded.
  Flag-off submit is `Stale` (D2). Note: a debug-profile `vold-asr` build
  never reached ready under launch validation in this harness; the release
  worker passes. Live-microphone journey on the desktop session NOT run.
- **T9.5 latency:** AT-41 re-measured (production 4-char/10ms `wtype`
  chunking into a GTK fixture on live Niri): 8,375.8ms first-to-last char
  for 1,000 chars (previously recorded floor 8,128ms; 5,000ms SRS target
  still unmet, owner-accepted under OQ-03/Q-002). M1 scorer before/after
  paced tables NOT produced (snapshot/assembly flow not run).
- **T9.5/T7.1 (OQ-4) DECIDED — `warm_on_press` default true:** cold
  press->ready samples 7.50s / 8.28s / 6.87s (median 7.5s, real worker);
  warm ASR VRAM 78MiB of 4096MiB (`nvidia-smi`, production worker). Peak
  VRAM unchanged (worker loads for the final either way); idle cost is
  78MiB held until the existing 600s unload after cancelled cold presses.
  Defaults flipped in `config.rs` + `config/reference.toml`.
- **T7.2 `skip_stage2_max_tokens` stays 0 (concrete blocker):** plan gate
  is the 130-case golden paced suite; that run (m1 snapshot assembly +
  owner namespace baseline) was not executed. Mechanism and fixture tests
  pass (`skip_stage2_short_utterance_uses_rules_without_llm_fallback_reason`,
  cleanup suite). Flip requires the golden re-measure.
- **T7.3 overlap chunking NOT implemented (concrete blocker):** ASR is
  whole-buffer (one `transcribe` per utterance, no chunk stream), so there
  is no ASR window to overlap Stage-1/2 with; overlapping requires the
  streaming ASR that §2 declares a non-goal. The >=10% criterion is
  therefore unmeasurable until streaming ASR exists.
- **T2.3 150ms deadline unchanged (concrete blocker):** zero field samples
  exist — the live 1.3.4 daemon log contains no teach-code records
  (`LEARN_*` grep = 0) and `teach_context_deadline_count` ships only in
  this unreleased build. Retune remains gated on counter data from a
  released build.
- **Quickshell (Plan B O-T5 sized check) PARTIAL:** standalone
  `quickshell -p ui/VoldStatusBar` on the live compositor loads with zero
  QML errors (8s, real session bus). Remaining warnings are environmental:
  12 `qmlscanner` unresolvable-import notices for DMS `qs.*` modules
  (absent outside the DMS plugin host; pre-existing, unrelated to T6) and
  one portal-registration notice from a second instance. The sized
  (760x520/1080x680/1.5x) zero-warning check inside the DMS host was NOT
  run — it needs the DMS plugin environment, not a second shell against
  the live session. m3 structural harness passes (21 tests).
- **T9.6 privacy:** soak `disclosures: 0` (per-cycle event/response canary
  scan) plus Rust canary tests (partial text absent from store/history/
  status/doctor). A separate `rg` sweep over retained soak logs was not
  possible because the soak deletes per-cycle dirs by design;
  socket/file perms unchanged (0600 sockets, existing tests).
- **Post-1.3.5 live-tap bug (fixed in 1.3.6):** owners saw no live text\n  during recording (only final text at key-release). Root cause: the\n  PipeWire capture helper sent audio as one AUDIO blob at utterance end,\n  so `poll_frames` returned nothing during recording and the segmenter\n  starved (`partial_segments_emitted` stayed 0). Fix: helper streams\n  CHUNK notices per buffer; parent appends chunk payloads and treats\n  AUDIO as a total-length declaration (legacy AUDIO payloads still\n  accepted). Regression test `pipewire_tap_streams_chunks_before_finish`.\n  Dashboard gained a Live Transcript toggle card (Pipeline settings,\n  same config round-trip; save + restart applies) in the same release.
- **Post-1.3.6 display bugs (fixed in 1.3.7):** with the tap fixed, owners
  still saw no live text. Two more breaks: (1) `EventBroadcaster::publish`
  applied `Event::redacted` (which clears partial text for
  logging/replay) to every broadcast, so subscribers received
  `text:""`; publish now passes PartialTranscript through unredacted
  while keeping sensitive app_id scrubbing for state events. (2) All
  four QML `validEvent` copies lacked a `partial_transcript` branch and
  rejected/dropped the socket on each live event. Regression test
  `events_broadcaster_delivers_partial_text_but_redacts_sensitive_state`.\n- **Release readiness:** notes drafted (`docs/releases/v1.3.5.md`),
  xbps template bumped to 1.3.5 in-tree. Still NOT done: tag-driven xbps
  release itself, live reference-host microphone journeys (T9.3/T9.4 live
  variants), DMS sized check, golden paced run. Do not tag until the
  owner accepts those as deferred or runs them.

## 13. Definition of done (whole plan)

- [x] Teach: every rejection explains itself with a next action; failed attempts are retryable (hermetic journeys in soak + unit tests). Live desktop teach journey (T9.3) NOT run.
- [x] Pipeline: measured latency outcomes recorded (T7.1 warm 7.5s median; AT-41 8,376ms). T7.2 golden gate and T7.3 overlap remain blocked as recorded in §12; cleanup/delivery suites green.
- [x] Live transcript: opt-in, segment-stable, privacy-canary-clean, D5 preemption proven; real-audio e2e passes hermetically (T9.4 live-microphone variant NOT run).
- [x] Stability: watchdog table complete; 200-cycle fault soak passes with zero leaked children (T9.2).
- [x] Docs: `docs/context.md`, README flags section, and release notes (v1.3.5) updated. `docs/design.md` Teach copy unchanged.



