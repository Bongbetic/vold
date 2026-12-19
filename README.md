<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/wordmark-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/wordmark-light.png" />
    <img alt="Bongbetic" src="assets/wordmark-light.png" width="300" />
  </picture>
  <br />
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/vold-symbol.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/vold-symbol-light.svg" />
    <img alt="V.O.L.D. symbol" src="assets/vold-symbol-light.svg" width="88" />
  </picture>
  <h1><code>V.O.L.D.</code> — Void Oriented Linux Dictation</h1>
  <p>Offline-first, CUDA-accelerated English voice dictation, cleanup, and command daemon for <strong>Void Linux</strong> (<code>x86_64</code>, Niri, PipeWire, user <code>runit</code>).</p>
</div>

**[V.O.L.D. v1.1.2](https://github.com/Bongbetic/vold/releases/tag/v1.1.2)** · Built by [Bongbetic](https://github.com/Bongbetic)

- **Zero runtime network calls:** all speech recognition (Parakeet TDT 0.6B v2 FP16), VAD (Silero v5.1.2), and LLM cleanup/command formatting (Qwen2.5-1.5B-Instruct Q4_K_M) execute locally.
- **Privacy-first:** enforces focus lock, privacy latches (blacklisted apps/titles, secret clipboard MIME hints), private `0700`/`0600` directories and sockets, and never logs raw transcripts or keystrokes.
- **Void-native packaging:** ships an `.xbps` package, `udev` rule, `keyd` config, user `runit` service templates, Niri snippet, and Carbon `VoldStatusBar` Quickshell/DMS overlay.

## Prerequisites

- **OS:** Void Linux `x86_64` (glibc)
- **Compositor:** Niri (or Wayland compositor exposing `ext_data_control_v1` / `zwlr_data_control_v1`)
- **Audio:** PipeWire + WirePlumber
- **GPU:** NVIDIA CUDA-capable GPU (verified on RTX 2050, 4 GiB VRAM) with compatible proprietary driver
- **Packages:** `wtype`, `keyd` (if your keyboard lacks a physical `F13` key), optional `quickshell` / DankMaterialShell (for the status overlay)

---

## 1. Install the Void Linux Package (`v1.1.2`)

Download `vold-1.1.2_1.x86_64.xbps`, `x86_64-repodata`, and `SHA256SUMS` from the [`v1.1.2` GitHub Release](https://github.com/Bongbetic/vold/releases/tag/v1.1.2), verify checksums, and install via `xbps-install`:

```sh
sha256sum -c SHA256SUMS
sudo xbps-install -R "$PWD" -y vold
```

Installed layout:
- Binaries: `/usr/bin/{vold,voldctl,vold-asr,vold-capture-helper,vold-dashboard}`
- Udev rule: `/usr/lib/udev/rules.d/99-vold-input.rules`
- Reference config & model manifests: `/usr/share/vold/config/reference.toml`, `/usr/share/vold/models/{reference-models,qwen-cuda-overlay}.toml`
- User `runit` templates: `/usr/share/vold/sv/vold/{run,log/run}`
- Reference `keyd` / Niri configs: `/usr/share/vold/keyd/default.conf`, `/usr/share/vold/niri/vold.kdl`
- DMS / Quickshell composite plugin & standalone UI: `/usr/share/vold/ui/VoldStatusBar`

To build the `.xbps` package locally from source:

```sh
./packaging/void/build-xbps.sh
```

See [packaging/void/README.md](packaging/void/README.md) and [packaging/void/xbps/template](packaging/void/xbps/template) for build overrides and `xbps-src` details.

---

## 2. Install Required Models & CUDA Runtimes (`39` pinned files, ~5.9 GB)

Because V.O.L.D. stores models per-user under `~/.local/share/vold/models/` with private `0700`/`0600` permissions, model weights and CUDA runtime libraries are distributed separately from the 3.2 MiB `.xbps` package.

### Option A — From GitHub Release `v1.0.0` Bundles (Recommended)

Download the 4 model/runtime bundles and `MODELS-SHA256SUMS` from the [`v1.0.0` GitHub Release](https://github.com/Bongbetic/vold/releases/tag/v1.0.0):

- `vold-models-asr-vad-v1.0.0.tar.zst` (Parakeet TDT 0.6B v2 FP16 + Silero VAD v5.1.2)
- `vold-models-llm-cuda-v1.0.0.tar.zst` (Qwen2.5-1.5B-Instruct Q4_K_M + CUDA `llama-server` + CUDA 13 libs)
- `vold-runtime-ort-cuda12-v1.0.0.tar.zst` (ONNX Runtime 1.22.0 CUDA + CUDA 12.8 libs)
- `vold-runtime-cudnn9-v1.0.0.tar.zst` (cuDNN 9.8.0.87 runtime libs)
- `MODELS-SHA256SUMS`

Verify, extract into a temporary staging directory, and install with `voldctl`:

```sh
sha256sum -c MODELS-SHA256SUMS
STAGE="$(mktemp -d)"
for f in vold-models-*.tar.zst vold-runtime-*.tar.zst; do
    tar --zstd -xf "$f" -C "$STAGE"
done
voldctl models install --cuda-qwen-1.5b --from-dir "$STAGE"
voldctl models verify
rm -rf "$STAGE"
```

`voldctl models install --cuda-qwen-1.5b` writes the pinned manifest to `~/.config/vold/models.toml` and atomically installs all 39 SHA-256-verified artifacts into `~/.local/share/vold/models/` (`0700` directory, `0700` `llama-server`, `0600` weights and shared libraries).

### Option B — From Upstream Primary Sources

Print the exact embedded SHA-256 manifest at any time with:

```sh
voldctl models manifest --cuda-qwen-1.5b
```

| Component | Files | Upstream Source | Pinned Revision / Version | License |
| --- | --- | --- | --- | --- |
| Parakeet TDT 0.6B v2 FP16 | `encoder.fp16.onnx`, `decoder.fp16.onnx`, `joiner.fp16.onnx`, `tokens.txt` | `csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-fp16` (exported from `nvidia/parakeet-tdt-0.6b-v2` `9101a7459da6186ac917a875916081d0e1189232`) | `a6cc4e24ed264a93a17575dad416dacc4238497a` | CC-BY-4.0 |
| Silero VAD v5.1.2 | `silero_vad-v5.1.2.onnx` | `snakers4/silero-vad` | `6478567951ae5c9979ad7b234185b5515f4be7a1` | MIT |
| Qwen2.5-1.5B-Instruct Q4_K_M | `qwen2.5-1.5b-instruct-q4_k_m.gguf` | `Qwen/Qwen2.5-1.5B-Instruct-GGUF` | `dd26da440ef0330c47919d1ecae0966d24022222` | Apache-2.0 |
| `llama-server` & libs | `llama-server`, `libllama*.so*`, `libggml*.so*`, `libmtmd.so.0` | `ggml-org/llama.cpp` (CUDA `13.2.51`, `sm_86`) | `e2d2c0d6aa9b996d5d3a3c1d5e24c8c19728bb3d` | MIT |
| ONNX Runtime 1.22.0 CUDA | `libonnxruntime.so.1.22.0`, `libonnxruntime_providers_{cuda,shared}.so` | `microsoft/onnxruntime` | `f217402897f40ebba457e2421bc0a4702771968e` | MIT |
| CUDA 12.8 / cuDNN 9.8 runtime libs | `libcudart.so.12`, `libcublas*.so.12`, `libcufft.so.11`, `libcurand.so.10`, `libnvJitLink.so.12`, `libnvrtc*.so.12*`, `libcudnn*.so.9` | PyPI NVIDIA wheels (`nvidia-cuda-runtime-cu12==12.8.90`, `nvidia-cublas-cu12==12.8.4.1`, `nvidia-cufft-cu12==11.3.3.83`, `nvidia-cudnn-cu12==9.8.0.87`, `nvidia-nvjitlink-cu12==12.8.93`, `nvidia-curand-cu12==10.3.9.90`, `nvidia-cuda-nvrtc-cu12==12.8.93`) | exact wheel versions | NVIDIA EULA |
| CUDA 13.2.51 / cuBLAS 13.3 runtime libs | `libcudart.so.13`, `libcublas.so.13`, `libcublasLt.so.13` | NVIDIA CUDA Toolkit / cuBLAS | `13.2.51` / `13.3.0.5` | NVIDIA EULA |

Place all 39 exact files in one directory and run `voldctl models install --cuda-qwen-1.5b --from-dir <dir>` followed by `voldctl models verify`. Full manifest definitions live in [models/reference-models.toml](models/reference-models.toml) and [models/qwen-cuda-overlay.toml](models/qwen-cuda-overlay.toml).

---

## 3. Configure V.O.L.D. on Void Linux

1. **Create user config (private permissions):**
   ```sh
   install -d -m 0700 ~/.config/vold
   install -m 0600 /usr/share/vold/config/reference.toml ~/.config/vold/config.toml
   ```
   Key sections in `~/.config/vold/config.toml`:
   - `[general]` — push-to-talk key (`KEY_F13`), device match (`keyd virtual keyboard`), `max_utterance_sec`, `idle_unload_sec`, `history_enabled`
   - `[hardware]` — `cuda_device` index (`"0"`)
   - `[privacy]` — `blacklist_app_ids`, `blacklist_title_regex`, `secret_clipboard_mimes`, `layer_allow_namespaces`, `layer_ignore_namespaces`, `layer_poll_interval_ms`
   - `[injection]` — `clipboard_paste` / typing timing, clipboard MIME handling, `terminal_app_ids`
   - `[profiles.*]` — per-app formatting profiles (`code`, `prompt`, `document`, `default`)

   > **Note:** At runtime, the verified CUDA Qwen2.5-1.5B profile is selected and verified from `~/.config/vold/models.toml` (installed by `voldctl models install --cuda-qwen-1.5b`).

2. **Grant `evdev` read access for push-to-talk:**
   The XBPS package installs `/usr/lib/udev/rules.d/99-vold-input.rules`. Reload udev and join the `input` group (log out and back in after adding the group):
   ```sh
   sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=input
   sudo usermod -aG input "$USER"
   ```

3. **Configure `keyd` (if you lack a dedicated `F13` key):**
   ```sh
   sudo install -m 0644 /usr/share/vold/keyd/default.conf /etc/keyd/default.conf
   sudo sv restart keyd
   ```

4. **Enable the user `runit` service (via Turnstile):**
   ```sh
   install -d -m 0700 ~/.local/service/vold/log
   install -m 0755 /usr/share/vold/sv/vold/run ~/.local/service/vold/run
   install -m 0755 /usr/share/vold/sv/vold/log/run ~/.local/service/vold/log/run
   ```

5. **Integrate with Niri:**
   ```sh
   install -m 0644 /usr/share/vold/niri/vold.kdl ~/.config/niri/vold.kdl
   ```
   Add `include "vold.kdl"` to `~/.config/niri/config.kdl` and reload Niri. Default bindings:
   - `Mod+Shift+V` — toggle dictation
   - `Mod+Alt+V` — voice command (`--draft`)
   - `Mod+Alt+C` — voice command (`--from-clipboard`)
   - `Mod+Escape` — cancel active utterance

6. **Enable the Status Overlay, Bar Widget, Launcher & Dashboard (`v1.1.0`):**
   ```sh
   # DankMaterialShell v2.2+ composite plugin (overlay, bar pill, Dash tab/card, launcher trigger `v`, settings)
   ln -sfn /usr/share/vold/ui/VoldStatusBar ~/.config/DankMaterialShell/plugins/voldStatusBar

   # Standalone Quickshell entrypoints (no DMS required)
   vold-dashboard                                        # Full 7-tab dashboard window
   qs -p /usr/share/vold/ui/VoldStatusBar/shell.qml      # Overlay only (live 30 Hz RMS waveform)
   qs -p /usr/share/vold/ui/VoldStatusBar/tray-shell.qml # Overlay + clickable status pill + dashboard
   ```

   To allow dictating directly into the DMS launcher (`dms:launcher`, `dms:spotlight`), add both namespaces to `layer_allow_namespaces` in `~/.config/vold/config.toml` (or toggle **Allow dictation into DMS Launcher** in the Dashboard's **Privacy & Launcher** tab). V.O.L.D. remains fail-closed if any password-prompt or lock layer is mapped.

---

## 4. Verify & Use

```sh
voldctl doctor          # verifies Wayland data-control, Niri, PipeWire, CUDA, evdev PTT, wtype, models, daemon
voldctl doctor --json   # structured JSON health matrix
voldctl telemetry       # daemon state, model pair, dict/snippet counts & on-demand GPU VRAM
voldctl outcomes list   # redacted recent utterance outcomes (zero transcripts)
voldctl config get      # print active config JSON (save with `voldctl config set --stdin`)
voldctl models verify   # re-checks SHA-256 of all 39 pinned artifacts
voldctl status          # prints current daemon state
```

Common CLI commands:
- `voldctl toggle` / `voldctl stop` / `voldctl cancel`
- `voldctl command --draft` / `voldctl command --from-clipboard`
- `voldctl dict add [--exact] <spoken> <canonical>` / `remove <spoken>` / `list`
- `voldctl snippet add <trigger> <body>` / `remove <trigger>` / `enable|disable <trigger>` / `list`
- `voldctl history purge`

---

## 5. Privacy, Offline Guarantees & Licensing

- **Offline:** Zero outbound network calls at runtime (verified in an isolated `unshare --net` namespace under `AT-22a`).
- **Private state:** Runtime sockets (`ctl.sock`, `events.sock`) are `0600` under `0700` `$XDG_RUNTIME_DIR/vold`; model files, config, and logs live under `0700`/`0600` user paths.
- **No transcript logging:** Raw audio, transcripts, keystrokes, clipboard payloads, and window titles are never logged.
- **Third-party licenses:** Parakeet TDT 0.6B v2 is CC-BY-4.0, Qwen2.5-1.5B-Instruct is Apache-2.0, Silero VAD / ONNX Runtime / `llama.cpp` are MIT, and NVIDIA CUDA/cuDNN runtime libraries are subject to the NVIDIA CUDA and cuDNN End User License Agreements.

---

Built by [Bongbetic](https://github.com/Bongbetic).
