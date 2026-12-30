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
  <p>Talk to your computer and watch your words appear on the screen — <strong>100% offline</strong> on <strong>Void Linux</strong>.</p>
</div>

**[Download V.O.L.D. v1.3.4](https://github.com/Bongbetic/vold/releases/tag/v1.3.4)** · **[Download Voice & AI Models](https://github.com/Bongbetic/vold/releases/tag/v1.0.0)** · Built by [Bongbetic](https://github.com/Bongbetic)

---

## What is V.O.L.D.?

**V.O.L.D.** (short for **Void Oriented Linux Dictation**) lets you type by speaking instead of using your keyboard.

- **Press a button and talk:** Your spoken words are typed right where your blinking cursor is.
- **No internet needed:** Everything runs on your own computer. No accounts, no cloud, no subscriptions.
- **Private by design:** Your voice and words are never sent anywhere and never saved to log files.

---

## What You Need First

Before you start, check that you have:

- **Void Linux** (`x86_64`)
- **An NVIDIA graphics card** (4 GB VRAM or more, with the NVIDIA driver installed)
- **A microphone**
- **About 10 GB of free disk space** while setting up (you can delete the temporary downloads afterward)
- **Niri** and **PipeWire** (audio)

---

## Easiest Way: Use the Guided Setup Assistant

We built a friendly helper script that walks you through **everything** one step at a time. It asks before downloading anything or using `sudo`, can pick up right where it left off if your internet drops, and double-checks every file for you.

Open a terminal and paste this single command:

```sh
curl -fsSL https://raw.githubusercontent.com/Bongbetic/vold/v1.3.4/scripts/setup-vold.sh -o setup-vold.sh && chmod +x setup-vold.sh && ./setup-vold.sh
```

Want to check your computer first **without changing anything**? Run:

```sh
./setup-vold.sh --check-only
```

The assistant guides you through 6 simple steps:
1. Checks your computer (tools, NVIDIA card, free disk space, and paste helpers).
2. Installs the small **V.O.L.D.** app (`~3.7 MB`).
3. Downloads, checks, and installs the **4 Voice & AI brain files** (`~4.1 GB`).
4. Creates your private settings file and sets up your talk button.
5. Sets up the background helper, keyboard shortcuts, and status bar icon.
6. Runs a health check (`voldctl doctor`) and shows you how to try your first sentence!

---

## Manual Step-by-Step Guide

Prefer doing each step yourself? Follow Steps 1, 2, and 3 below.

### Step 1: Install the V.O.L.D. App (~3.7 MB)

This installs the main **V.O.L.D.** program. You can either use your terminal **or** download the 3 files in your web browser from the [V.O.L.D. v1.3.4 release page](https://github.com/Bongbetic/vold/releases/tag/v1.3.4).

XBPS installs `wtype` for native Wayland paste and `xdotool` for XWayland using your configured Void repositories. You can use your existing editor. No GTK editor or custom paste wrapper is required.

```sh
mkdir -p ~/vold-install/1.3.4 && cd ~/vold-install/1.3.4

curl -fL -C - -O https://github.com/Bongbetic/vold/releases/download/v1.3.4/vold-1.3.4_1.x86_64.xbps
curl -fL -C - -O https://github.com/Bongbetic/vold/releases/download/v1.3.4/x86_64-repodata
curl -fL -C - -O https://github.com/Bongbetic/vold/releases/download/v1.3.4/SHA256SUMS

sha256sum -c SHA256SUMS
sudo xbps-install -n -R "$PWD" vold-1.3.4_1
# After reviewing the transaction and making a verified backup, run with operator privilege:
sudo xbps-install -R "$PWD" vold-1.3.4_1
```

**What this does:** Downloads the **V.O.L.D.** app, checks that the files weren't corrupted (`OK`), and installs it with Void's package manager.

---

### Step 2: Download & Install the Voice & AI Brains (~4.1 GB)

Think of **Step 1** as buying a car and **Step 2** as adding the **ears and brain** that let it understand your voice offline.

These 4 files are hosted on the [v1.0.0 release page](https://github.com/Bongbetic/vold/releases/tag/v1.0.0) (they haven't changed, so every version uses them):

| File to Download | Size | What It Does (Plain English) |
| --- | --- | --- |
| [MODELS-SHA256SUMS](https://github.com/Bongbetic/vold/releases/download/v1.0.0/MODELS-SHA256SUMS) | tiny | A checklist to make sure every download finished safely |
| [vold-models-asr-vad-v1.0.0.tar.zst](https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-models-asr-vad-v1.0.0.tar.zst) | ~1.1 GB | **Ears & Speech:** listens to your microphone and hears your words |
| [vold-models-llm-cuda-v1.0.0.tar.zst](https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-models-llm-cuda-v1.0.0.tar.zst) | ~1.4 GB | **Smart Editor:** fixes typos, commas, and capital letters |
| [vold-runtime-ort-cuda12-v1.0.0.tar.zst](https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-runtime-ort-cuda12-v1.0.0.tar.zst) | ~1.0 GB | **NVIDIA Helper:** lets your graphics card do the heavy lifting |
| [vold-runtime-cudnn9-v1.0.0.tar.zst](https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-runtime-cudnn9-v1.0.0.tar.zst) | ~557 MB | **Fast Math Library:** helps the AI run super quickly |

#### 2a. Download all 5 files (safe to pause & resume!)

```sh
mkdir -p ~/vold-models && cd ~/vold-models

curl -fL -C - --progress-bar -O https://github.com/Bongbetic/vold/releases/download/v1.0.0/MODELS-SHA256SUMS
curl -fL -C - --progress-bar -O https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-models-asr-vad-v1.0.0.tar.zst
curl -fL -C - --progress-bar -O https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-models-llm-cuda-v1.0.0.tar.zst
curl -fL -C - --progress-bar -O https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-runtime-ort-cuda12-v1.0.0.tar.zst
curl -fL -C - --progress-bar -O https://github.com/Bongbetic/vold/releases/download/v1.0.0/vold-runtime-cudnn9-v1.0.0.tar.zst
```

> **Tip:** If your internet cuts out, just run the exact same commands again. `-C -` picks up right where it stopped!

#### 2b. Check the files & install them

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

**What this does:**
- `sha256sum -c` checks that every single download matches its fingerprint (`OK`).
- `tar --zstd -xf` unzips the 4 archives into a temporary folder.
- `voldctl models install` puts all 39 brain files safely into `~/.local/share/vold/models/`.
- `voldctl models verify` double-checks everything is in the right place.

Once it passes, you can free up disk space by deleting the temporary download folders:

```sh
rm -rf ~/vold-install ~/vold-models
```

---

### Step 3: Turn V.O.L.D. On & Set Your Talk Button

1. **Create your private settings file:**
   ```sh
   install -d -m 0700 ~/.config/vold
   install -m 0600 /usr/share/vold/config/reference.toml ~/.config/vold/config.toml
   ```

2. **Let V.O.L.D. listen for your talk button:**
   ```sh
   sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=input
   sudo usermod -aG input "$USER"
   ```
   *(Log out and log back in once after this so the permission takes effect.)*

3. **Optional — Hold `Right Alt` to talk (using `keyd`):**
   If your keyboard doesn't have an `F13` key, this maps `Right Alt` so you can hold it down while speaking:
   ```sh
   sudo install -m 0644 /usr/share/vold/keyd/default.conf /etc/keyd/default.conf
   sudo sv restart keyd
   ```

4. **Start the background helper:**
   ```sh
   install -d -m 0700 ~/.local/service/vold/log
   install -m 0755 /usr/share/vold/sv/vold/run ~/.local/service/vold/run
   install -m 0755 /usr/share/vold/sv/vold/log/run ~/.local/service/vold/log/run
   ```

5. **Add the Niri keyboard shortcuts:**
   ```sh
   install -m 0644 /usr/share/vold/niri/vold.kdl ~/.config/niri/vold.kdl
   ```
   Open `~/.config/niri/config.kdl`, add this line, and reload Niri:
   ```kdl
   include "vold.kdl"
   ```
   Your shortcuts will be:
   - `Mod+Shift+V` — Start or stop talking
   - `Mod+Alt+V` — Voice command (ask **V.O.L.D.** to write something)
   - `Mod+Alt+C` — Voice command on copied text
   - `Mod+Escape` — Cancel right away

6. **Show the V.O.L.D. icon & waveform:**
   ```sh
   # If you use DankMaterialShell (adds top-bar icon, waveform, Dash card & Launcher):
   ln -sfn /usr/share/vold/ui/VoldStatusBar ~/.config/DankMaterialShell/plugins/voldStatusBar

   # Or run standalone (no DankMaterialShell needed):
   vold-dashboard                                        # Full settings & 9-tab dashboard
   qs -p /usr/share/vold/ui/VoldStatusBar/tray-shell.qml # Floating pill + waveform + dashboard
   ```

---

## Try Your First Dictation!

1. Click inside any app where you want to type (a note, a browser box, or a chat window).
2. Press **`Mod+Shift+V`** (or hold **`Right Alt`**) — you'll see the live waveform move as you speak.
3. Speak a sentence clearly, then press **`Mod+Shift+V`** again (or let go of **`Right Alt`**). Your words appear right at your cursor!

Open the **V.O.L.D. Dashboard** anytime by clicking the top-bar icon or running:

```sh
vold-dashboard
```

Inside the Dashboard you can:
- Add special words and spellings in **Dictionary**
- Save reusable text shortcuts in **Snippets**
- Change your talk button in **Hotkeys & Input**
- Turn on dictation into the **DMS Launcher** in **Privacy & Launcher**

---

## Something Not Working? (Quick Fix Guide)

First, run the built-in health check:

```sh
voldctl doctor
```

It shows a green check for everything that works and points right to anything missing.

| Problem | Easy Fix |
| --- | --- |
| **No sound / mic doesn't move** | Check your microphone in your audio settings and make sure PipeWire is running. |
| **Models check fails** | Re-run Step 2b (or `./setup-vold.sh`) and run `voldctl models verify`. |
| **Hold-to-talk key does nothing** | Make sure you ran `sudo usermod -aG input "$USER"` and **logged out and back in once**. |
| **Words don’t get pasted** | Check the focused editor and run `voldctl doctor`. For XWayland, run `voldctl attach-session` from a terminal in the active desktop session. The X11 window class must match the focused Niri application. |
| **Want to start fresh** | Run `voldctl status` or restart the service with `sv restart ~/.local/service/vold`. |

---

## For Advanced Users

<details>
<summary><strong>Installed file layout & building from source</strong></summary>

Installed layout:
- Binaries: `/usr/bin/{vold,voldctl,vold-asr,vold-capture-helper,vold-dashboard}`
- Icons: `/usr/share/icons/hicolor/{scalable,512x512}/apps/vold.{svg,png}`
- Udev rule: `/usr/lib/udev/rules.d/99-vold-input.rules`
- Reference config & manifests: `/usr/share/vold/config/reference.toml`, `/usr/share/vold/models/{reference-models,qwen-cuda-overlay}.toml`
- User `runit` templates: `/usr/share/vold/sv/vold/{run,log/run}`
- Reference `keyd` / Niri configs: `/usr/share/vold/keyd/default.conf`, `/usr/share/vold/niri/vold.kdl`
- DMS / Quickshell composite plugin & standalone UI: `/usr/share/vold/ui/VoldStatusBar`

Build the `.xbps` package locally from source:

```sh
./packaging/void/build-xbps.sh
```

See [packaging/void/README.md](packaging/void/README.md) and [packaging/void/xbps/template](packaging/void/xbps/template) for build overrides and `xbps-src` details.

</details>

<details>
<summary><strong>Download the 39 pinned files directly from upstream sources</strong></summary>

Print the exact embedded SHA-256 manifest anytime with:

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

</details>

## Learning a correction

Learning is off by default. Enable it in **Teach** or set `enabled = true` in the existing `[learning]` section of `~/.config/vold/config.toml`. Restart the idle daemon to apply the change.

1. Dictate into an eligible editor and correct up to eight separate phrases. Leave unchanged words before, between and after the edits. For example, change “Open cash and male folders” to “Open cache and mail folders”.
2. Select the **whole corrected paste**, excluding other text. Keep the same editor focused.
3. Within 60 seconds of the paste, press the configured Teach shortcut. The example `Super+Alt+T` in `packaging/void/niri/vold.kdl` is commented out by default. Check for conflicts before enabling it. The shortcut runs `voldctl learn`.
4. Check the notification or open **Teach** after the attempt. Teach saves only the changed pairs, together or not at all. Use Dictionary for edits at the start or end, or if the editor does not share a fresh PRIMARY selection. A failed attempt keeps the correction available for 60 seconds: fix the cause (for example re-select the passage, or enable learning) and retry Teach with the same paste. `voldctl status` and `voldctl doctor` show the last reason code and next action (never any selected text).

See the [recording](docs/releases/v1.3.0/recording.png), [recovery](docs/releases/v1.3.0/recovery.png) and [Teach](docs/releases/v1.3.3/teach.png) screens with example activity.

Learned phrases apply to normal dictation in eligible non-terminal, non-sensitive windows, including when cleanup falls back. Commands, snippets, protected numbers, identifiers and negations are excluded; manual dictionary and snippet overlaps take priority. Learning is limited to 1,024 pairs, each at most eight words and 128 bytes. It is separate from the manual dictionary. Run `voldctl learn --undo` to reverse the most recent successful teaching operation, including restoring an earlier value when it was overwritten. Undo is one step; disabling learning stops application without deleting pairs or changing the dictionary.

### Live transcript (opt-in, off by default)

Set `enabled = true` in a new `[live_transcript]` section of `~/.config/vold/config.toml` to show segment-stable provisional text in the status bar while recording (`silence_hangover_ms`, `min_segment_ms`, and `max_segment_sec` tune segmentation; see `config/reference.toml`). Partial text exists only in daemon memory and on the private events socket for the utterance's lifetime: it is never logged, stored, shown in history/doctor/status, or delivered — the final text after key-release is unchanged and authoritative. It clears instantly on completion, cancel, or a sensitive window. With the flag off (the default) behavior is identical to before.

The private SQLite database is `~/.local/share/vold/vold.db` and uses WAL. For recovery, make a consistent SQLite backup including the WAL state before restoring or moving the database; preserve the original. After a restore, check with a harmless dictation in an eligible window, then check disabling learning or undo as appropriate. Avoid placing private phrase data in logs or shared backups.

<details>
<summary><strong>Full <code>voldctl</code> command reference</strong></summary>

```sh
voldctl doctor          # check Wayland, Niri, PipeWire, CUDA, PTT, wtype, models & daemon
voldctl doctor --json   # structured JSON health matrix
voldctl telemetry       # daemon state, model pair, dict/snippet counts, target & GPU VRAM
voldctl outcomes list   # redacted recent utterance outcomes (zero transcripts)
voldctl config get      # print active config JSON (save with `voldctl config set --stdin`)
voldctl models verify   # re-check SHA-256 of all 39 pinned artifacts
voldctl status          # print current daemon state

voldctl learn / learn --undo
voldctl toggle / stop / cancel
voldctl command --draft / --from-clipboard
voldctl dict add [--exact] <spoken> <canonical> / remove <spoken> / list
voldctl snippet add <trigger> <body> / remove <trigger> / enable|disable <trigger> / list
voldctl history purge
```

</details>

<details>
<summary><strong>Privacy, offline guarantees & licensing</strong></summary>

- **Offline:** Zero outbound network calls at runtime (verified in an isolated `unshare --net` namespace under `AT-22a`).
- **Private state:** Runtime sockets (`ctl.sock`, `events.sock`) are `0600` under `0700` `$XDG_RUNTIME_DIR/vold`; model files, config, and logs live under `0700`/`0600` user paths.
- **No transcript logging:** Raw audio, transcripts, keystrokes, clipboard payloads, and window titles are never logged.
- **Third-party licenses:** Parakeet TDT 0.6B v2 is CC-BY-4.0, Qwen2.5-1.5B-Instruct is Apache-2.0, Silero VAD / ONNX Runtime / `llama.cpp` are MIT, and NVIDIA CUDA/cuDNN runtime libraries are subject to the NVIDIA CUDA and cuDNN End User License Agreements.

</details>

---

Built by [Bongbetic](https://github.com/Bongbetic).
