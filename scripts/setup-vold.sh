#!/usr/bin/env bash
set -euo pipefail

# ==============================================================================
# V.O.L.D. Guided Setup Assistant
# Walks you step-by-step through installing V.O.L.D. and its voice/AI models
# on Void Linux (x86_64). Safe to re-run: skips steps that are already done
# and resumes interrupted downloads automatically.
# ==============================================================================

VOLD_VERSION="1.2.0"
VOLD_PKGVER="1.2.0_1"
APP_BASE_URL="https://github.com/Bongbetic/vold/releases/download/v${VOLD_VERSION}"
MODELS_BASE_URL="https://github.com/Bongbetic/vold/releases/download/v1.0.0"
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/vold-setup"
APP_CACHE_DIR="${CACHE_DIR}/app/${VOLD_PKGVER}"

CHECK_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --check-only)
      CHECK_ONLY=1
      ;;
    -h|--help)
      cat <<EOF
V.O.L.D. Guided Setup Assistant

Usage:
  ./scripts/setup-vold.sh              Run the full step-by-step setup
  ./scripts/setup-vold.sh --check-only Check your computer without changing anything
  ./scripts/setup-vold.sh --help       Show this help message
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $arg (try --help)" >&2
      exit 2
      ;;
  esac
done

say() {
  printf '%s\n' "$*"
}

header() {
  printf '\n====================================================================\n'
  printf '  %s\n' "$*"
  printf '====================================================================\n'
}

confirm() {
  local prompt="$1"
  local reply=""
  read -r -p "$prompt [y/N]: " reply || true
  case "$reply" in
    y|Y|yes|YES|Yes) return 0 ;;
    *) return 1 ;;
  esac
}

require_cmd() {
  command -v "$1" >/dev/null 2>&1
}

# ------------------------------------------------------------------------------
# Step 1/6 — Check your computer
# ------------------------------------------------------------------------------
header "Step 1/6 — Checking your computer"

MISSING_TOOLS=()
for tool in curl tar zstd sha256sum xbps-install xbps-query; do
  if require_cmd "$tool"; then
    say "  [OK] Found $tool"
  else
    say "  [MISSING] $tool"
    MISSING_TOOLS+=("$tool")
  fi
done

if require_cmd nvidia-smi; then
  GPU_LINE="$(nvidia-smi --query-gpu=name,memory.total --format=csv,noheader 2>/dev/null | head -n 1 || true)"
  if [[ -n "$GPU_LINE" ]]; then
    say "  [OK] NVIDIA GPU detected: $GPU_LINE"
  else
    say "  [WARN] nvidia-smi is installed, but no NVIDIA GPU responded."
  fi
else
  say "  [WARN] nvidia-smi not found. V.O.L.D. needs an NVIDIA graphics card and driver."
fi

AVAIL_KB="$(df -Pk "$HOME" | awk 'NR==2 {print $4}')"
AVAIL_GB="$(( AVAIL_KB / 1024 / 1024 ))"
if (( AVAIL_GB < 10 )); then
  say "  [WARN] Free disk space in $HOME is ${AVAIL_GB} GB (10+ GB recommended during setup)."
else
  say "  [OK] Free disk space in $HOME: ${AVAIL_GB} GB"
fi

if require_cmd wtype; then
  say "  [OK] Found wtype (types dictated words into your apps)"
else
  say "  [MISSING] wtype (needed to type text into your apps)"
  if (( CHECK_ONLY == 0 )); then
    if confirm "Install wtype now using sudo xbps-install?"; then
      sudo xbps-install -Sy wtype
    else
      say "  Skipped wtype. You can install it later with: sudo xbps-install -Sy wtype"
    fi
  fi
fi

if require_cmd xdotool; then
  say "  [OK] Found xdotool (types dictated words into XWayland apps)"
else
  say "  [MISSING] xdotool (needed for XWayland typing fallback)"
  if (( CHECK_ONLY == 0 )); then
    if confirm "Install xdotool now using sudo xbps-install?"; then
      sudo xbps-install -Sy xdotool
    else
      say "  Skipped xdotool. You can install it later with: sudo xbps-install -Sy xdotool"
    fi
  fi
fi

if (( CHECK_ONLY == 1 )); then
  say ""
  if (( ${#MISSING_TOOLS[@]} == 0 )); then
    say "Computer check finished: all basic tools are ready!"
  else
    say "Computer check finished: missing tools: ${MISSING_TOOLS[*]}"
    say "On Void Linux, you can install them with: sudo xbps-install -Sy curl tar zstd coreutils xbps"
  fi
  say "No files were downloaded or changed (--check-only)."
  exit 0
fi

if (( ${#MISSING_TOOLS[@]} > 0 )); then
  say ""
  say "Please install these missing tools first: ${MISSING_TOOLS[*]}"
  say "Example: sudo xbps-install -Sy curl tar zstd coreutils"
  exit 1
fi

# ------------------------------------------------------------------------------
# Step 2/6 — Install the V.O.L.D. app (v1.2.0, ~3.3 MB)
# ------------------------------------------------------------------------------
header "Step 2/6 — Install the V.O.L.D. app (v${VOLD_VERSION}, ~3.3 MB)"

INSTALLED_VER="$(xbps-query -p pkgver vold 2>/dev/null || true)"
if [[ "$INSTALLED_VER" == "vold-${VOLD_PKGVER}" ]]; then
  say "  [OK] vold-${VOLD_PKGVER} is already installed. Skipping download."
else
  if [[ -n "$INSTALLED_VER" ]]; then
    say "  Currently installed: $INSTALLED_VER (will update to vold-${VOLD_PKGVER})."
  else
    say "  V.O.L.D. is not installed yet. This step downloads the small ~3.3 MB app package."
  fi
  if confirm "Download, verify, and install vold-${VOLD_PKGVER} now?"; then
    mkdir -p "$APP_CACHE_DIR"
    for f in "vold-${VOLD_PKGVER}.x86_64.xbps" "x86_64-repodata" "SHA256SUMS"; do
      say "  Downloading $f ..."
      curl -fL -C - --progress-bar "${APP_BASE_URL}/${f}" -o "${APP_CACHE_DIR}/${f}"
    done
    say "  Checking file fingerprints (SHA-256)..."
    (cd "$APP_CACHE_DIR" && sha256sum -c SHA256SUMS)
    say "  Installing with xbps-install (this will ask for your sudo password)..."
    sudo xbps-install -R "$APP_CACHE_DIR" -y vold
    say "  [OK] V.O.L.D. app installed!"
  else
    say "  Skipped app install. You can re-run this script anytime."
  fi
fi

# ------------------------------------------------------------------------------
# Step 3/6 — Download & install the Voice & AI Brains (~4.1 GB)
# ------------------------------------------------------------------------------
header "Step 3/6 — Download & install the Voice & AI Brains (~4.1 GB)"

MODELS_OK=0
if require_cmd voldctl && voldctl models verify >/dev/null 2>&1; then
  MODELS_OK=1
  say "  [OK] All 39 voice & AI files are already installed and verified!"
fi

if (( MODELS_OK == 0 )); then
  say "V.O.L.D. works 100% offline, so it needs 4 local brain files (~4.1 GB total):"
  say "  1. vold-models-asr-vad-v1.0.0.tar.zst    (~1.1 GB) — Ears & Speech Recognition"
  say "  2. vold-models-llm-cuda-v1.0.0.tar.zst   (~1.4 GB) — Smart Text Editor (fixes typos & punctuation)"
  say "  3. vold-runtime-ort-cuda12-v1.0.0.tar.zst (~1.0 GB) — NVIDIA Graphics Helper"
  say "  4. vold-runtime-cudnn9-v1.0.0.tar.zst    (~557 MB) — Fast Math Library for NVIDIA"
  say ""
  say "Downloads are resumable — if your internet drops, just re-run this script!"
  say ""
  if confirm "Download, verify, and install all 4 voice & AI files now?"; then
    mkdir -p "$CACHE_DIR/models"
    MODEL_FILES=(
      "MODELS-SHA256SUMS"
      "vold-models-asr-vad-v1.0.0.tar.zst"
      "vold-models-llm-cuda-v1.0.0.tar.zst"
      "vold-runtime-ort-cuda12-v1.0.0.tar.zst"
      "vold-runtime-cudnn9-v1.0.0.tar.zst"
    )
    for f in "${MODEL_FILES[@]}"; do
      say "  Downloading $f ..."
      curl -fL -C - --progress-bar "${MODELS_BASE_URL}/${f}" -o "${CACHE_DIR}/models/${f}"
    done
    say "  Checking file fingerprints (SHA-256)..."
    (cd "$CACHE_DIR/models" && sha256sum -c MODELS-SHA256SUMS)

    STAGE="$(mktemp -d)"
    trap 'rm -rf "$STAGE"' EXIT
    for f in "${MODEL_FILES[@]:1}"; do
      say "  Unpacking $f ..."
      tar --zstd -xf "${CACHE_DIR}/models/${f}" -C "$STAGE"
    done
    say "  Installing into ~/.local/share/vold/models/ (private permissions)..."
    voldctl models install --cuda-qwen-1.5b --from-dir "$STAGE"
    say "  Verifying all 39 installed files..."
    voldctl models verify
    rm -rf "$STAGE"
    trap - EXIT
    say "  [OK] Voice & AI brains installed and verified!"

    if confirm "Delete the downloaded .tar.zst backup files in ${CACHE_DIR}/models to free ~4.1 GB?"; then
      rm -rf "${CACHE_DIR}/models"
      say "  [OK] Freed ~4.1 GB of temporary downloads."
    fi
  else
    say "  Skipped model download. Run this script again whenever you're ready."
  fi
fi

# ------------------------------------------------------------------------------
# Step 4/6 — Private settings & talk-button permissions
# ------------------------------------------------------------------------------
header "Step 4/6 — Private settings & talk-button permissions"

if [[ -f "$HOME/.config/vold/config.toml" ]]; then
  say "  [OK] Settings file already exists at ~/.config/vold/config.toml"
elif [[ -f /usr/share/vold/config/reference.toml ]]; then
  install -d -m 0700 "$HOME/.config/vold"
  install -m 0600 /usr/share/vold/config/reference.toml "$HOME/.config/vold/config.toml"
  say "  [OK] Created private settings file ~/.config/vold/config.toml (0600)"
else
  say "  [SKIP] /usr/share/vold/config/reference.toml not found (install the app first)."
fi

if [[ " $(id -nG "$USER") " == *" input "* ]]; then
  say "  [OK] Your user ($USER) is already in the 'input' group."
else
  say "  To let hold-to-talk read your hotkey safely, $USER needs the 'input' group."
  if confirm "Reload udev rules and add $USER to the 'input' group now?"; then
    sudo udevadm control --reload-rules
    sudo udevadm trigger --subsystem-match=input
    sudo usermod -aG input "$USER"
    say "  [OK] Added $USER to 'input'. Remember to log out and back in once after setup!"
  else
    say "  Skipped input group setup."
  fi
fi

if require_cmd keyd; then
  if [[ -f /etc/keyd/default.conf ]] && grep -qi 'f13' /etc/keyd/default.conf; then
    say "  [OK] keyd config already mentions F13."
  elif [[ -f /usr/share/vold/keyd/default.conf ]]; then
    say "  keyd lets you hold Right Alt to talk if your keyboard doesn't have an F13 key."
    if confirm "Install V.O.L.D.'s keyd config (backs up any existing /etc/keyd/default.conf)?"; then
      if [[ -f /etc/keyd/default.conf ]]; then
        BACKUP="/etc/keyd/default.conf.bak-$(date +%Y%m%d%H%M%S)"
        sudo cp /etc/keyd/default.conf "$BACKUP"
        say "  Backed up existing config to $BACKUP"
      fi
      sudo install -m 0644 /usr/share/vold/keyd/default.conf /etc/keyd/default.conf
      sudo sv restart keyd || say "  [WARN] Could not restart keyd right now; restart it manually later."
      say "  [OK] keyd configured!"
    fi
  fi
else
  say "  [INFO] keyd is not installed. You can still talk using Niri's Mod+Shift+V shortcut."
fi

# ------------------------------------------------------------------------------
# Step 5/6 — Background service, Niri shortcuts & Status Bar
# ------------------------------------------------------------------------------
header "Step 5/6 — Background service, Niri shortcuts & Status Bar"

if [[ -x "$HOME/.local/service/vold/run" ]]; then
  say "  [OK] Background service already installed at ~/.local/service/vold"
  if [[ -f /usr/share/vold/sv/vold/run ]] && ! cmp -s /usr/share/vold/sv/vold/run "$HOME/.local/service/vold/run"; then
    say "  [NOTE] Your ~/.local/service/vold/run differs from /usr/share/vold/sv/vold/run."
    say "         To update (captures daemon stderr in svlogd), run:"
    say "           install -m 0755 /usr/share/vold/sv/vold/run ~/.local/service/vold/run"
  fi
elif [[ -f /usr/share/vold/sv/vold/run ]]; then
  if confirm "Install the V.O.L.D. background service into ~/.local/service/vold?"; then
    install -d -m 0700 "$HOME/.local/service/vold/log"
    install -m 0755 /usr/share/vold/sv/vold/run "$HOME/.local/service/vold/run"
    install -m 0755 /usr/share/vold/sv/vold/log/run "$HOME/.local/service/vold/log/run"
    say "  [OK] Background service files installed!"
  fi
fi

if [[ -f "$HOME/.config/niri/vold.kdl" ]]; then
  say "  [OK] Niri shortcuts already copied to ~/.config/niri/vold.kdl"
  if [[ -f /usr/share/vold/niri/vold.kdl ]] && ! cmp -s /usr/share/vold/niri/vold.kdl "$HOME/.config/niri/vold.kdl"; then
    say "  [NOTE] Your ~/.config/niri/vold.kdl differs from /usr/share/vold/niri/vold.kdl."
    say "         To update (uses vold-session at startup), run:"
    say "           install -m 0644 /usr/share/vold/niri/vold.kdl ~/.config/niri/vold.kdl"
    say "         Then reload Niri."
  fi
elif [[ -f /usr/share/vold/niri/vold.kdl ]]; then
  if confirm "Copy V.O.L.D. keyboard shortcuts to ~/.config/niri/vold.kdl?"; then
    install -d -m 0755 "$HOME/.config/niri"
    install -m 0644 /usr/share/vold/niri/vold.kdl "$HOME/.config/niri/vold.kdl"
    say "  [OK] Copied ~/.config/niri/vold.kdl"
    if [[ -f "$HOME/.config/niri/config.kdl" ]] && ! grep -q 'vold\.kdl' "$HOME/.config/niri/config.kdl"; then
      say "  [ACTION] Add this line to ~/.config/niri/config.kdl and reload Niri:"
      say '           include "vold.kdl"'
    fi
  fi
fi

if [[ -d "$HOME/.config/DankMaterialShell" ]]; then
  LINK="$HOME/.config/DankMaterialShell/plugins/voldStatusBar"
  if [[ -L "$LINK" || -d "$LINK" ]]; then
    say "  [OK] DankMaterialShell plugin already linked at $LINK"
  elif [[ -d /usr/share/vold/ui/VoldStatusBar ]]; then
    if confirm "Link the V.O.L.D. plugin into DankMaterialShell (top-bar icon, waveform & dashboard)?"; then
      install -d -m 0755 "$HOME/.config/DankMaterialShell/plugins"
      ln -sfn /usr/share/vold/ui/VoldStatusBar "$LINK"
      say "  [OK] Linked voldStatusBar! Restart DMS or enable it in DMS Plugins."
    fi
  fi
else
  say "  [INFO] No DankMaterialShell folder found. You can open the standalone dashboard anytime with: vold-dashboard"
fi

# ------------------------------------------------------------------------------
# Step 6/6 — Health check & first test
# ------------------------------------------------------------------------------
header "Step 6/6 — Running health check"

if require_cmd voldctl; then
  voldctl doctor || true
else
  say "  [INFO] voldctl is not installed yet, so the health check was skipped."
fi

cat <<'EOF'

====================================================================
  You're ready to try V.O.L.D.!
====================================================================
  1. Click inside any app where you want to type.
  2. Press Mod+Shift+V (or hold Right Alt if you enabled keyd) and speak!
  3. Press Mod+Shift+V again (or let go of Right Alt) — your words appear.
  4. Press Mod+Escape anytime to cancel.

  Open the Settings & Dashboard window anytime with:
      vold-dashboard

  Need to check what's working later? Run:
      voldctl doctor
====================================================================
EOF
