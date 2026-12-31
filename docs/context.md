# Living Project Context

Keep this file under ~100 lines. Read before starting work; update when architecture, active focus, or decisions change; prune closed-spec clutter.

## Active Focus

- Muse-features plan (`docs/muse-features-fixes-v1.md`, tickets T1–T9) is implemented in the working tree (unreleased): Teach attempts are non-destructive with specific reason codes + next actions and retry within 60 s; candidate creation tolerates a missing primary offer at paste; `docs/watchdogs.md` is the D4 deadline table plus a stall detector; pipeline gains warm-on-press (`asr.warm_on_press`, default on: measured cold press-to-ready median 7.5s on the reference host, warm ASR VRAM 78MiB) and opt-in short-utterance Stage-2 skip (default 0 pending golden paced re-measure); live transcript is opt-in (`[live_transcript]`, default off) segment-stable display-only text via a new VAD segmenter, daemon-side partial queue (final preempts, cap 2), and a `PartialTranscript` event whose redacted form strips text. T9 continuation (2026-12-30): 200-cycle fault-injection soak passes (`acceptance/recovery/soak.py`: 180 deliveries, 20 hang recoveries, 0 leaks/disclosures); real-audio live e2e passes (`crates/vold/tests/live_transcript.rs`); AT-41 re-measured 8,376ms (accepted floor). [v1.3.5](releases/v1.3.5.md) released 2026-12-30. Still open: T7.2 golden paced re-measure, T2.3 counter data (ships in this release), DMS-host sized Quickshell check, live microphone journey.

- [v1.3.6](releases/v1.3.6.md) adds the dashboard Live Transcript toggle (Pipeline settings: enable, silence hangover, max segment) via the existing config round-trip, and fixes the live tap: the PipeWire helper now streams CHUNKs during recording (it previously sent one AUDIO blob at the end, starving the segmenter so live text could never appear). Otherwise as 1.3.5.

- [v1.3.7](releases/v1.3.7.md) fixes the live display path: the events broadcaster no longer applies logging redaction to partial transcripts sent to live subscribers, and all QML event validators accept `partial_transcript` (they previously rejected it and dropped the socket). Live text now renders in the Listening modal card.
- [v1.3.8](releases/v1.3.8.md) tunes live segment timing (owner-approved 2026-12-31 after "still isn't working" with the Listening card showing no live line): defaults `silence_hangover_ms` 700→350 and `max_segment_sec` 15→5 so segments close at natural pauses or every 5s of continuous speech; `partial_skipped_cold` is now exposed in health/doctor. Overlay rendering was verified by driving `shell.qml` with synthetic events (screenshot).
- [v1.3.9](releases/v1.3.9.md) fixes live text stalling after the first phrases: the segmenter carries sub-512-sample tails between polls (production pushes are about 341 samples; zero-padding each one degraded Silero), and the overlay clips to the newest three lines. The live tap is scrubbed on finish, cancel and fault. Owner confirmed live microphone dictation on 2026-12-31. Known limits: the open segment at key release is never shown live, and one failed partial makes the ASR worker restart.

- [v1.3.4](releases/v1.3.4.md) uses the exact unpadded Parakeet tensor width. The pinned FP16 length branch also controls internal masks. Recheck its rounding and mask coverage when changing exports. Recording limits are 5–120 seconds. Recent outcomes include per-attempt content-free timing and reason codes.

- [v1.3.3](releases/v1.3.3.md) aligns up to eight interior Teach edits in both directions. One SQLite transaction and one Undo cover a whole selection. The existing undo row owns additional rollback entries by foreign key.

- [v1.3.2](releases/v1.3.2.md) checks the full model inventory but hashes only the files each consumer loads. Worker notices use ID zero, separate from recordings, and replay after the event snapshot while warming.

- [v1.3.1](releases/v1.3.1.md) fixes GTK native paste with an explicit Control key release. XWayland delivery requires the X display, `xdotool` and a matching window class. Run `python3 acceptance/recovery/editor_paste.py` to check isolated GTK 3 and 4 paste on both paths.

- App-only [v1.3.0](releases/v1.3.0.md) adds bounded worker recovery, Niri session reattachment, correction feedback and a passive health dashboard. Model bundles remain at v1.0.0.

- Parent spec: [#1](https://github.com/Bongbetic/vold/issues/1) (CLOSED)
- Active tickets: **None — all v1 tickets (`#2`–`#21`) and parent spec `#1` are CLOSED.** `bong/spec-1` is fast-forward merged into `main` at `23b0111`.
- The dashboard reads status without invoking Doctor. Explicit resets and restarts require confirmation and a fresh health check. Distinguish the current phase, worker availability and the last attempt. Never replay discarded speech.

## Architecture Snapshot

- Opt-in learned phrase pairs live separately in private SQLite storage, apply only to eligible dictation, and support one-step transactional undo. Manual entries take precedence. The learning candidate survives only the specified overlay removal and exact dirty-title transitions; the optional Super+Alt+T shortcut reports a fixed local notification.

- Rust workspace has vold, vold-contract and vold-asr packages. Shared wire types and M1 interfaces landed in #2. SRS v3.6: [SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md](<SRS - V.O.L.D Void Oriented Linux Dictation v3.6.md>).
- M2 modules landed in `#10`, `#12`–`#16`: `session` (Niri JSON-over-UDS event cache + `evdev` PTT filter), `policy` (single-owner SRS §4.1 state machine, §8.5 defaults, irreversible latches, `REQ-PRV-04`, `REQ-INJ-05`, `AT-06i`), `delivery` (`ext`/`wlr` data-control adapter + source-ID ownership checks + chunked `wtype`/`ydotool` typing), `ipc` (`ctl.sock` / `events.sock` `0700`/`0600`, `Event::redacted`, open-notice clearing), `store` (SQLite WAL §8.4, disabled/sensitive-guarded history), `client` (`UdsControlClient` + offline-first `LocalDoctor`), `config/reference.toml`, `packaging/void/`, and `acceptance/m2/`.
- Stage 2 enforces the SRS command and per-chunk budgets in the cleanup engine. Only a token-verified chunk plan can extend the aggregate deadline. The private M1 scorer measures stop to final Stage 2 output and ordered long-chunk intervals. Incomplete observations stay absent.
- Void native PipeWire capture and Silero VAD passed synthetic fixture tests. Cleanup passed private UDS tests with a local CPU Qwen build. The pinned CUDA ASR worker, graph assignment guard and private runtime passed worker-level qualification; see [Parakeet qualification](research/2026-12-10-parakeet-v2-qualification.md).
- After the owner's reboot, Void kernel `7.3.8_1` loads NVIDIA `620.85.02`; NVML recognizes the RTX 2050 with 4096 MiB. The owner restored the previous disabled NVIDIA accounting setting after the standalone worker measurement.
- The separately approved Qwen 1.5B CUDA profile has a complete pinned overlay and a standalone placement probe; production-launch and co-residency qualification remain pending.

## Decision Log (ADRs)

- 2026-12-19: M1 CUDA reference benchmark (`#9`, `12387e6`) verified PASS (`reference_pass: true`, `status: "verified"`, private bundle `.bong/handoffs/m1-final-12387e6/evidence.json` SHA-256 `ff1fab6ac056a3133b9946799016d7f5d407bad54bd026d7e8d9e5c8f81367d4`): golden `130/130` (`raw WER 4.1%`), completion `331/331` (`100%`), `AT-33`/`AT-34c` (`450 tok`)/`AT-43a`/`AT-49` (`3,953 ms`)/`AT-22a` (`0 pkt`) PASS, VRAM `2,796.6 MB`, all warm/cold/actual_idle latencies 4x–34x under target. Owner approved `OQ-03` for the 3 CUDA/warm-ASR RSS figures (`active 4,137.2 MB`, `idle daemon 49.9 MB`, `idle tree 1,620.1 MB`). M3 refreshed live on `12387e6` (`m3_pass: true`, `5/5`) and combined `#21` release bundle verified (`release_pass: true`).
- 2026-12-19: Owner accepted `AT-41` measured Niri 26.04 / `wtype` floor (`8,128.0 ms`) under `OQ-03` / `Q-002` and approved M2 exit (`m2_pass: true`, `83/83`). Live M3 `VoldStatusBar` overlay (`Quickshell 0.3.2` + `Niri 26.04`) fixed a `parent.verticalCenter` null warning (`a6c79b9`), passed live `vold`, reconnect, and `VOLD_REDUCED_MOTION=1` runs with zero QML errors (`m3_pass: true`, `5/5`).
- 2026-12-19: Live M2 acceptance (`#18`, `acceptance/evidence/m2/`) wired `DaemonPipeline::open_native` into `vold`, fixed `wtype` keymap race (`-s 50` + nonblocking `Event::Send` pumping), clipboard self-read deadlock (`snapshot_restorable` in-memory fast path + bounded `O_NONBLOCK` poll), clean `SIGTERM`/`SIGINT` worker teardown, `AT-44` staged cancel restore, and `AT-40` single-WARN guard. `AT-07b` passed `200/200` runs with `0` fallbacks (`2,665 / 4,096 MiB` VRAM). `AT-41` honestly recorded as `fail` (`8,128 ms` vs `5,000 ms`; `1x wtype 1,000 chars = 4,483 ms` floor on Niri 26.04) pending owner `OQ-03`/`Q-002` decision.
- 2026-12-19: Stage 2 cleanup remediation (`3aaa09b`) landed (`128/130` clean, `95/130` saved Parakeet ASR, `98/130` co-resident Granite CUDA + `2,258 MiB` peak VRAM). Owner approved building agent-ready M2 code tickets (`#10`, `#12`–`#16`) now while keeping `#9` open for isolated hardware/corpus closure afterward, pausing only at human-only host/UI gates (`#11`, `#17`–`#19`).
- 2026-12-13: The owner selected Granite as the preferred ASR candidate for qualification and approved work on the remaining #9 blockers, including Stage 2. Parakeet remains the production default until a separately reviewed Granite increment and unchanged acceptance gates pass.
- 2026-12-13: Granite's isolated candidate frontend and CTC decoder are CPU-parity checked against its pinned processor; they do not select a provider or qualify its graph, runtime placement, accuracy, or latency.
- 2026-12-13: The optional `granite_candidate` worker is built only with the `granite-candidate` feature and reads its separately pinned artifacts from the private HOME candidate directory; it does not change the installed profile or default worker.
- 2026-12-13: The optional Granite worker verifies the same locked model generation with bounded parallel hashing; the default worker retains serial verification.

- 2026-12-12: The owner approved adding fruit-basket context to scored `g023` after the pinned generator produced identical audio for the original “three pears” and “three pairs.” [Unscored diagnostics](../acceptance/fixtures/golden/g023-diagnostics.json) preserve the original and contextual control. M1 accuracy requires a new integrated run against the revised corpus.

- 2026-12-11: The owner designated this Void laptop (AMD Ryzen 5 7535HS and RTX 2050) as the M1 reference and approved a temporary network-only namespace for AT-22a. Run the benchmark as the normal UID in its original user namespace. All acceptance thresholds apply.

- 2026-12-10: CUDA is the primary GPU backend. Vulkan may be an alternative build backend; SRS runtime failure behavior is preserved.
- 2026-12-10: Use Herdr with Codex roles and an enabled advisor for architecture consultation and failure escalation.
- 2026-12-10: Owner approved AS-11: ignore permanently mapped DMS bar/dock namespaces only after OQ-05 measurements, accepting the focused ignored-surface risk. Never ignore password prompts.
- 2026-12-10: Owner approved AS-12: terminal multiline delivery is paste-only, flattening line breaks if paste is unavailable, and accepted the non-bracketed-paste shell risk.

- 2026-12-10: The orchestrator consults the configured advisor for routine scope, dependency and implementation decisions and proceeds under owner delegation. Escalate consequential changes and explicit owner gates.

- 2026-12-10: The owner approved qualification of NVIDIA Parakeet TDT 0.6B English v2 at `9101a7459da6186ac917a875916081d0e1189232` for T3/#4 and T5/#6, superseding the original-generation requirement for these tickets. Checkpoint SHA-256 is `d99e39955c9d3d0350d8fb7c75e40c64a2b2eaeb003883d7c941fd2e8747b28c`. Evaluate the Sherpa FP16 export at `a6cc4e24ed264a93a17575dad416dacc4238497a`. CUDA-first behavior and all original SRS acceptance criteria apply. GPU qualification requires measured accuracy and peak VRAM on the RTX 2050. Rebooting or privileged host changes require separate approval.
- 2026-12-10: The owner approved only verified integer/boolean shape and attention-mask bookkeeping on CPU, with all learned and floating-point inference on CUDA. Reject any unverified assignment. The pinned FP16 graphs require ORT graph optimizations disabled to avoid observed corruption. The owner will reboot manually once the orchestrator has preserved work and stopped the agents.

- 2026-12-10: Run one implementer at a time. Close settled panes after preserving their handoffs and commits; start independent reviewer and advisor panes only as needed.

## Known Gotchas

- First-install durability includes new ancestor directory links. [Sync first-install directory entries](learnings/sync-first-install-directory-entries.md)
- ONNX Runtime must initialize its CUDA provider before the worker verifies its mapping. [Initialize the CUDA provider through ONNX Runtime](learnings/initialize-cuda-provider-through-ort.md)
- A duplicate descriptor can keep a test listener live after the original closes. [Shut down test listeners before asserting socket reclaim](learnings/shut-down-test-listener-before-reclaim.md)

- Check deterministic output against an independent exact oracle. [Verify deterministic output byte for byte](learnings/verify-deterministic-output-byte-for-byte.md)

<!-- One line per active gotcha, linking its lesson file: - <gotcha>: docs/learnings/<slug>.md. The detail (root cause, evidence, fix, prevention) lives in docs/learnings/, not here; link only the lessons that matter now. -->
