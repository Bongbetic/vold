# `VoldStatusBar` (DMS `v2.2.1` Composite Plugin & Standalone UI)

Approved Carbon v11 Gray 100 (`g100`) control suite (`v1.1.0`) wired to `$XDG_RUNTIME_DIR/vold/events.sock` and `voldctl` (`docs/design.md`).

## DMS `v2.2.1` Composite Plugin (`id: "voldStatusBar"`)

Symlink or copy `ui/VoldStatusBar` into `~/.config/DankMaterialShell/plugins/voldStatusBar`:

- `daemon` (`VoldStatusBar.qml`) — click-through bottom-center `vold-overlay` (`WlrLayer.Overlay`, `WlrKeyboardFocus.None`, live 30 Hz RMS waveform, static bar under `VOLD_REDUCED_MOTION=1`)
- `widget` (`VoldBarWidget.qml`) — top-bar status pill (`V.O.L.D. · IDLE/REC/CMD/RUN/ERR`) with the derived V.O.L.D. symbol and quick-action popout (`Dictate`, `Command`, `Cancel`, `Dashboard`, `Run Doctor`, `Restart Service`)
- `dash` (`VoldDashboard.qml` / `VoldDashboardContent.qml`) — 7-tab dashboard (`Overview`, `Hotkeys & Input`, `Dictionary`, `Snippets`, `Profiles & Format`, `Audio, LLM & Paste`, `Privacy & Launcher`)
- `dashCard` (`VoldDashCard.qml`) — compact overview card
- `launcher` (`VoldLauncher.qml`, trigger `v`) — launcher quick actions, enabled snippets, and dictionary terms
- `settings` (`VoldSettings.qml`) — DMS plugin settings panel (launcher trigger + full dashboard button)

## Standalone Launch (Quickshell `0.3.2`)

```sh
qs -p /usr/share/vold/ui/VoldStatusBar/shell.qml           # Overlay only
qs -p /usr/share/vold/ui/VoldStatusBar/dashboard-shell.qml # Full 7-tab dashboard window (or run `vold-dashboard`)
qs -p /usr/share/vold/ui/VoldStatusBar/tray-shell.qml      # Overlay + clickable status pill + dashboard window
```
