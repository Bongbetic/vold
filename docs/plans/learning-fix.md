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

## Revision evidence
Preserve d0e1c7fe5db572227d954594fa640a7e1c5bbcad and prior evidence before replacing the stopped attempt. Under target/recovery, learn-replay.9tpD/results records the baseline with an explicit sensitive predicate and SQLite counts. learn-replay.42Xp/results records eight of eight passing on that candidate. tmp/86-red-redo.json, tmp/86-fix-green.json, tmp/vold-86-fixture-full.log, tmp/vold-fixture-repeat.log and tmp/niri-86-super-HXfArj/enabled.kdl record earlier checks. These do not qualify the revision.

Independent review reproduced another case in two time zones. When WindowOpenedOrChanged reported is_focused=false with an otherwise permitted title marker for the current target, the parser dropped the loss of focus. Returning to the same ID allowed two fresh checks, one primary read and one unauthorized pair. Later verification cannot prove uninterrupted focus.

## Delivery and checks
One Terra Medium worker, fresh independent Astra Medium reviews. Public GitHub tracking in Bongbetic/vold and a draft PR after separate push approval. A person merges. No live configuration, shortcuts, notifications, input, audio, clipboard, daemon or database access. No installation, release, new dependencies, migration or model changes. Revert the change before delivery if any privacy check fails. The requested normal v1.2.1 release and installation are separate follow-on work outside this PR plan. No Bong release workflow.

Use offline locked Cargo, workspace-only checkout-specific targets, caches and temporary files under target/recovery or the private target/m15 tmpfs for short Unix socket paths. Check space first. Keep CARGO_INCREMENTAL=0, CARGO_PROFILE_DEV_DEBUG=0, CARGO_PROFILE_TEST_DEBUG=0 and PYTHONDONTWRITEBYTECODE=1. Use stock PIPEWIRE_CONFIG_DIR=/usr/share/pipewire for isolated native checks and the approved offline model fixtures read-only. Confirm both benchmark copies match SHA-256 04bad6b8d38348093b617ba72268619db14c945735c79e04479ff1622b9b18be on base and candidate. Retain the same host, workload and five batches of 100 samples. Report ignored hardware tests separately.

## End-to-End Verification
python3 acceptance/recovery/check.py e2e

## Readiness
```json
{
  "risk":"standard",
  "reason":"A local opt-in behavior change affects private primary selection and notification handling. Explicit privacy and latency gates are required. No release, privilege change or migration.",
  "checks":{
    "regression":{"command":"python3 acceptance/recovery/check.py regression","cases":{"adapter":["AC-1"],"workspace":["AC-1","AC-2","AC-3","AC-4"]}},
    "integration":{"command":"python3 acceptance/recovery/check.py integration","cases":{"control":["AC-3"],"models":["AC-1"],"gui":["AC-1"],"learning":["AC-1","AC-2","AC-3","AC-4"]}},
    "security":{"command":"python3 acceptance/recovery/check.py security","cases":{"privacy":["AC-1","AC-2","AC-3","AC-4"]}},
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
- Restore only crates/vold/tests/desktop_integration.rs from d0e1c7fe first. Retain all its tests and assertions. Add AC-4 there before production edits. Require genuine failing assertions for AC-1 through AC-4 on the accepted baseline. Include an unchanged-title explicit focus loss with return for AC-4 because the original baseline already invalidates every changed title. Also run the new focus tests against d0e1c7fe in an isolated copy with the same test file and separate build target. Demonstrate that the marker case itself incorrectly reads and stores there. Capture counters before asserting. Require a passing unrelated-window control.
- Only after both reproductions, restore the remaining implementation and private tests from d0e1c7fe within Touches. Keep the extended public test file frozen. Relative to d0e1c7fe limit new edits to crates/vold/src/session/niri.rs and crates/vold/tests/desktop_integration.rs. Preserve bounded fixtures, private coverage, documentation, literal Super+Alt+T and notification behavior. Use real session updates, the paste dispatch path, counted primary offers and verification, temporary SQLite, and the built CLI with a private UDS peer. Add private module coverage after red. Limit wayland.rs changes to its existing shortcut assertion.
- For AC-1 permit only removal of one explicitly noninteractive mapped layer with namespace exactly vold-overlay on the target output. Require the remaining layer list unchanged, no focused layer, no ambiguity on any output and continuous eligibility before and after. Handle event and polling paths. Do not mistake missing or unknown keyboard_interactivity for explicit None during hydration, events, polling or final queries. Preserve policy updates on every event. No global ignore list changes.
- For AC-2 permit a focused editor title changing from a known nonempty unmarked title to exactly one leading ASCII * or one trailing space followed by * and the reverse for that same base. Compare the base byte-for-byte. No general trimming, case folding, stacked markers, blank titles, control characters, other prefixes, suffixes or app-specific bypass. Require unchanged known PID, app ID, window ID, output, native Wayland identity and all other session fields for a title transition. Check both actual titles with current privacy rules, including custom regexes, before refreshing only the expected window metadata. Preserve original paste, primary offer and creation time. Apply the two narrow exceptions independently on successive updates.
- Clear irreversibly on observed focus loss or change even if it returns, close/reuse, disconnect/reattach, lock or suspend signals, output drift, sensitive title even if reverted, ineligible app, ambiguous layer, unexpected snapshot difference, new capture, disable, use or expiry. Preserve existing single-use semantics and expiry at elapsed >=60 seconds. No widening of the 150 ms operation deadline. Preserve both quiet-stream exact fresh Niri focus and layer checks before and after reading the same newer primary offer. Never read regular clipboard for learning. Do not change matching, undo, storage, focus-lock or privacy-latch policy.
- For AC-3 plain voldctl learn attempts exactly one transient local notify-send after the daemon result. Use fixed plain text only, such as “Correction saved” on confirmed success and “Correction not confirmed” otherwise. No shell, user data, response text, error details, titles, clipboard, phrase, arguments from the peer or new logs. No notification on undo or other commands. Preserve existing CLI JSON, stderr contract and exit codes. Keep notification work off the daemon. Bound the helper wait to 250 ms, kill and reap only its owned process if needed. Missing or failed notification service cannot change the result, block indefinitely or retry learning. Update the commented Super+Alt+T example, README and concise context. Validate the enabled example in a private Niri configuration and document optional notify-send and binding conflicts.

- For AC-4 compare the explicit false flag to the focused ID in the Niri cache before applying the window change. Surface loss of focus immediately through the existing session update path, before an otherwise permissible title change could preserve the candidate. Keep window metadata current, retain explicit true handling and do not infer loss from an unrelated background update. No new protocol or change to general title matching.

**Required verification**
- Use a bounded private Unix socket peer and the actual NiriSessionClient hydration and event stream, not hand-built SessionUpdate values alone. Dispatch an eligible paste and offer a new valid primary selection. Send WindowOpenedOrChanged for the cached target with is_focused=false and a permitted modified title, then restore focus to that same ID without an intervening null-focus event. Drain actual updates in order into DesktopDaemon and serve valid fresh focus and layer replies if queried. Verify the loss cannot be undone by the return or a repeated request. Exercise both marker forms and unchanged title. Require refusal, zero primary content reads and no learned rows. In a separate control send false for another ID while the target remains focused, then prove two real fresh checks, one read and a single stored pair. Bound peer waits and joins, retain replies until consumed and rule out disconnects, stale offers, timeouts or missing queries as the explanation. Repeat the new tests 20 times on the corrected candidate. Rerun all original checks, the eight-case nested replay and independent review.
- Prove successful single storage, repeat and undo for the unchanged control, disappearing overlay and both title markers. Exercise both transitions together, time just below 60 seconds and expiry at and after 60 seconds using controlled time. Verify unrelated layer changes, unknown interactivity, OnDemand, Exclusive, focus away and back, sensitive then restored title, changed app/PID, unrelated title, terminal, disabled learning, stale/changed offer and failed second verification refuse without writes. Include a custom title regex matching a dirty form. Verify no premature selection reads and no text in logs, events, history or notifications.
- Test CLI success, disabled, unavailable, malformed response and offline with a private temporary PATH notifier, isolated HOME/runtime and no live D-Bus address. Check fixed arguments, output and exit parity, missing/failing/stalled notifier, cleanup and no duplicate request. Do not reach DMS or a real notification server in tests.
- Supplement the committed regressions with the isolated synthetic Niri replay. Rebuild target/recovery/learnprobe/driver.rs against the exact checkout for baseline and candidate, each in its own target. Run /usr/bin/python3 /probe/replay.py /probe/driver inside the private workspace sandbox with read-only fixtures and a fresh writable /stage. Require static, absent, disappearing, dirty suffix and dirty prefix cases to succeed with two fresh checks, and unrelated, sensitive-return and focus-return cases to refuse. Set a test-only blacklist regex explicitly matching the synthetic sensitive title in the driver and prove it matches before claiming sensitive-return coverage. Repeat the baseline control with that setting. Verify actual overlay removal, expected event changes and private stored pair counts. Report only scenario labels and counters. Never treat a skipped or failed replay as a pass.

**Out of Scope**
- No broad title equivalence, arbitrary layer tolerance, automatic learning, continuous monitoring, QML changes or runtime setup edits. No edits to the recovery runner, plan history, installed package or active user session.

**Acceptance Criteria**
- [ ] AC-1: A genuinely eligible correction succeeds after the noninteractive overlay disappears. Ambiguous, interactive or unknown layers never gain the exception.
- [ ] AC-2: Either exact modified-title marker retains a valid candidate for the remainder of the original 60 seconds. Fresh validation, irreversible invalidation, privacy and one-use limits remain enforced.
- [ ] AC-3: Super+Alt+T invokes plain voldctl learn through the opt-in example. Success and failure give distinct fixed desktop feedback when available, with bounded failure handling and unchanged CLI semantics.
- [ ] AC-4: Explicit loss of focus on the cached target in WindowOpenedOrChanged invalidates learning even alongside a permitted title marker. Returning to the same ID permits no primary read or learned write for that paste. Unrelated unfocused window updates preserve otherwise eligible learning.
