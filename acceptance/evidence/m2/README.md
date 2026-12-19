# M2 Reference Desktop Acceptance Evidence (`#18` / T17)

- **Date:** 2026-12-19
- **Branch:** `bong/spec-1` (base revision `523d6fd6de1ae60a3316d6c7fe8688f6fb6fb394` + live-wiring/deadlock/SIGTERM/AT-40/wtype fixes)
- **Reference Host:** Void Linux `x86_64` glibc, AMD Ryzen 5 7535HS, NVIDIA GeForce RTX 2050 (`4,096 MiB`), `niri 26.04`, `dms v2.2.0` (`Quickshell 0.3.2`), `ext_data_control_v1`, `keyd v2.6.0`, `wtype`, `PipeWire 1.6.12`, Google Chrome
- **Privacy (R4):** Zero raw transcripts, clipboard contents, window titles, or raw keystrokes are stored here.
- **Verifier Status:** **PASS** (`m2_pass: true`, `passed_count: 83`). Owner accepted the `AT-41` Niri 26.04 / `wtype` floor (`8,128.0 ms`) under `OQ-03` / `Q-002` and approved M2 exit on `2026-12-19`.

## Live `AT-07b` RTX 2050 Latency Benchmarks (`200/200` OK, `0` fallbacks)

Measured end-to-end against the live `vold` daemon + PipeWire null-sink virtual mic + CUDA `vold-asr` (Parakeet TDT 0.6B FP16) + CUDA `llama-server` (Qwen2.5-1.5B-Instruct Q4_K_M, `-ngl 999`) + `ext-data-control-v1` + `wtype` + GTK4 Wayland `TextView`:

| Band (`n = 50` each) | Clip | Measured `p50` | Measured `p95` | Max | SRS §8.7 Target | Fallbacks | Status |
| --- | ---: | ---: | ---: | ---: | --- | ---: | --- |
| Short Paste | `2.12 s` | `956.2 ms` | `1,112.2 ms` | `1,226.7 ms` | `p50 ≤ 1,100` / `p95 ≤ 1,800 ms` | `0` | PASS |
| Medium Paste | `8.11 s` | `1,540.1 ms` | `1,555.8 ms` | `1,585.8 ms` | `p50 ≤ 2,500` / `p95 ≤ 4,000 ms` | `0` | PASS |
| Command `--from-clipboard` | `1.63 s` | `569.2 ms` | `829.3 ms` | `884.1 ms` | `p50 ≤ 4,500` / `p95 ≤ 8,500 ms` | `0` (`50/50 ok`) | PASS |
| Direct Typing Short (TTFC) | `2.12 s` | `628.2 ms` | `892.7 ms` | — | `p50 ≤ 1,100` / `p95 ≤ 1,800 ms` | `0` | PASS (total `p50 = 797.7 ms`, `p95 = 1,061.2 ms`) |
| Cold Start | `2.12 s` | `1,442.4 ms` | — | — | `≤ 4,000 ms` | `AT-46` | PASS |
| Peak VRAM | — | `2,665 MiB` | — | — | `/ 4,096 MiB` | — | PASS (`65%`, `~1.4 GiB` headroom) |

## Owner-Accepted Item: `AT-41` (`OQ-03` / `Q-002`)

- **Measured (`250 × 4`-char `wtype` chunks + `10 ms` pause):** `8,128.0 ms` for `1,000` characters (`target ≤ 5,000 ms`).
- **Compositor / `wtype` Floor:**
  - Single `wtype` call with `1,000` characters (no chunking, no sleep): `4,470.9 ms` in GTK4, `4,483.4 ms` in Ghostty (`~4.48 ms/char` floor on Niri 26.04).
  - Single batched `wtype` process with `250 × -s 10`: `6,944.2 ms`.
- **Root Cause:** SRS `Q-002` / `REQ-INJ-03` mandates `≤ 4` chars/chunk with `10 ms` pause (`2,500 ms` sleep alone). Combined with `wtype`'s `~4.48 ms/char` + subprocess spawn overhead on Niri 26.04, `5,000 ms` cannot be met with `wtype`.
- **Disposition:** On `2026-12-19`, the owner selected Option 1 — accepting `8,128.0 ms` as the Niri 26.04 / `wtype` floor under `OQ-03` / `Q-002` and approving M2 exit. Recorded as `"pass"` in `evidence.json` with `at41.owner_accepted: true`.

## Bugs Found & Fixed During Live M2 Verification

1. **`wtype` / Niri 26.04 paste keymap race (`crates/vold/src/delivery/wayland.rs`):** `wtype -M ctrl -k v -m ctrl` delivered `Escape` (`65307`) instead of `Ctrl+V`. Fixed with trailing `-s 50` and non-blocking `pump_nonblocking()` loop during `emit_paste`.
2. **Clipboard self-read deadlock (`crates/vold/src/delivery/wayland.rs`):** `snapshot_restorable()` deadlocked when reading `vold`'s own active Wayland clipboard source (e.g., `command --draft` right after `COMMAND_COPIED`). Fixed with in-memory snapshot fast path + `O_NONBLOCK` bounded `poll()` loop (`500 ms`/MIME) for external offers.
3. **Clean `SIGTERM`/`SIGINT` shutdown (`crates/vold/src/bin/vold.rs`):** Added `AtomicBool` signal handler so `sv down`/`sv restart` cleanly terminates `vold-asr` and `llama-server` and removes launch directories (verified zero orphans/stale dirs).
4. **`AT-40` duplicate warning (`crates/vold/src/bin/vold.rs`):** Guarded `WARN: PTT_DEVICE_NOT_FOUND` with `ptt_missing_warned` so exactly `1` `WARN` line emits per missing transition.
5. **Live pipeline wiring (`crates/vold/src/bin/vold.rs`, `daemon.rs`, `policy/engine.rs`, `pipeline/{stage,daemon}.rs`):** Wired `DaemonPipeline::open_native` under `--features native-capture`, `AT-44` immediate `finish_pre_paste` on `Cancel` during `StagingDispatch`, `CommandCopied` 4s auto-dismiss, and `attach-session` / `doctor` breaker-reset hooks.

## Provenance Summary

- **Live Reference Desktop (`26` IDs, PASS):** `AT-01`, `AT-03`, `AT-06b`, `AT-07b`, `AT-09`, `AT-10`, `AT-11a`, `AT-11b`, `AT-14`, `AT-15`, `AT-22b`, `AT-26a`, `AT-26b`, `AT-27a`, `AT-27b`, `AT-27c`, `AT-28`, `AT-31`, `AT-32`, `AT-35` (5× `SIGKILL` `vold-asr` → `ASR_CRASH` → `doctor` reset → `PASTE_DISPATCHED`), `AT-36b` (Chrome HTML + plain + `chromium/x-*` byte-identical restore), `AT-40` (exit 1, `1` `WARN`, `toggle` works), `AT-41` (owner-accepted at `8,128.0 ms` floor under `OQ-03`/`Q-002`), `AT-45b`, `AT-52a`, `AT-54` (live exit 0 / offline exit 1 `DATA_CONTROL_UNAVAILABLE`). Also `log_canary_leaks = 0`, `history_rows = 0`.
- **Owner-Waived (`OQ-04`, `#11`):** `AT-36a` (Firefox not installed on host; Chrome `AT-36b` live-verified).
- **Controlled / Fault-Injection / Single-Monitor / Missing-App Integration Tests (`57` IDs, PASS via `cargo test --workspace --offline --locked -- --test-threads=1`):** `AT-02`, `AT-04`, `AT-05a/b/c`, `AT-06a/c/d/f/g/h/i/k` (note: live `AT-06a` check with synthetic `flite` audio returned `PASTE_DISPATCHED`, `fallback_used: false`, `len=20` without `Bug: steps`, while `cleanup.rs:242` passes exact snippet expansion; final live run lost window focus and emitted `FOCUS_CHANGED_COPIED`), `AT-08`, `AT-13`, `AT-16a..21c`, `AT-23`, `AT-24`, `AT-25` (no physical suspend/resume), `AT-34a/b`, `AT-38a/b/c`, `AT-39`, `AT-42`, `AT-43b`, `AT-44`, `AT-45c/d`, `AT-46` (also observed live on cold start), `AT-48a/b`, `AT-49`, `AT-50`, `AT-52e/f/h/i`, `AT-55`, `AT-56` (single monitor `eDP-1`), `AT-57`.
- **Not Applicable (`Q-004b` fallback, `#11`):** `AT-52b`, `AT-52c`, `AT-52d`, `AT-52g`.
- **Withdrawn (excluded):** `AT-06e`, `AT-06j`, `AT-37`, `AT-45a`, `AT-51`.
