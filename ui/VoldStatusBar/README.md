# `VoldStatusBar` (DMS / Quickshell Overlay)

Approved Carbon v11 Gray 100 (`g100`) status overlay consuming `$XDG_RUNTIME_DIR/vold/events.sock` (`docs/design.md`, SRS v3.6 §§5–6).

## Standalone Launch (Quickshell `0.3.2`)

```sh
qs -p ui/VoldStatusBar
```

Environment overrides:
- `XDG_RUNTIME_DIR`: locates `$XDG_RUNTIME_DIR/vold/events.sock`
- `VOLD_REDUCED_MOTION=1`: disables slide/fade motion and replaces the 30 Hz waveform with a static level bar

## DMS Plugin Installation

Copy or symlink `ui/VoldStatusBar` into `~/.config/DankMaterialShell/plugins/vold-status-bar`.

## Properties

- Layer-shell namespace: `vold-overlay` (`WlrLayer.Overlay`, `WlrKeyboardFocus.None`, `focusable: false`, `mask: Region {}` click-through)
- Geometry: bottom-center, `24px` bottom margin, `36px` min-height, `420px` max-width, `8px 16px` padding, `12px` gap
- Reconnects automatically on socket disconnect and restores state via `state_snapshot`
- Maps every SRS §5 code via `StatusSpec.js` and reduces events deterministically via `EventReducer.js`
