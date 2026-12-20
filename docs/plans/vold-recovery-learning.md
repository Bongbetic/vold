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
          "AC-11"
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
- Bound peers, bytes, total deadlines and per-turn work for nonblocking control and event I/O. Keep policy single-owner. Cache single-flight GPU telemetry off-loop, time out and reap probes, expire stale samples.

**Acceptance Criteria**
- [ ] AC-3: Partial frames, stalled readers and a hung GPU probe cannot prevent status or cancel within 250 ms on a local fixture.
- [ ] AC-4: Overlong requests and saturated connections fail within deadlines without descriptor growth or losing later healthy clients.

### Ticket T3: Recover native pipeline and model failures
- Labels: ticket, ready-for-agent
- Blocked by: T2
- Touches: literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/daemon.rs, literal:crates/vold/src/pipeline/daemon.rs, literal:crates/vold/src/pipeline/stage.rs, literal:crates/vold/src/supervision/asr.rs, literal:crates/vold/src/supervision/asr_launch.rs, literal:crates/vold/src/supervision/launch.rs, literal:crates/vold/src/supervision/llama.rs, literal:crates/vold/src/supervision/breaker.rs, literal:crates/vold/tests/pipeline.rs, literal:crates/vold/tests/desktop_integration.rs
- Method: tdd
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: standard

**Scope**
- Inject missing helpers, failed open, hung launch, worker exit during inference and idle unload. Reconstruct lost pipeline off-loop, settle active policy once, propagate tick failures, preserve configured breakers, fallback and retry budgets. Cancel and reap launchers and late children. Record redacted stage, exit category and timing only.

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

**Acceptance Criteria**
- [ ] AC-9: An eligible selection persists only one normalized changed phrase and replacement in private SQLite across restart, without storing the passage.
- [ ] AC-10: Disabled, expired, sensitive, command, terminal, changed-focus, stale, unrelated or ambiguous selections leave no learned data or raw text in logs, events or history from learning.

### Ticket T6: Apply and undo learned phrases
- Labels: ticket, ready-for-agent
- Blocked by: T5
- Touches: literal:crates/vold/src/daemon.rs, literal:crates/vold/src/bin/vold.rs, literal:crates/vold/src/bin/voldctl.rs, literal:crates/vold/src/store/mod.rs, literal:crates/vold/src/store/sqlite.rs, literal:crates/vold/src/cleanup/engine.rs, literal:crates/vold/src/cleanup/rules.rs, literal:crates/vold/src/pipeline/daemon.rs, literal:crates/vold-contract/src/lib.rs, literal:crates/vold/tests/cleanup.rs, literal:crates/vold/tests/store.rs, literal:crates/vold/tests/pipeline.rs, literal:crates/vold/tests/desktop_integration.rs, literal:README.md, literal:docs/context.md
- Method: tdd
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: deep (security, data, api)

**Scope**
- Keep learned pairs separate from manual dictionary. Use bounded private storage, no destructive migration. Apply deterministic REQ-TOK-02 matching in normal dictation with and without LLM, never chain or override manual entries. Support undo last and disable without affecting manual entries. Document limits, recovery and checks.

**Acceptance Criteria**
- [ ] AC-11: A teach, restart and repeat journey corrects the next matching phrase, leaves unrelated text alone and stops correcting after undo or disable.
- [ ] AC-12: Both cleanup paths preserve exact replacement casing and surrounding punctuation. Manual overlaps win. Conflicts, protected numbers, identifiers, negations, snippets, commands and sensitive contexts cannot be rewritten by learning.

### Ticket T7: Exercise combined recovery and learning
- Labels: ticket, ready-for-agent
- Blocked by: T6
- Touches: literal:acceptance/recovery/check.py, literal:acceptance/recovery/test_check.py, literal:acceptance/recovery/journey.py, literal:acceptance/m3/harness.py
- Method: tdd
- Verification: python3 -m unittest discover -s acceptance/recovery
- Review depth: standard

**Scope**
- Run isolated end-to-end fixtures and a 100-cycle recovery soak. Include real native-capture build and reference host smoke before declaring hardware recovery. Record sanitized timings and resource counts. Run cargo fmt, clippy, locked offline workspace tests, native-capture tests and M3 checks. Missing prerequisites block qualification.

**Acceptance Criteria**
- [ ] AC-13: Repeated startup, crash, cancel, reconnect, paste, teach and repeat cycles restore service without leaked children, increasing descriptors, duplicate output or text disclosure.
