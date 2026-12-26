# `VoldStatusBar` (DMS `v2.2.1` Composite Plugin & Standalone UI)

Approved Carbon v11 Gray 100 (`g100`) control suite (`v1.3.4`) wired to `$XDG_RUNTIME_DIR/vold/events.sock` and `voldctl` (`docs/design.md`).

## DMS `v2.2.1` Composite Plugin (`id: "voldStatusBar"`)

Symlink or copy `ui/VoldStatusBar` into `~/.config/DankMaterialShell/plugins/voldStatusBar`:

- `daemon` (`VoldStatusBar.qml`) — click-through bottom-center `vold-overlay` (`WlrLayer.Overlay`, `WlrKeyboardFocus.None`, live 30 Hz RMS waveform, static bar under `VOLD_REDUCED_MOTION=1`)
- `widget` (`VoldBarWidget.qml`) — top-bar status pill (`V.O.L.D. · IDLE/WARMING/REC/CMD/RUN/ERR`) with the derived V.O.L.D. symbol and quick-action popout (`Dictate`, `Command`, `Cancel`, `Stop & send`, `Dashboard`)
- `dash` (`VoldDashboard.qml` / `VoldDashboardContent.qml`) — 9-tab dashboard (`Overview`, `Teach`, `Diagnostics`, `Hotkeys & Input`, `Dictionary`, `Snippets`, `Profiles & Format`, `Audio, LLM & Paste`, `Privacy & Launcher`)
- `dashCard` (`VoldDashCard.qml`) — compact overview card
- `launcher` (`VoldLauncher.qml`, trigger `v`) — launcher quick actions, enabled snippets, and dictionary terms
- `settings` (`VoldSettings.qml`) — DMS plugin settings panel (launcher trigger + full dashboard button)

## Standalone Launch (Quickshell `0.3.2`)

```sh
qs -p /usr/share/vold/ui/VoldStatusBar/shell.qml           # Overlay only
qs -p /usr/share/vold/ui/VoldStatusBar/dashboard-shell.qml # Full 9-tab dashboard window (or run `vold-dashboard`)
qs -p /usr/share/vold/ui/VoldStatusBar/tray-shell.qml      # Overlay + clickable status pill + dashboard window
```

## Recovery and corrections

Opening the dashboard reads status without resetting crash protection. Overview separates a live recording from the last result. Use Diagnostics to inspect the failing stage and worker state. Confirm a reset or service restart only when idle. Wait for the verification result before dictating again.

Teach shows whether learning is enabled, the last attempt and one-step Undo. With learning enabled, correct up to eight separate phrases in the original editor, keeping unchanged words around and between them, select the entire corrected paste and use the configured Teach shortcut within 60 seconds. The optional Niri binding is Super+Alt+T. Opening the dashboard changes focus, so check Teach after using the shortcut. Undo restores the entire last Teach in one step. The dashboard never needs the selected text.
