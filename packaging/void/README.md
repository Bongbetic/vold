# V.O.L.D. Void Linux Package & Host Setup

## XBPS Package Installation (`v1.1.3`)

Install from a local XBPS repository directory containing `vold-1.1.3_1.x86_64.xbps` and `x86_64-repodata`:

```sh
sudo xbps-install -R /path/to/repo -y vold
```

Installed layout:
- Binaries: `/usr/bin/{vold,voldctl,vold-asr,vold-capture-helper,vold-dashboard,vold-session}`
- Udev rule: `/usr/lib/udev/rules.d/99-vold-input.rules`
- Config & model manifests: `/usr/share/vold/config/reference.toml`, `/usr/share/vold/models/{reference-models,qwen-cuda-overlay}.toml`
- User `runit` service templates: `/usr/share/vold/sv/vold/{run,log/run}`
- Reference `keyd` / Niri configs: `/usr/share/vold/keyd/default.conf`, `/usr/share/vold/niri/vold.kdl`
- DMS / Quickshell composite plugin & standalone UI: `/usr/share/vold/ui/VoldStatusBar` (symlink into `~/.config/DankMaterialShell/plugins/voldStatusBar`)
- Docs: `/usr/share/doc/vold/README.md`

To build the `.xbps` package locally from source:

```sh
./packaging/void/build-xbps.sh
```

Environment overrides: `PKGVER`, `ARCH`, `OUT_DIR`, `CARGO_TARGET_DIR`. An `xbps-src` template is also provided at `packaging/void/xbps/template`.

## Post-Install / Manual Host Setup (`#17`)

Manual installation steps for a Void Linux (Turnstile + user `runit` + Niri) desktop:

1. **Install binaries and reference config:**
   - Install `vold` and `voldctl` onto `$PATH` (e.g. `~/.local/bin/`).
   - Copy `config/reference.toml` to `~/.config/vold/config.toml` and populate `layer_allow_namespaces` and `layer_ignore_namespaces` from your completed `OQ-05` desktop probe (`#11`).

2. **Install `udev` rule and join `input` group:**
   ```sh
   sudo install -m 0644 packaging/void/udev/99-vold-input.rules /etc/udev/rules.d/
   sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=input
   sudo usermod -aG input "$USER"
   ```
   Log out and back in for the group change to take effect.

3. **Configure `keyd` (on laptops without a physical `F13` key):**
   ```sh
   sudo install -m 0644 packaging/void/keyd/default.conf /etc/keyd/default.conf
   sudo sv restart keyd
   ```

4. **Enable the user `runit` service (Turnstile or Niri `spawn-at-startup`):**
   ```sh
   mkdir -p ~/.local/service/vold/log
   install -m 0755 packaging/void/sv/vold/run ~/.local/service/vold/run
   install -m 0755 packaging/void/sv/vold/log/run ~/.local/service/vold/log/run
   ```
   The `run` script redirects stderr to stdout (`exec 2>&1`) so `svlogd` records `vold` warnings and errors.

   `/usr/bin/vold-session` handles graphical-session startup safely for both setups:
   - **Turnstile (`runsvdir`):** When Turnstile already supervises `~/.local/service/vold`, `vold-session` detects the live supervisor, avoids spawning a second `runsv` or calling `sv -w 5 down` on exit, and runs the bounded `voldctl attach-session` retry loop.
   - **Niri `spawn-at-startup` (no Turnstile):** When `~/.local/service/vold` is not externally supervised, `vold-session` starts `runsv ~/.local/service/vold`, attaches via `voldctl attach-session`, ties its lifetime to `$NIRI_SOCKET`, and runs `sv -w 5 down` on exit.

   If upgrading from an older install, update `~/.local/service/vold/run` and `~/.config/niri/vold.kdl` from `/usr/share/vold/` so daemon stderr logging and `spawn-at-startup "vold-session"` take effect.

5. **Add the Niri config snippet:**
   Include `packaging/void/niri/vold.kdl` (which runs `spawn-at-startup "vold-session"`) in `~/.config/niri/config.kdl` and reload Niri.

6. **Verify local readiness:**
   ```sh
   voldctl doctor
   ```
   Confirm `data_control` names `ext_data_control_v1` (or `zwlr_data_control_v1`), `ptt_evdev` matches at least one device, and exit code is `0`.
