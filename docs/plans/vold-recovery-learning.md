# Responsive dictation, model recovery and explicit correction learning

Tests: python3 acceptance/recovery/check.py junit {report} {files}

## Goal
Keep status, cancel and GUI responsive during faults. Recover without restarting the desktop. Teach one correction by selecting the full corrected paste and pressing Mod+Alt+L. No passive monitoring or model training.

## Sources
- docs/rules.md | current
- docs/design.md | current
- docs/SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md | current

## Architecture Review
- Reviewer: gpt-6.3-astra (medium)

## Evidence and constraints
On v1.1.3 status answered, doctor took about eight seconds, and vold and vold-asr were present. No crash reproduced. Control reads block the owner, GPU queries lack a deadline, failed native open leaves no pipeline, disconnected inference drops the receiver without restoring the pipeline, and shutdown waits on launch channels. Verify each with fault injection before attributing field incidents. Keep SRS deadlines, CUDA policy, privacy, literal snippets and R1–R8. Use existing approved UI states only.
Run one worker at a time. Root temporary files, checkout-specific Cargo targets, cache writes and benchmark fixtures under /media/Toto/Documents/bongbetic/vold/target/recovery. Reuse dependencies offline, disable incremental compilation and debug info, avoid copying models, check free space before builds. Keep controller identity and existing records intact.
Track work in GitHub issues and deliver a draft pull request for human review. No live restart, install or release. Before any later rollout the owner should verify a prior package and private DB backup, rehearse restoration, check doctor, reconnect, dictation and undo on a test session, and stop on any hang, leak or wrong replacement. Disable learning and restore prior package with compatible DB on regression.

## Readiness

```json
{
  "risk": "standard",
  "reason": "Local opt-in desktop change with no deployment or privilege change. Sensitive selection and availability require explicit fault and privacy gates.",
  "checks": {
    "regression": {
      "command": "python3 acceptance/recovery/check.py regression",
      "cases": {
        "adapter": [
          "AC-1",
          "AC-2"
        ],
        "workspace": [
          "AC-3",
          "AC-4",
          "AC-5",
          "AC-6",
          "AC-7",
          "AC-8",
          "AC-9",
          "AC-10",
          "AC-11",
          "AC-12",
          "AC-13"
        ]
      }
    },
    "integration": {
      "command": "python3 acceptance/recovery/check.py integration",
      "cases": {
        "control": [
          "AC-3",
          "AC-4"
        ],
        "models": [
          "AC-5",
          "AC-6",
          "AC-7"
        ],
        "gui": [
          "AC-8"
        ],
        "learning": [
          "AC-9",
          "AC-11",
          "AC-13"
        ]
      }
    },
    "security": {
      "command": "python3 acceptance/recovery/check.py security",
      "cases": {
        "privacy": [
          "AC-4",
          "AC-10",
          "AC-12"
        ]
      }
    },
    "e2e": {
      "command": "python3 acceptance/recovery/check.py e2e",
      "cases": {
        "recovery": [
          "AC-8",
          "AC-11",
          "AC-13"
        ]
      }
    },
    "performance": {
      "command": "python3 /media/Toto/Documents/bongbetic/vold/target/recovery/bench.py",
      "budgets": {
        "p95": {
          "direction": "max",
          "limit": 250,
          "unit": "ms",
          "regression_pct": 5
        }
      }
    }
  },
  "omit": {
    "release": "Draft pull request only. No distributable or installed change requested."
  }
}
```

## Tickets

### Ticket T1: Establish reproducible local checks
- Labels: ticket, ready-for-agent
- Blocked by: none
- Touches: literal:acceptance/recovery/check.py, literal:acceptance/recovery/bench.py, literal:acceptance/recovery/test_check.py
- Method: check
- Verification: python3 -m unittest discover -s acceptance/recovery
- Review depth: standard

**Scope**
- Reuse the three listed files from local candidate 02ee5c863faa71971d064bca01497e3163bc3a73 in the assigned checkout. Preserve its 23 tests and add the timeout regression below. Run the full T1 verification against the new checkout. Prior results do not qualify this revision.
- Keep offline Rust and Python selection, fresh JUnit reports, exact JSON gate cases, private fixtures, redaction and bounded child cleanup. Copy the reviewed bench.py unchanged to the workspace benchmark path before comparing revisions.
- Use a private daemon for each batch, never a live user socket. The full performance comparison runs on the base and assembled candidate with the same workload and environment.

**Out of Scope**
- Production changes belong to T2–T6. T7 owns the combined soak and final suite wiring. Extra coverage suggestions alone are follow-ups unless required by the criteria or binding project rules. Report reproducible defects, false passes, unsafe behavior and rule violations as blockers.

**Acceptance Criteria**
- [ ] AC-1: All 23 existing tests pass. Selected Rust and Python runs reject empty, skipped, failed, stale or incomplete results and propagate tool failures. Gate case sets match exactly.
- [ ] AC-2: The serial fixture demonstrates blocking under partial-client load. The benchmark reports five finite p95 values, each from 100 status exchanges in an isolated batch. A new automated CLI test verifies that --timeout values 0, -1, nan and inf each produce an argument error before daemon startup.

### Ticket T2: Keep daemon controls responsive
- Labels: ticket, ready-for-agent
- Blocked by: T1
- Touches: literal:crates/vold/src/ipc/control.rs, literal:crates/vold/src/ipc/events.rs, literal:crates/vold/src/client/uds.rs, literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/daemon.rs, literal:crates/vold/tests/ipc.rs, literal:crates/vold/tests/desktop_integration.rs
- Method: tdd
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: deep (security, data, api)

**Scope**
- Use preserved local candidate 03308b4c1b0700978aced3cb2109699bceb7836e as a reference within Touches. First run regression tests against the plan branch and observe genuine failures for AC-3 and AC-4. Reuse verified fixes only after the failing-test gate. Retain existing coverage and verify the complete new candidate.
- Bound peers, bytes and work per turn. Use nonblocking control and event I/O with a monotonic deadline for each connect and each complete exchange. Partial progress must never restart the clock. Keep policy single-owner and dispatch at most one control request per poll so pending session changes apply before the next request.
- Cache GPU telemetry off the daemon loop. Expire stale samples. Allow one probe at a time, bound output collection and terminate and reap timed-out probes even when another process holds the output pipe open.

**Required verification**
- Start with failing behavioral tests for both criteria through existing public interfaces in the two listed test files. Use controlled test-owned resources only. During implementation add deterministic unit tests alongside the production logic in the listed modules where private state needs coverage. Run both layers in the existing verification command.
- Deterministic tests exercise the actual deadline, framing and admission logic with controlled time and simulated I/O outcomes. Cover an unavailable connection slot, partial progress, a blocked write, valid JSON padded to the byte limit and one byte beyond, and counts below, at and above the peer and per-turn limits. Check that a timed-out frame cannot be resumed as an unrelated event. Use small injected capacities with the production admission path for boundary cases.
- Integration tests use private local Unix sockets and bounded fixtures to verify the 250 ms status and cancel target, total connect and read deadlines, stalled-reader recovery and stable descriptor counts across repeated cleanup cycles. Include a full private event queue during connect, a 100 ms read receiving one byte every 30 ms for 600 ms and a complete-event control. Confirm blocked writes on both control and event paths before asserting recovery. Check that a later healthy client succeeds. Never target the running desktop daemon.
- After the baseline failing-test gate, restore the preserved T2 implementation and its module tests within Touches. Limit the new change to the control admission regression in crates/vold/src/ipc/control.rs. Keep the working production limits unchanged. Keep separate workspace Cargo targets for the baseline, reproduction and corrected candidate.
- Use fresh daemon state for each case, bound every socket wait and assert the applied session before reading responses. Queue two complete requests on separate private sockets in known acceptance order before polling. Exercise attach then toggle and attach then attach. Pad the first valid JSON frame to 4,095, 4,096, 4,097 and 65,536 bytes including newline. Verify each successful attachment is applied once, the toggle observes the new session and successive attachments apply in order. Keep this matrix passing on the restored candidate. The earlier ordering defect was reproduced on fb6c5ba8 and is already fixed in 03308b4c.
- Test the per-poll budget separately from the existing eviction test. With an empty private server, capacity four and budget two, queue three idle test clients before polling and keep them alive. Assert exactly two peers after the first poll and three after the second. No eviction can mask early admission.
- Verify test sensitivity in a disposable workspace copy by increasing only the admission loop bound above the configured budget. The first count must fail with three instead of two. Record that evidence and verify both counts pass on the unchanged production implementation. Exclude the deliberate change from the candidate.
- A read chunk ending does not establish that a peer lacks a complete frame. Preserve acceptance order among already buffered complete requests while bounding work by the existing frame and peer limits. A genuinely incomplete peer must yield without waiting for more bytes. Test this separately with one and then multiple unfinished frames crossing the chunk boundary and a later healthy status or cancel request.
- Use an isolated fake GPU probe that outlasts its deadline. Observe starts, peak concurrency, exit and reaping during repeated telemetry requests. Verify a later probe can run and expired results are discarded.

**Out of Scope**
- Model supervision, GUI behavior and learning remain in T3–T7. Additional test ideas are follow-ups unless they demonstrate a defect, a missing required check or a project rule violation.

**Acceptance Criteria**
- [ ] AC-3: Status and cancel each respond within 250 ms under partial frames, stalled readers and a hung GPU probe. Probe concurrency never exceeds one, timed-out probes are reaped, and queued session changes take effect in acceptance order for complete frames through 65,536 bytes. Incomplete frames yield without delaying healthy controls beyond 250 ms.
- [ ] AC-4: Control and event connects and exchanges honor total deadlines even with partial progress. Overlong frames and excess connections fail within bounds. Valid boundary requests and later healthy clients succeed without descriptor growth.

### Ticket T3: Recover native pipeline and model failures
- Labels: ticket, ready-for-agent
- Blocked by: T2
- Touches: literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/daemon.rs, literal:crates/vold/src/pipeline/daemon.rs, literal:crates/vold/src/pipeline/stage.rs, literal:crates/vold/src/supervision/asr.rs, literal:crates/vold/src/supervision/asr_launch.rs, literal:crates/vold/src/supervision/launch.rs, literal:crates/vold/src/supervision/llama.rs, literal:crates/vold/src/supervision/breaker.rs, literal:crates/vold/tests/pipeline.rs, literal:crates/vold/tests/desktop_integration.rs
- Method: tdd
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: standard

**Scope**
- Inject missing helpers, failed open, hung launch, worker exit during inference and idle unload. Reconstruct lost pipeline off-loop, settle active policy once, propagate tick failures, preserve configured breakers, fallback and retry budgets. Cancel and reap launchers and late children. Record redacted stage, exit category and timing only.

**Required verification**
- Preserve the existing T3 regression coverage from local candidate 5cdac8544214e665f6559bcec884b6f179191c3c. Run the public tests against the plan baseline first and verify genuine failures for AC-5 through AC-7. After that gate, restore only listed source and test files within Touches. Leave controller-owned ticket records unchanged. Reproduce both defects in isolated llama.rs module tests before fixing them. Use separate workspace build directories for the baseline, reproduction and corrected candidate.
- AC-7 — Copy the worker PID under a short lock and release the lock before reading process mappings. Stall the verification read behind a controlled barrier. While the barrier is held, cancel startup and prove the registered child exits and is reaped within the existing shutdown budget. Bound all waits, release the barrier on failure and ensure cancellation cannot publish a ready worker. Keep process and mapping identity checks intact.
- AC-6 — Terminate a synthetic worker immediately after its successful health check. Distinguish process exit from an unsafe endpoint observation. After confirmed reaping, revalidate the runtime parent and require a recorded socket identity. Reclaim only the previously observed socket when both identities still match. Leave unobserved sockets untouched. Prove a subsequent launch in the same runtime succeeds after the applicable retry delay or reset, without manual deletion. Verify a replaced socket, changed parent or live owner remains untouched.
- Run the complete ticket verification and independent review on the corrected revision. Preserve ASR and cleanup retry accounting, fallback, privacy and shutdown coverage.

**Out of Scope**
- Limit new changes relative to the preserved candidate to the two llama.rs fixes and their regression tests. Keep existing deadlines, configuration, protocol and model selection. Do not alter the installed daemon or live model files.

**Acceptance Criteria**
- [ ] AC-5: Temporary open failure and inference disconnect recover to a successful next dictation after fault removal or configured breaker reset.
- [ ] AC-6: Repeated ASR and cleanup crashes respect backoff and SRS fallback without duplicate delivery or wedged state.
- [ ] AC-7: Shutdown during hung warmup finishes within the configured deadline with no orphan workers.

### Ticket T4: Clear stale GUI state and reconnect
- Labels: ticket, ready-for-agent
- Blocked by: T3
- Touches: literal:ui/VoldStatusBar/VoldDashboardContent.qml, literal:ui/VoldStatusBar/VoldBarWidget.qml, literal:ui/VoldStatusBar/VoldStatusBar.qml, literal:ui/VoldStatusBar/tray-shell.qml, literal:acceptance/m3/test_harness.py, literal:acceptance/m3/harness.py
- Method: tdd
- Verification: python3 -m unittest discover -s acceptance/m3
- Review depth: standard

**Scope**
- Use existing offline and idle states. Bound outstanding refreshes, discard stale replies and clear transient state on EOF, invalid data and timeout. Exercise actual QML against a simulated socket.

**Required verification**
- In the failing-test phase, reuse only acceptance/m3/test_harness.py from preserved candidate dcf4e6bcc55457a90e49ef8dc7687633ab0eeec5. Add self-contained test_ac8_ behavioral assertions that fail on the plan baseline without depending on new harness helpers. After that gate restore acceptance/m3/harness.py and the four listed QML files. Update the private fixture in harness.py and reproduce both review findings against the preserved QML before correcting it. Keep previous restart, refresh, stale-reply and idle-silence coverage.
- Require notice and outcome codes to be strings and own keys of the appropriate allowed-value map before lookup on every surface. Exercise valid strings, single-element arrays including ["COLD_WARMUP"], inherited property names, whitespace and malformed known payloads. Invalid input must clear stale activity and never appear as a valid notification.
- Model the daemon with exactly one initial snapshot per successful connection. After malformed input following a valid snapshot, leave the server side open. Verify that each client invalidates old state and resubscribes using the existing retry cadence. Only a new connection receives a fresh snapshot. Use distinct utterance_id values and observable state changes to prove recovery. Verify dashboard health and lists refresh and stale callbacks cannot restore old activity.
- Bound waits using the existing five-second initial snapshot timeout and per-surface retry intervals (one second for the overlay, 1.5 seconds for dashboard, bar and tray) plus a documented scheduling tolerance. Check missing initial snapshots independently. A healthy silent connection must stay open. Repeated malformed input must not cause a tight reconnect loop.
- Run the ticket unittest command and python3 acceptance/m3/harness.py --private-reconnect. Require ten simulated restart cycles across all four production QML handlers with per-surface evidence. Report any stubbed visual containers separately from full desktop rendering.

**Out of Scope**
- Keep the existing design, daemon protocol and production configuration. Use private fixtures only. Do not restart the installed desktop or change the other tickets.

**Acceptance Criteria**
- [ ] AC-8: Across ten daemon restarts the dashboard, bar, tray and overlay follow docs/design.md, clear stale activity and accept the next snapshot without a reload or tight retry loop.

### Ticket T5: Learn one selected correction privately
- Labels: ticket, ready-for-agent
- Blocked by: T4
- Touches: literal:crates/vold-contract/src/lib.rs, literal:crates/vold-contract/tests/contracts.rs, literal:crates/vold/src/config.rs, literal:crates/vold/src/bin/voldctl.rs, literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/ipc/control.rs, literal:crates/vold/src/daemon.rs, literal:crates/vold/src/delivery/mod.rs, literal:crates/vold/src/delivery/wayland.rs, literal:crates/vold/src/delivery/controller.rs, literal:crates/vold/src/session/niri.rs, literal:crates/vold/src/store/mod.rs, literal:crates/vold/src/store/sqlite.rs, literal:config/reference.toml, literal:packaging/void/niri/vold.kdl, literal:crates/vold/tests/store.rs, literal:crates/vold/tests/delivery.rs, literal:crates/vold/tests/desktop_integration.rs
- Method: tdd
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: deep (security, data, api)

**Scope**
- Opt in via config and example Niri shortcut invoking voldctl learn. Hold only the last ordinary PASTE_DISPATCHED result (dispatch does not prove insertion) in volatile memory for 60 seconds. Clear on new capture, focus change, lock, expiry or use. Track primary-offer generations without reading content. Reject changed offers during reads, reconnects and uncertain focus. Read fresh Wayland primary selection only on shortcut with deadline, byte limit and same eligible focus before and after. Require full passage with at least one unchanged word on either side of a unique contiguous substitution of 1–8 words per side (128 bytes each maximum), rejecting repeated ambiguous anchors. Never read regular clipboard or send text in arguments. Return text-free outcome.

**Required verification**
- Reuse the listed public tests from preserved candidate 10d77659e9e1e707898aa45d6df861ec8d3f8207. Establish genuine AC-9 and AC-10 failures on the plan baseline before restoring the listed source and configuration files. Keep prior privacy and persistence coverage. Use separate workspace builds for baseline, reproduction and candidate.
- Reproduce the blocked write in a private Wayland module fixture before fixing it. During primary-selection processing, dispatch a regular clipboard Send with 65,537 synthetic bytes to a pipe whose reader stays open without draining. Ensure the payload exceeds available pipe space. Bound the fixture independently so a regression cannot hang verification. Do not access the user's clipboard.
- Keep the Wayland event loop responsive on both data-control backends. A stalled regular transfer must not extend the existing 150 ms learning deadline. Use bounded nonblocking or independently managed writes, limit queued work and release descriptors on completion, cancellation, timeout and reader disconnect. Verify that a healthy reader receives the entire payload and subsequent requests succeed. On learning timeout, store nothing and disclose no text.
- Correct the commented opt-in Niri example to Mod+Alt+L invoking voldctl learn. Verify the example and preserve the disabled default. Run the complete ticket verification and independent review.

**Out of Scope**
- Limit new changes relative to the preserved candidate to clipboard write handling, the example shortcut and directly related regression tests within Touches. Leave the live desktop, installed bindings, model selection and T6–T7 unchanged.

**Acceptance Criteria**
- [ ] AC-9: An eligible selection persists only one normalized changed phrase and replacement in private SQLite across restart, without storing the passage.
- [ ] AC-10: Disabled, expired, sensitive, command, terminal, changed-focus, stale, unrelated or ambiguous selections leave no learned data or raw text in logs, events or history from learning.

### Ticket T6: Apply and undo learned phrases
- Labels: ticket, ready-for-agent
- Blocked by: T5
- Touches: literal:crates/vold/src/config.rs, literal:crates/vold/src/daemon.rs, literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/bin/voldctl.rs, literal:crates/vold/src/store/mod.rs, literal:crates/vold/src/store/sqlite.rs, literal:crates/vold/src/cleanup/engine.rs, literal:crates/vold/src/cleanup/rules.rs, literal:crates/vold/src/pipeline/daemon.rs, literal:crates/vold-contract/src/lib.rs, literal:crates/vold/tests/store.rs, literal:crates/vold/tests/pipeline.rs, literal:crates/vold/tests/desktop_integration.rs, literal:README.md, literal:docs/context.md
- Method: tdd
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: deep (security, data, api)

**Scope**
- Keep learned pairs separate from manual dictionary. Use bounded private storage, no destructive migration. Apply deterministic REQ-TOK-02 matching in normal dictation with and without LLM, never chain or override manual entries. Support undo last and disable without affecting manual entries. Document limits, recovery and checks.

**Required verification**
- Reuse the two failing desktop integration tests from the preserved 62-T6-a1 worktree. Run the strict JUnit gate on desktop_integration.rs, pipeline.rs and store.rs. Keep cleanup.rs unchanged and run it through the full native-capture verification command. Report ignored hardware tests separately.
- After the baseline failing-test gate, reuse only the listed source and documentation changes from preserved candidate ddf8bf71486cc85b32ae76b72c871c5d326cdb73. Keep the frozen tests and controller records intact. Retain the configuration save and reload tests for both learning settings, unrelated updates, older files and private permissions. Retain the reviewed module regressions and rerun them against the restored implementation.
- Independently inject dictionary and snippet read failures. Preserve readable manual entries and suppress learned replacements whenever either lookup fails. Distinguish successful empty results from errors. Verify normal precedence returns after recovery.
- Protect cardinal and ordinal scale words including quadrillion and quadrillionth, and negations including wonʼt (U+02BC) and don‘t (U+2018). Normalize equivalent apostrophes for eligibility checks without changing output spelling. Check the taught source, replacement and incoming phrase on both cleanup paths, including after restart. Retain positive controls for ordinary corrections.
- Reject punctuation at internal word boundaries before storing a correction and before token normalization when matching stored triggers or incoming spans. Preserve within-word hyphens such as “re-sign”. Teaching “silent. Rain” → “Climate” must not change “silent rain” after restart. Exercise previously stored punctuated triggers after undo and restart, incoming sentence boundaries and valid outer punctuation. Leave existing rows intact and preserve undo, privacy and manual precedence.
- Exercise AC-12 on both cleanup paths using the selected integration files and inline module tests in the listed cleanup sources. Retain the full workspace and hardware qualification requirements in T7.

**Out of Scope**
- Do not modify the shared test adapter, existing Qwen tests, or T7 qualification requirements in T6.

**Acceptance Criteria**
- [ ] AC-11: A teach, restart and repeat journey corrects the next matching phrase, leaves unrelated text alone and stops correcting after undo or disable.
- [ ] AC-12: Both cleanup paths preserve exact replacement casing and surrounding punctuation. Manual overlaps win. Conflicts, protected numbers, identifiers, negations, snippets, commands and sensitive contexts cannot be rewritten by learning.

### Ticket T7: Exercise combined recovery and learning
- Labels: ticket, ready-for-agent
- Blocked by: T6
- Touches: literal:acceptance/recovery/check.py, literal:acceptance/recovery/test_check.py, literal:acceptance/recovery/journey.py, literal:acceptance/m3/harness.py, literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/cleanup/engine.rs, literal:crates/vold/src/cleanup/rules.rs, literal:crates/vold/src/config.rs, literal:crates/vold/src/daemon.rs, literal:crates/vold/src/delivery/mod.rs, literal:crates/vold/src/delivery/wayland.rs, literal:crates/vold/src/ipc/control.rs, literal:crates/vold/src/ipc/events.rs, literal:crates/vold/src/pipeline/daemon.rs, literal:crates/vold/src/pipeline/stage.rs, literal:crates/vold/src/session/niri.rs, literal:crates/vold/src/store/sqlite.rs, literal:crates/vold/src/supervision/asr.rs, literal:crates/vold/src/supervision/asr_launch.rs, literal:crates/vold/src/supervision/llama.rs, literal:crates/vold/tests/desktop_integration.rs, literal:crates/vold/tests/pipeline.rs, literal:crates/vold/tests/store.rs
- Method: tdd
- Verification: python3 -m unittest discover -s acceptance/recovery
- Review depth: standard

**Scope**
- Run isolated end-to-end fixtures and a 100-cycle recovery soak. Include real native-capture build and reference host smoke before declaring hardware recovery. Record sanitized timings and resource counts. Run cargo fmt, clippy, locked offline workspace tests, native-capture tests and M3 checks. Missing prerequisites block qualification.

- Implement the declared regression, integration, security and e2e commands in check.py. For the integration learning case, exercise teaching, worker recovery and repeat dictation through the same components used in the AC-13 journey. Verify one corrected delivery, no duplicates and no disclosure. Run the complete integration gate at T7 merge and again on the assembled commit. Preserve all existing case IDs, checks and budgets.

**Out of Scope**
- No changes to production behavior or relaxation of qualification requirements. Do not install, deploy or publish a release.

**Acceptance Criteria**
- [ ] AC-13: Repeated startup, crash, cancel, reconnect, paste, teach and repeat cycles restore service without leaked children, increasing descriptors, duplicate output or text disclosure.
