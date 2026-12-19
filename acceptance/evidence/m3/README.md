# M3 `VoldStatusBar` Live Overlay Evidence (`#21` M3 Gate)

- **Date:** 2026-12-19
- **Tested Revision:** `12387e6920987f1f3e377d6eb2778d3aefaabc89` (`bong/spec-1`)
- **Approved Prototype SHA-256:** `23fd070f772fce5422984896e658952424dcf897e78206c6ebca869b1bedf6a4` (matches `docs/design.md`)
- **Reference Host:** Void Linux `x86_64` glibc, `niri 26.04`, `dms v2.2.0` (`Quickshell 0.3.2`), physical output `eDP-1` (`1920x1080 @ 1.0x`)
- **Privacy (R4):** Zero raw transcripts, clipboard contents, window titles, or raw keystrokes recorded.
- **Verifier Status:** **PASS** (`./acceptance/m3/verify.sh --verify-evidence` → `m3_pass: true`, `passed_count: 5`).

## Live `Quickshell 0.3.2` + `Niri 26.04` Execution

1. **Run A (Live `vold` daemon `/run/user/1000/vold/events.sock`):**
   - `voldctl toggle` mapped `vold-overlay` on `eDP-1` (`layer: "Overlay"`, `keyboard_interactivity: "None"`, `mask: Region {}` click-through).
   - Keyboard focus stayed on the original window (`focus_unchanged: true`).
   - Zero QML runtime errors.
2. **Run B — Normal Motion (Isolated Replay Socket + Disconnect/Reconnect):**
   - Connected, received `state_snapshot` (`LISTENING_PTT`), dropped connection, automatically reconnected (`connections: 2`, `reconnected: true`), replayed all 36 SRS §5 fixture rows (`30` outcomes + `3` transients + `3` active states).
   - Mapped `vold-overlay` (`layer: "Overlay"`, `keyboard_interactivity: "None"`, `focus_unchanged: true`).
   - Caught & fixed a real `Quickshell 0.3.2` warning in `ui/VoldStatusBar/VoldStatusBar.qml:196` (`parent.verticalCenter` null inside `Row`/`Repeater` → `waveformRow` `y: (waveformRow.height - height) / 2`). Re-verified with **zero QML errors/warnings**.
3. **Run B — Reduced Motion (`VOLD_REDUCED_MOTION=1` + Disconnect/Reconnect):**
   - Same reconnect + full 36-row replay; `vold-overlay` mapped cleanly (`layer: "Overlay"`, `keyboard_interactivity: "None"`, `focus_unchanged: true`, zero QML errors).

## Deterministic Replay & Provenance

- `./acceptance/m3/verify.sh --replay`: `{"ok": true, "outcomes": 30, "transients": 3, "warmupClearedByComplete": true}`
- `./acceptance/m3/verify.sh --self-test`: `5/5` passed (`AT-12` reconnect + `sensitive` masking, `AT-29` `Formatting 1/3..3/3`, `AT-30` all 30 outcomes + durations + accents + `Fallback` badge, `AT-47` independent `COLD_WARMUP` clear, `AT-53` cross-monitor `DP-1` routing).
- **Single-Monitor Note:** Host has one physical monitor (`eDP-1`, `1.0x`); dual-monitor `1.0x`/`1.5x` and `DP-1` routing (`AT-12` / `AT-53`) are verified via `EventReducer.js` replay fixtures alongside live `Quickshell 0.3.2` + `Niri 26.04` execution.
- **Release Gate Status:** Combined `#21` release bundle verified at [`../release/evidence.json`](../release/evidence.json) (`release_pass: true`).
