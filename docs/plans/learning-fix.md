# Keep correction learning available after the overlay closes

Tests: python3 acceptance/recovery/check.py junit {report} {files}

## Goal
After an eligible paste, let an opted-in user correct one phrase, select the corrected passage and press Super+Alt+T within the original 60 seconds. Confirm the result without revealing content. Keep learning off by default.

## Sources
- docs/rules.md | current
- docs/SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md | current
- docs/plans/vold-recovery-learning.md | current
- README.md | current

## Architecture Review
- Reviewer: gpt-6.3-astra (medium)

## Evidence and decisions
Base f7929a2e25122fd4d4959d51e6bb893df7e5be1a. In private synthetic GTK and Niri trials, static layer state allowed six of six attempts. Removing the noninteractive vold-overlay allowed zero of three with unchanged focus. The eight-case baseline replay in target/recovery/learn-replay.Lc5D/results failed exactly disappearing_layer, dirty and dirty_prefix before either fresh verification. Five controls matched expectations. The original sensitive-return result alone does not prove a blacklist match. DesktopDaemon::on_session_update currently clears the candidate on every snapshot difference. A modified title also conflicts with the exact window stored at paste. The daemon owns continuity. The CLI owns optional desktop feedback after dispatch. No new daemon event, data model, compositor trust or screen design.

The proposed shortcut replaces the older commented example only. Preserve all earlier consent, privacy, selection and persistence requirements including REQ-PRV-01 and REQ-PRV-04. A title alone cannot prove document identity. Accept only the exact editor marker transition below and refuse arbitrary renames, tab titles and uncertain focus. Do not treat the overlay namespace as proof of safety.

## Delivery and checks
One Terra Medium worker, fresh independent Astra Medium reviews. Public GitHub tracking in Bongbetic/vold and a draft PR after separate push approval. A person merges. No live configuration, shortcuts, notifications, input, audio, clipboard, daemon or database access. No installation, release, new dependencies, migration or model changes. Revert the change before delivery if any privacy check fails. Any later rollout needs separate approval.

Use offline locked Cargo, workspace-only checkout-specific targets, caches and temporary files under target/recovery or the private target/m15 tmpfs for short Unix socket paths. Check space first. Keep CARGO_INCREMENTAL=0, CARGO_PROFILE_DEV_DEBUG=0, CARGO_PROFILE_TEST_DEBUG=0 and PYTHONDONTWRITEBYTECODE=1. Use stock PIPEWIRE_CONFIG_DIR=/usr/share/pipewire for isolated native checks and the approved offline model fixtures read-only. Confirm both benchmark copies match SHA-256 04bad6b8d38348093b617ba72268619db14c945735c79e04479ff1622b9b18be on base and candidate. Retain the same host, workload and five batches of 100 samples. Report ignored hardware tests separately.

## End-to-End Verification
python3 acceptance/recovery/check.py e2e

## Readiness
```json
{
  "risk":"standard",
  "reason":"A local opt-in behavior change affects private primary selection and notification handling. Explicit privacy and latency gates are required. No release, privilege change or migration.",
  "checks":{
    "regression":{"command":"python3 acceptance/recovery/check.py regression","cases":{"adapter":["AC-1"],"workspace":["AC-1","AC-2","AC-3"]}},
    "integration":{"command":"python3 acceptance/recovery/check.py integration","cases":{"control":["AC-3"],"models":["AC-1"],"gui":["AC-1"],"learning":["AC-1","AC-2","AC-3"]}},
    "security":{"command":"python3 acceptance/recovery/check.py security","cases":{"privacy":["AC-1","AC-2","AC-3"]}},
    "e2e":{"command":"python3 acceptance/recovery/check.py e2e","cases":{"recovery":["AC-1","AC-2"]}},
    "performance":{"command":"python3 /media/Toto/Documents/bongbetic/vold/target/recovery/bench.py","budgets":{"p95":{"direction":"max","limit":250,"unit":"ms","regression_pct":5}}}
  },
  "omit":{"release":"Draft PR only. No package, deployment or installed changes."}
}
```

## Tickets
### Ticket T1: Preserve eligible correction learning and report shortcut results
- Labels: ticket, ready-for-agent
- Blocked by: none
- Touches: literal:crates/vold/src/daemon.rs, literal:crates/vold/src/session/niri.rs, literal:crates/vold/src/session/mod.rs, literal:crates/vold/src/bin/voldctl.rs, literal:crates/vold/src/delivery/wayland.rs, literal:crates/vold/tests/desktop_integration.rs, literal:packaging/void/niri/vold.kdl, literal:README.md, literal:docs/context.md
- Method: tdd
- Verification: cargo test --offline --locked -p vold --features native-capture -- --test-threads=1
- Review depth: deep (security, data, api)

**Scope**
- Start with independent failing AC-1, AC-2 and AC-3 behavioral tests in desktop_integration.rs through public interfaces. Use real session updates, the paste dispatch path, counted primary offers and verification, temporary SQLite, and the built CLI with a private UDS peer. Add private module coverage after red. Limit wayland.rs changes to its existing shortcut assertion.
- For AC-1 permit only removal of one explicitly noninteractive mapped layer with namespace exactly vold-overlay on the target output. Require the remaining layer list unchanged, no focused layer, no ambiguity on any output and continuous eligibility before and after. Handle event and polling paths. Do not mistake missing or unknown keyboard_interactivity for explicit None during hydration, events, polling or final queries. Preserve policy updates on every event. No global ignore list changes.
- For AC-2 permit a focused editor title changing from a known nonempty unmarked title to exactly one leading ASCII * or one trailing space followed by * and the reverse for that same base. Compare the base byte-for-byte. No general trimming, case folding, stacked markers, blank titles, control characters, other prefixes, suffixes or app-specific bypass. Require unchanged known PID, app ID, window ID, output, native Wayland identity and all other session fields for a title transition. Check both actual titles with current privacy rules, including custom regexes, before refreshing only the expected window metadata. Preserve original paste, primary offer and creation time. Apply the two narrow exceptions independently on successive updates.
- Clear irreversibly on observed focus loss or change even if it returns, close/reuse, disconnect/reattach, lock or suspend signals, output drift, sensitive title even if reverted, ineligible app, ambiguous layer, unexpected snapshot difference, new capture, disable, use or expiry. Preserve existing single-use semantics and expiry at elapsed >=60 seconds. No widening of the 150 ms operation deadline. Preserve both quiet-stream exact fresh Niri focus and layer checks before and after reading the same newer primary offer. Never read regular clipboard for learning. Do not change matching, undo, storage, focus-lock or privacy-latch policy.
- For AC-3 plain voldctl learn attempts exactly one transient local notify-send after the daemon result. Use fixed plain text only, such as “Correction saved” on confirmed success and “Correction not confirmed” otherwise. No shell, user data, response text, error details, titles, clipboard, phrase, arguments from the peer or new logs. No notification on undo or other commands. Preserve existing CLI JSON, stderr contract and exit codes. Keep notification work off the daemon. Bound the helper wait to 250 ms, kill and reap only its owned process if needed. Missing or failed notification service cannot change the result, block indefinitely or retry learning. Update the commented Super+Alt+T example, README and concise context. Validate the enabled example in a private Niri configuration and document optional notify-send and binding conflicts.

**Required verification**
- Prove successful single storage, repeat and undo for the unchanged control, disappearing overlay and both title markers. Exercise both transitions together, time just below 60 seconds and expiry at and after 60 seconds using controlled time. Verify unrelated layer changes, unknown interactivity, OnDemand, Exclusive, focus away and back, sensitive then restored title, changed app/PID, unrelated title, terminal, disabled learning, stale/changed offer and failed second verification refuse without writes. Include a custom title regex matching a dirty form. Verify no premature selection reads and no text in logs, events, history or notifications.
- Test CLI success, disabled, unavailable, malformed response and offline with a private temporary PATH notifier, isolated HOME/runtime and no live D-Bus address. Check fixed arguments, output and exit parity, missing/failing/stalled notifier, cleanup and no duplicate request. Do not reach DMS or a real notification server in tests.
- Supplement the committed regressions with the isolated synthetic Niri replay. Rebuild target/recovery/learnprobe/driver.rs against the exact checkout for baseline and candidate, each in its own target. Run /usr/bin/python3 /probe/replay.py /probe/driver inside the private workspace sandbox with read-only fixtures and a fresh writable /stage. Require static, absent, disappearing, dirty suffix and dirty prefix cases to succeed with two fresh checks, and unrelated, sensitive-return and focus-return cases to refuse. Set a test-only blacklist regex explicitly matching the synthetic sensitive title in the driver and prove it matches before claiming sensitive-return coverage. Repeat the baseline control with that setting. Verify actual overlay removal, expected event changes and private stored pair counts. Report only scenario labels and counters. Never treat a skipped or failed replay as a pass.

**Out of Scope**
- No broad title equivalence, arbitrary layer tolerance, automatic learning, continuous monitoring, QML changes or runtime setup edits. No edits to the recovery runner, plan history, installed package or active user session.

**Acceptance Criteria**
- [ ] AC-1: A genuinely eligible correction succeeds after the noninteractive overlay disappears. Ambiguous, interactive or unknown layers never gain the exception.
- [ ] AC-2: Either exact modified-title marker retains a valid candidate for the remainder of the original 60 seconds. Fresh validation, irreversible invalidation, privacy and one-use limits remain enforced.
- [ ] AC-3: Super+Alt+T invokes plain voldctl learn through the opt-in example. Success and failure give distinct fixed desktop feedback when available, with bounded failure handling and unchanged CLI semantics.
