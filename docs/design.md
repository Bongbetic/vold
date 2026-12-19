# UI Design Contract

Status: active

## Approved Prototype

Preview: `.bong/prototypes/vold-status-bar.html`
SHA-256: `23fd070f772fce5422984896e658952424dcf897e78206c6ebca869b1bedf6a4`
Approved: 2026-12-19 (owner explicit approval in chat for `#19` / T18)

## Design Tokens

IBM Carbon Design System v11 Gray 100 (`g100`), matching SRS v3.6 §6:

| Role | Token | Hex | Usage |
| --- | --- | --- | --- |
| Surface | `$layer-01` | `#262626` | Overlay container background |
| Border | `$border-subtle-01` | `#393939` | `1px solid`, `border-radius: 0px` |
| Primary text | `$text-primary` | `#f4f4f4` | Outcome copy (never elided) |
| Secondary text | `$text-secondary` | `#c6c6c6` | Profile/mode metadata (elides first) |
| Listening accent | `$interactive` (`Blue 50`) | `#4589ff` | `3px` left accent bar + 30 Hz RMS waveform |
| Command accent | `Purple 50` | `#a56eff` | `3px` left accent bar + terminal icon |
| Processing accent | `Cyan 40` | `#33b1ff` | `3px` left accent bar + spinner + `2px` bottom bar |
| Success | `$support-success` | `#42be65` | Outcome icon + `3px` left accent bar |
| Warning | `$support-warning` | `#f1c21b` | Outcome/notice icon + `3px` left accent bar + `Fallback` badge |
| Error | `$support-error` | `#fa4d56` | Outcome icon + `3px` left accent bar + red mic dot |

Typography:
- Primary copy: `IBM Plex Sans`, `12px` Regular/Medium (`18px` at `150%` scale, wraps up to 2 lines, never elided).
- Metadata (`profile`, chunk count, `Fallback` badge): `IBM Plex Mono`, `12px` (elides first).

## Components & Layout Patterns

- Component: `VoldStatusBar` (Wayland layer-shell `WlrLayershell.namespace: "vold-overlay"`, `WlrLayer.Overlay`, `WlrKeyboardFocus.None`, `focusable: false`, `mask: Region {}` click-through).
- Placement: bottom-center on the Niri output named in the event's `output` field (`24px` bottom margin), falling back to the first connected output if unavailable.
- Dimensions: `min-height: 36px`, `max-width: 420px`, padding `8px 16px`, gap `12px`, `3px` left accent bar, `2px` bottom indeterminate progress bar during processing, `border-radius: 0px`.
- Motion (Carbon Productive): entrance `150ms` `cubic-bezier(0.2, 0, 0.38, 0.9)`, exit `110ms` `cubic-bezier(0.2, 0, 1, 0.9)`. Under `reduced_motion = true`, slide/fade transitions are disabled and the 30 Hz waveform is replaced by a static level bar.

## Required Interactive States

All 36 SRS v3.6 §5 rows are locked verbatim in `.bong/prototypes/vold-status-bar.html` and implemented in `ui/VoldStatusBar/StatusSpec.js`:
- 3 active states: `LISTENING_PTT` / `LISTENING_TOGGLE`, `LISTENING_CMD_*`, `TRANSCRIBING` / `FORMATTING` (with ordered `chunk_progress` `Formatting k/n...`).
- 3 transient notices: `COLD_WARMUP` (`duration_ms: null`), `MAX_UTTERANCE_WARNING` (`2,000 ms`), `BUSY` (`1,500 ms`).
- 30 outcomes with exact copy, icon, accent, destination, and duration (`1,200 ms`–`4,500 ms`).
- Secondary `Fallback` badge renders strictly when `fallback_used === true`.
- `utterance_completed` independently drops every open notice for that `utterance_id`.
- `state_snapshot` restores active view on reconnect (`AT-12`).
- `sensitive: true` masks `app_id` (`null`).

## Responsive Breakpoints & Accessibility

- Non-interactive, click-through, non-focusable overlay (`WCAG 2.2 AA` contrast on `#262626` surface).
- Supports multiple monitors (`1.0x` and `1.5x`), `150%` text scaling (`420px` max width, 2-line outcome wrap with metadata eliding first), and `reduced_motion`.
- Viewport: `width=device-width, initial-scale=1` (zero external network calls).
