# Void Reference Desktop Setup Evidence (`#17`, `T16`)

Redacted setup and preflight verification record for the Void Linux reference host (`niri 26.04`, `dms v2.2.0` / `Quickshell 0.3.2`, `keyd v2.6.0`, `wtype`, `runit`).

## Result

`./acceptance/m2/verify.sh --preflight` exited **`0`**:
- `preflight_pass`: `true`
- `oq05_pass`: `true`
- `data_control`: `ext_data_control_v1`
- `daemon_online`: `true`
- `runtime_perms_ok`: `true` (`~/.config/vold/config.toml` `0600`, `~/.local/share/vold/vold.db` `0600`, `$XDG_RUNTIME_DIR/vold` `0700`, `ctl.sock` `0600`, `events.sock` `0600`)
- `ptt_evdev`: `ok - 1 matching device(s)` (`/dev/input/event24`, `keyd virtual keyboard`, `0640 root:input`)
- `models`: `ok - verified` (all 39 pinned CUDA model & runtime artifacts installed offline from `~/.cache/vold-oq01/offline-source.vbtcmucy`)
- `failing_checks`: `[]`

## Notes

- **Bug fixed during `#17`:** Removed overly broad `"virtual keyboard"` entry from `DEFAULT_EXCLUDED_NAMES` in `crates/vold/src/session/ptt.rs` (it had excluded `"keyd virtual keyboard"`; `ydotool`/`ydotoold`/`vold-virtual-keyboard`/`wtype` remain excluded).
- **Niri backup & keybind overlap:** Original `~/.config/niri/config.kdl` backed up to `~/.config/niri/config.kdl.pre-vold-20261219`. `niri validate` passed with `include "vold.kdl"`. Note that `Mod+Shift+V`, `Mod+Escape` (in `dms/binds.kdl`), and `Mod+Alt+V` (in `voculinux.kdl`) overlap and can be rebound if desired.
- **Disk cleanup:** Freed ~44 GB of redundant old M1 scratch caches on `/` (`14G` → `59G` free). `~/.cache/cargo-target` (`78G`) was left untouched because unrelated stopped `grimhild` processes hold it.

Machine-readable evidence: [preflight.json](preflight.json).
