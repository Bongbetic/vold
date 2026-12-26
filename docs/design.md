# UI Design Contract

Status: active

## Teach feedback

Show two example corrections inside one selected passage. State the eight-edit limit, unchanged context and group Undo scope. Keep notification titles useful when the desktop hides the body. Never show the actual selection or learned text.

## Desktop update approved 2026-12-26

The v1.3.0 dashboard uses the existing Carbon palette. [Overview](releases/v1.3.0/recording.png) keeps live levels, controls and recent results separate from service health. [Recovery](releases/v1.3.0/recovery.png) offers an explicit reset when retries stop. [Teach](releases/v1.3.0/teach.png) uses a fixed example and reason codes. Diagnostics omits text and selection data. Scrolling and keyboard navigation keep the same controls available in smaller windows. The images show the native components with synthetic data.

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
- During startup or recovery, replay persistent `COLD_WARMUP` for worker ID zero after the snapshot. Show it under active recording, processing and result text, with a single copy at idle. Clear it on readiness, intentional unload or failure. Show `SPEECH_PAUSED` or `CLEANUP_PAUSED` for five seconds on a worker pause.
- 30 outcomes with exact copy, icon, accent, destination, and duration (`1,200 ms`–`4,500 ms`).
- Secondary `Fallback` badge renders strictly when `fallback_used === true`.
- `utterance_completed` independently drops every open notice for that `utterance_id`.
- `state_snapshot` restores active view on reconnect (`AT-12`).
- `sensitive: true` masks `app_id` (`null`).

## Responsive Breakpoints & Accessibility

- Non-interactive, click-through, non-focusable overlay (`WCAG 2.2 AA` contrast on `#262626` surface).
- Supports multiple monitors (`1.0x` and `1.5x`), `150%` text scaling (`420px` max width, 2-line outcome wrap with metadata eliding first), and `reduced_motion`.
- Viewport: `width=device-width, initial-scale=1` (zero external network calls).

---

## v1.1 Approved Direction — Control Surfaces, Dashboard & Launcher

Status: active (owner explicit approval in chat on 2026-12-19)

- Preview: `.bong/prototypes/vold-dashboard-v1.1.html`
- Prototype SHA-256: `48aa93d62941ff72bac5745ee60484c9fbc0639a806dfe6d90ded27cfc4af782`
- Reuses all Carbon v11 Gray 100 (`g100`) tokens above (`#161616` ground, `#262626` surface, `#393939` borders, `0px` radius, `IBM Plex Sans` + `IBM Plex Mono`, `#4589ff` / `#a56eff` / `#33b1ff` / `#42be65` / `#f1c21b` / `#fa4d56` accents).
- DMS plugin compatibility: `plugin.json` ID migrates from `vold-status-bar` to camelCase `voldStatusBar` (required by DMS `v2.2.1` `plugin-schema.json` pattern `^[a-zA-Z][a-zA-Z0-9]*$`), using `"type": "composite"` across `daemon`, `widget`, `dash`, `dashCard`, `launcher`, and `settings` — while keeping standalone Quickshell (`qs -p /usr/share/vold/ui/VoldStatusBar`) and `SystemTrayItem` support for non-DMS sessions.

### v1.1 Surfaces & Layout

1. **Bar / Notification Tray Icon & Quick Popout (`VoldBarWidget`):**
   - Pill displaying live state dot + label (`VOLD · IDLE`, `REC`, `CMD`, `RUN`, `ERR`).
   - Popout (`290px`, `3px` blue left accent): online/profile readout, VRAM readout, quick actions (`Dictate`, `Command`, `Cancel`, `Dashboard`, `Run Doctor`, `Restart Service`).
2. **Active Overlay Live RMS Waveform (`VoldStatusBar`):**
   - Existing 5-bar 30 Hz RMS waveform (static level bar under `reduced_motion = true`) driven by live throttled `{"event":"audio_level","utterance_id":...,"rms":0.0..1.0}` frames emitted from `vold-capture-helper` → `vold` → `events.sock` (~20–30 Hz; scalar RMS only, zero raw audio bytes).
3. **Multi-Tab Dashboard (`VoldDashboard` — DMS Dash tab & standalone window):**
   - Responsive `210px` left nav + scrollable content + sticky footer (`Config clean` / `● Unsaved changes`, `Revert`, `Save & Restart Daemon`, atomic `0600` write to `~/.config/vold/config.toml`).
   - **Overview:** Daemon / GPU VRAM / Model pin (`39/39`) / live Audio RMS KPIs, 18-bar live input waveform monitor, 8/8 `doctor` health matrix, redacted recent utterance outcomes ring (`id`, `mode`, `outcome`, `latency_ms` — zero transcript text per `R4`).
   - **Hotkeys & Input:** `ptt_key`, `ptt_device_match`, `keyd` trigger selector with read-only generated `/etc/keyd/default.conf` snippet (+ explicit `sudo sv restart keyd` note; dashboard never writes `/etc/keyd` directly), read-only Niri binds reference, `max_utterance_sec`, `idle_unload_sec`.
   - **Dictionary:** Search/filter, Add/Remove, `case_insensitive` toggle (backed by existing `dictionary.case_insensitive` column), empty & validation error states — all mutations & reads routed through daemon IPC (no direct SQLite access from QML).
   - **Snippets:** Search/filter, Add/Remove, Enable/Disable toggle, literal multiline body preview + `multiline` badge, empty & validation error states — routed through daemon IPC.
   - **Profiles & Format:** Per-profile tabs (`code`, `prompt`, `document`, `default`) with `match_app_ids`, `title_scope_app_ids`, `match_title_regex`, and toggles (`capitalize_sentences`, `terminal_punctuation`, `allow_newlines`, `allow_snippet_newlines`, `ascii_punctuation`, `trailing_space`).
   - **Audio, LLM & Paste:** `cuda_device`, `vad_threshold` slider, ASR timeouts, `cleanup_llm.{enabled,n_ctx,temperature}` (model hashes stay locked to `~/.config/vold/models.toml`), `injection.strategy`, settle/restore/chunk delays, `max_clipboard_snapshot_bytes`, `allow_rich_clipboard_overwrite`, `terminal_app_ids`.
   - **Privacy & Launcher:** `history_enabled` (default `false`), `blacklist_app_ids`, `blacklist_title_regex`, `secret_clipboard_mimes`, `Allow dictation into DMS Launcher` toggle controlling `layer_allow_namespaces` (`dms:launcher`, `dms:spotlight`), `layer_ignore_namespaces`, `layer_poll_interval_ms`, and `ui.reduced_motion`.
4. **DMS Launcher Integration (`VoldLauncher` + Allowlisted Dictation):**
   - **Mode A (Provider):** Trigger prefix (e.g., `v `) returning actions (`Toggle Dictation`, `Command --draft`, `Command --from-clipboard`, `Cancel`, `Open Dashboard`, `Run Doctor`), enabled snippets, and dictionary terms.
   - **Mode B (Dictate into Launcher):** Targets both exact DMS `v2.2.1` launcher layer namespaces — `dms:launcher` and `dms:spotlight` — while keeping `R3` fail-closed against password-prompt layers (`polkit`, `pinentry`, `askpass`, `password`, `keyring`, `sudo`, `auth-agent`, `lock`) and any other mapped `Exclusive`/`OnDemand` layer.
5. **DMS Dash Overview Card (`VoldDashCard`):**
   - Compact `420px` max card showing live state chip, model pair, VRAM, Dictionary/Snippets entry counts, PTT key, and `Dictate` / `Command` / `Open Dashboard` buttons.

### v1.1 Required States & Accessibility

- Required states: `Idle`, `Listening` (dictate), `Command`, `Processing` (chunk progress bar), `Error`, `Loading`, `Empty` (dictionary/snippets/outcomes), `Validation Error`, `Dirty/Unsaved`, and `Reduced Motion`.
- Keyboard navigable with visible `2px solid #4589ff` focus rings; `WCAG 2.2 AA` contrast on `#161616` / `#262626`; zero external network calls; `R4` redaction enforced on every surface.
