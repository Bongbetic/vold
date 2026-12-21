# Release V.O.L.D. v1.2.0 for Void Linux and upgrade the reference laptop

Tests: python3 acceptance/recovery/check.py junit {report} {files}

## Goal
Publish one verified x86_64 glibc XBPS release with notes in Bongbetic/vold and upgrade this laptop using the same bytes. Preserve local models, user data, shortcuts and privacy. Keep learning opt-in.

## Sources
- docs/plans/vold-recovery-learning.md | current
- docs/rules.md | current
- docs/SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md | current
- packaging/void/README.md | current
- README.md | current

## Approval boundaries
Start after a person merges the qualified recovery PR from bong/spec-7 (reviewed head 04a8ae58). Check tree equivalence and resolve drift before accepting this separate plan. The owner approves the exact plan, minor version for new functionality, timings and operational sequence. The owner selected Terra Medium for implementation. Astra Medium coordinates and a fresh Astra Medium reviews independently in a separate copy. No parallel workers. No runtime changes, redesign, model upgrades, new dependencies or spending. Retain private evidence and run offline with temporary files, caches and isolated build outputs under the existing workspace target/recovery. Verify free space before builds.

A person merges the release changes. Bind release to the exact qualified commit on main. If history changes, requalify the actual commit before tagging. Verify origin is GitHub Bongbetic/vold before writes. Obtain separate authority for credentials and external actions, each controller step and rollback. The designated operator performs privileged work. Inspect existing tags, releases and pending receipts before each mutation. Never overwrite a tag or repeat an uncertain operation.

## Qualification environment
Before invoking any controller gate or worker check, export the following environment in its parent process. Verify that every checkout inherits it. Create private directories as needed and verify dependencies are available offline. Reject unexpected cache paths or insufficient space.

```sh
R=/media/Toto/Documents/bongbetic/vold/target/recovery
export TMPDIR="$R/tmp" TMP="$R/tmp" TEMP="$R/tmp" XDG_CACHE_HOME="$R/cache" CARGO_HOME="$R/cargo"
export CARGO_TARGET_DIR=target/release-check CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 PYTHONDONTWRITEBYTECODE=1 RUSTC_WRAPPER=""
```

Place clean checkouts under TMPDIR so the relative Cargo target is unique to each checkout. For checkouts outside that tree set an absolute unique target under R instead. The recovery runner’s explicit --target-dir uses R and the first 16 hex digits of the checkout path SHA-256. For each release build set fresh absolute CARGO_TARGET_DIR and OUT_DIR under R and return only the final tar to the checkout. Preserve the controller’s existing record location. Before performance testing, verify both the external bench.py and acceptance/recovery/bench.py on the base and candidate match SHA-256 04bad6b8d38348093b617ba72268619db14c945735c79e04479ff1622b9b18be. Use the same host and workload for both, at least three independent samples each. Stop on drift.

## Proposed release notes
V.O.L.D. v1.2.0 keeps status and cancel responsive while workers recover. The dashboard, bar, tray and overlay reconnect after daemon restarts. Temporary model startup and inference failures can recover without restarting your desktop.

Learning starts off. To opt in, set `enabled = true` under `[learning]` in your configuration and restart V.O.L.D. After a push-to-talk or toggle dictation pastes into an eligible window, correct one phrase with unique unchanged words on both sides. Keep that window focused, select the entire corrected passage and invoke `voldctl learn` before 60 seconds have elapsed since the paste. An optional Mod+Alt+L binding lets you do this without switching windows. Learning requires a new primary selection. Ambiguous edits, terminals and sensitive windows are excluded.

Each side of the correction can contain up to eight words and 128 bytes. Up to 1,024 pairs stay in your private local database. Manual entries take priority. Use `voldctl learn --undo` for one-step undo. No passive training.

Upgrade the app only. Keep your existing models and configuration. Download vold-1.2.0_1.x86_64.xbps, x86_64-repodata and SHA256SUMS together, verify with sha256sum -c SHA256SUMS and follow the Void upgrade and backup instructions. The optional shortcut requires a free binding. Disabling learning leaves stored pairs intact.

## Operator runbook
1. Stage the frozen bundle and verify SHA-256, metadata, file inventory, permissions and dependencies in an isolated Void desktop. Validate Niri configuration, check active bindings for conflicts, run voldctl doctor and status, then test toggle, cancel, reconnect and synthetic dictation. Prove default refusal. In the disposable profile alone opt in, bind Mod+Alt+L to voldctl learn, teach a synthetic correction, repeat, undo and repeat again. Confirm sensitive refusal. Require native reference-host evidence for recovery and clean shutdown. Preserve live models read-only.
2. Rehearse a full upgrade from the verified target/recovery/rollback-113 repository on synthetic state. Restore 1.1.3_1 with the Void downgrade tool and its matching consistent database and config. Verify SQLite integrity, dictionary, history policy, service, UI and dictation. Redeploy and repeat smoke. Missing tools, unsafe downgrade or partial restore block progress.
3. Set REPO to the absolute verified bundle extraction directory. Run `xbps-install -n -i -R "$REPO" vold-1.2.0_1` and require exactly the local upgrade from vold-1.1.3_1 to vold-1.2.0_1 with no other package change. Record prior service state and verify binary, launcher and plugin paths. Quiesce only V.O.L.D. when idle. Take an owner-only SQLite online backup including WAL state, check integrity on a private restore and preserve config, Niri snippet and service files. Install only vold via `xbps-install -i -R "$REPO" vold-1.2.0_1` with operator privilege. Restore supervision and session attachment. Require `xbps-query -p pkgver vold` to return vold-1.2.0_1 and `xbps-pkgdb --checks files vold` to pass. Compare `xbps-query -f vold` and SHA-256 of every installed regular payload file against the frozen package. Confirm the active plugin resolves to the packaged UI. Get the daemon PID from `sv status "$HOME/.local/service/vold"`, verify `test "/proc/$pid/exe" -ef /usr/bin/vold`, and check live ASR and capture children against their packaged binaries while active. Reject stale executables and duplicate daemons. Run `/usr/bin/voldctl doctor`, `/usr/bin/voldctl status` and the smoke checks. Keep the custom session launcher. Never run the full setup script. Any live shortcut edit or opt-in needs explicit consent and Niri validation. Complete the full 15-minute observation in step 5 before approving publication.
4. After the full healthy 15-minute canary and explicit publication approval, tag the qualified main commit v1.2.0. Create a draft GitHub release with reviewed notes and the three frozen files. Verify tag target, asset names, sizes and downloaded hashes before publishing. Verify published metadata and bytes again. No model uploads.
5. Observe the local session for 15 minutes before publication and another 15 minutes afterward including three successful dictations, cancel and reconnect. Inspect only redacted health counters, timings and error codes. Require zero failed checks, hangs, duplicates, wrong replacements, leaked workers or privacy violations. Route any failure directly to the owner and halt. No continuous monitoring claim.
6. On separately approved rollback, preserve post-upgrade state privately, stop only V.O.L.D., restore the rehearsed package and compatible backup with stale WAL sidecars isolated, then repeat version, integrity, doctor and smoke checks. Retain newer data for owner reconciliation. Report any published issue to the owner for a separate release correction decision.

## End-to-End Verification
python3 acceptance/recovery/check.py e2e

## Architecture Review
- Reviewer: GPT-6.3 Astra Medium

## Readiness
```json
{
  "risk": "critical",
  "reason": "A privileged desktop upgrade touches a service with private SQLite state and publishes downloadable binaries.",
  "checks": {
    "regression": {"command":"python3 acceptance/release/package.py regression","cases":{"adapter":["AC-3"],"workspace":["AC-3"],"package":["AC-1","AC-2","AC-4","AC-5","AC-6"]}},
    "integration": {"command":"python3 acceptance/recovery/check.py integration","cases":{"control":["AC-3"],"models":["AC-3"],"gui":["AC-3"],"learning":["AC-3"]}},
    "security": {"command":"python3 acceptance/recovery/check.py security","cases":{"privacy":["AC-3"]}},
    "e2e": {"command":"python3 acceptance/recovery/check.py e2e","cases":{"recovery":["AC-3"]}},
    "performance": {"command":"python3 /media/Toto/Documents/bongbetic/vold/target/recovery/bench.py","budgets":{"p95":{"direction":"max","limit":250,"unit":"ms","regression_pct":5}}},
    "release": {
      "command":"python3 acceptance/release/package.py build",
      "artifact":"dist/vold-1.2.0-x86_64.tar",
      "operations":{
        "owner":"The owner approves and appoints the Void and GitHub operator.",
        "previous":"vold-1.1.3_1 from verified target/recovery/rollback-113",
        "configuration":"Runbook 1 and 3 preserve existing settings, custom Niri startup and default-off learning.",
        "dependencies":"Verify Void glibc x86_64, CUDA and local models, PipeWire, Niri, DMS, user runit and XBPS dependencies.",
        "migration":"Exercise first open on synthetic prior SQLite state and preserve pre-upgrade DB with WAL changes.",
        "recovery":"Follow runbook 2 and 6 for compatible restore and service checks.",
        "rollback_trigger":"Stop on any failed check, hang, leak, incorrect delivery or privacy incident.",
        "alerts":"Operator immediately reports redacted failure to the owner.",
        "privacy":"Owner-only backups. No audio, text, keystrokes, private data or credentials in reports.",
        "maintenance":"The owner reviews at the end of the observation window and before every later upgrade.",
        "backups":"Runbook 2 and 3 require a restore drill and verified private backup per upgrade.",
        "incident":"Halt, preserve sanitized evidence and obtain the owner’s recovery decision.",
        "slo":"Zero failures over the runbook smoke checks and both 15-minute windows."
      },
      "steps":{
        "staging":"Runbook 1, isolated Void session and optional binding smoke.",
        "rehearse":"Runbook 2, downgrade, verify restored data and redeploy.",
        "canary":"Runbook 3, upgrade only the reference laptop after backup and observe for 15 minutes before promotion.",
        "promote":"Runbook 4, publish reviewed GitHub release and verify all bytes.",
        "verify":"Runbook 5, verify health, redacted diagnostics, alert route and user journeys.",
        "monitor":"Runbook 5, measure failures over 15 minutes and confirm maintenance owner.",
        "rollback":"Runbook 6, restore known-good package and data under separate approval."
      },
      "signals":{"failures":{"unit":"count","direction":"max","limit":0}}
    }
  },
  "omit":{}
}
```

## Tickets
### Ticket T1: Qualify a reproducible app-only XBPS release
- Labels: ticket, ready-for-agent
- Blocked by: none
- Touches: literal:README.md, literal:docs/context.md, literal:docs/releases/v1.2.0.md, literal:packaging/void/README.md, literal:packaging/void/build-xbps.sh, literal:packaging/void/xbps/template, literal:scripts/setup-vold.sh, literal:ui/VoldStatusBar/plugin.json, literal:ui/VoldStatusBar/VoldDashboardContent.qml, literal:acceptance/release/package.py, literal:acceptance/release/test_package.py
- Method: tdd
- Verification: python3 -m unittest discover -s acceptance/release
- Review depth: deep (security, data)

**Scope**
- Test the current version mismatch and build gaps first. Align app metadata and upgrade docs, keep Cargo crate versions and v1.0.0 model links unchanged. Leave the separate xbps-src source checksum explicitly unqualified. Update release notes and context without claiming publication.
- Use the existing locked offline builder in fresh private output directories. The controller runs the release command twice in separate clean checkouts and rejects a digest mismatch. Build once per invocation. Make the package, index and manifest deterministic. Produce one deterministic tar containing exactly those three files. Verify real XBPS metadata and file inventory and reject unexpected files or corrupt bytes. Preserve existing release verification.
- Wrap the existing regression command and package tests. Emit exact complete JSON only after validated real results. Reject empty, failed, missing, extra or skipped cases and propagate timeouts. Run all six gates and obtain independent review. No host mutation or external action in checks.

**Out of Scope**
- Exclude model bundles, runtime changes, live deployment, credential use, tag creation and publication from worker implementation.

**Acceptance Criteria**
- [ ] AC-1: Release surfaces agree on v1.2.0 and revision 1, retain existing model URLs, document opt-in, undo, backup and upgrade, and offer the three correct app assets.
- [ ] AC-2: Two clean builds yield identical complete bundle bytes with the expected native binaries, UI and reference files, correct checksums and no models, user data or private evidence. Corrupt or incomplete output is refused.
- [ ] AC-3: The new regression adapter proves complete workspace and package results and fails closed on missing or failed evidence. Existing recovery, GUI, privacy, learning, 100-cycle journey and status latency gates remain required.

### Ticket T2: Reject hidden archive data and stop owned regression descendants
- Labels: ticket, ready-for-agent
- Blocked by: T1
- Touches: literal:acceptance/release/package.py, literal:acceptance/release/test_package.py
- Method: tdd
- Verification: python3 -m unittest discover -s acceptance/release
- Review depth: deep (security, data)

**Scope**
- Keep the reviewed T1 work at 3f36121d. Add only the two final-review regressions below. Demonstrate both failures against that implementation before fixing them. Preserve all original criteria, checks, limits and release boundaries.
- Exercise the real package and repository index separately. Append a second archive after the first end marker, recompress and refresh all affected metadata and checksums so failure depends on the trailing bytes. Verify complete tar termination after the last parsed member and permit legitimate zero padding.
- Use a short test timeout and the actual recovery gate_command with a synchronized synthetic child in a new session. Use a second subtest with a nested session inheriting the outer output pipes. Bound the fixture itself even on failure. In both cases prove termination and reaping before return and verify a separately launched unrelated process survives. Bound cleanup under one deadline, including successive adoptions and pipe handling. Use exact ownership, such as an isolated per-invocation Linux child subreaper, and avoid stale PID signals. Preserve timeout propagation and successful output.

**Out of Scope**
- No changes to the recovery runner, other suites, host configuration, release assets, runtime, dependencies or rollout steps. Never target processes by name, user or global group.

**Acceptance Criteria**
- [ ] AC-4: Validation rejects non-padding bytes after the end of either decompressed XBPS archive even with refreshed metadata and checksums. Valid padded archives still pass.
- [ ] AC-5: On timeout the release runner stops and reaps its own descendants across nested sessions within bounded cleanup time, leaves unrelated processes running and propagates timeout without success output.

### Ticket T3: Reap exited descendants while the supervised command is running
- Labels: ticket, ready-for-agent
- Blocked by: T2
- Touches: literal:acceptance/release/package.py, literal:acceptance/release/test_package.py
- Method: tdd
- Verification: python3 -m unittest discover -s acceptance/release
- Review depth: deep (security, data)

**Scope**
- Preserve T1 and T2 at 8a9a7756. Reproduce the regression first. Run the existing test_python_timeout_stops_only_the_selected_process_group and test_stalled_rust_selection_stops_cargo_and_test_child cases through the actual release supervisor with their existing assertions intact and require both to run and pass. Keep the fixture bounded and isolated.
- Reap adopted children promptly throughout supervised execution, including while the direct command is alive. Retain the direct command status, complete output, existing deadlines, exact ownership and bounded timeout cleanup. Verify a failing direct command cannot be masked by a successful descendant and a successful command retains delayed output. Run the complete release regression on the assembled result.

**Out of Scope**
- No changes to recovery, other suites, timeouts, checks, runtime, dependencies, release assets, host configuration or rollout.

**Acceptance Criteria**
- [ ] AC-6: Both existing Python and Rust recovery timeout cases pass under the release supervisor. Exited adopted descendants are reaped while the direct command is still running. Its exit status and output remain authoritative.
