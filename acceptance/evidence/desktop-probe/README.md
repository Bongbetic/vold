# Reference Desktop Probe Evidence (`#11`, `OQ-05` / `OQ-04`)

Measured read-only on Void Linux (`niri 26.04`, `dms v2.2.0` / `Quickshell 0.3.2`, `wl-clipboard 2.3.0`, `wtype`) with zero clipboard text, window titles, or keystrokes recorded (`R4`).

## Summary of Findings

- **Wayland data-control:** `ext_data_control_v1` advertised and selected by `voldctl doctor`.
- **OQ-05 (a) — No focused window on pop-up:** **`true`**. Opening `dms:spotlight` (`launcher` / `spotlight`) and `dms:control-center` caused `niri msg -j focused-window` to return `null`.
- **OQ-05 (b) — Focused pop-up identification:** **`false`**. `niri 26.04` `LayerSurface` exposes only `namespace`, `output`, `layer`, and `keyboard_interactivity`; there is no focused-layer query or event. Per owner-approved **Q-004b**, allowlisted pop-up dictation stays disabled (`layer_allow_namespaces = []`; conditional `AT-52b/c/d/g` are not applicable).
- **OQ-05 (c) — Persistent layers (`eDP-1`):** All 5 mapped persistent layers report `keyboard_interactivity = "None"` (`dms:bar`, `tabdeck-edge`, `quickshell`, `dms:plugins:wallpaperCarousel:precache`, `cua-agent-cursor`). Per owner-approved **AS-11**, `layer_ignore_namespaces = []` (zero exclusions needed).
- **OQ-05 (d) — Layer events vs polling:** **`false`**. `niri 26.04` `EventStream` emits no layer-change events, so `layer_poll_interval_ms = 50` is enabled.
- **OQ-04 — Browser MIME inventory:** Synthetic HTML copy in Google Chrome advertised `text/plain`, `text/plain;charset=utf-8`, `UTF8_STRING`, `TEXT`, `STRING`, `text/html`, `chromium/x-internal-source-rfh-token`, and `chromium/x-source-url` — all already covered by SRS §8.5 `restorable_mimes` and `ignorable_mimes` (`chromium/x-*`) in `config/reference.toml`. Firefox is not installed on this host and was waived by owner approval.
- **AS-12:** Preserved unchanged (terminal multiline delivery is paste-only; flattens if paste is unavailable).

Signed machine-readable evidence: [evidence.json](evidence.json).
