#!/bin/sh
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PKGVER="${PKGVER:-1.3.2_1}"
ARCH="${ARCH:-$(xbps-uhelper arch)}"
OUT_DIR="${OUT_DIR:-${ROOT}/target/release-xbps}"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target/release-xbps-build}"
OWN_STAGE=0
if [ -z "${TMPDIR:-}" ]; then mkdir -p "${ROOT}/target"; fi
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}"
if [ -z "${STAGE_DIR:-}" ]; then
    STAGE_DIR="$(mktemp -d "${TMPDIR:-${ROOT}/target}/vold-xbps-stage.XXXXXX")"
    OWN_STAGE=1
fi
cleanup() {
    if [ "$OWN_STAGE" = 1 ]; then rm -rf "$STAGE_DIR"; fi
}
trap cleanup EXIT INT TERM

if [ -L "$STAGE_DIR" ] || [ ! -d "$STAGE_DIR" ] || [ -n "$(find "$STAGE_DIR" -mindepth 1 -print -quit)" ]; then
    echo "Stage must be an empty directory" >&2; exit 1
fi
mkdir -p "$OUT_DIR"

export CARGO_TARGET_DIR
export RUSTC_WRAPPER=""

echo "==> Building release binaries for vold-${PKGVER} (${ARCH})..."
(
    cd "$ROOT"
    cargo build --release --offline --locked -p vold --features native-capture --bins
    cargo build --release --offline --locked -p vold-asr --bin vold-asr
)

echo "==> Staging FHS layout into ${STAGE_DIR}..."
install -Dm755 "${CARGO_TARGET_DIR}/release/vold" "${STAGE_DIR}/usr/bin/vold"
install -Dm755 "${CARGO_TARGET_DIR}/release/voldctl" "${STAGE_DIR}/usr/bin/voldctl"
install -Dm755 "${CARGO_TARGET_DIR}/release/vold-asr" "${STAGE_DIR}/usr/bin/vold-asr"
install -Dm755 "${CARGO_TARGET_DIR}/release/vold-capture-helper" "${STAGE_DIR}/usr/bin/vold-capture-helper"
install -Dm755 "${ROOT}/packaging/void/vold-dashboard" "${STAGE_DIR}/usr/bin/vold-dashboard"
install -Dm755 "${ROOT}/packaging/void/vold-session" "${STAGE_DIR}/usr/bin/vold-session"

install -Dm644 "${ROOT}/packaging/void/udev/99-vold-input.rules" \
    "${STAGE_DIR}/usr/lib/udev/rules.d/99-vold-input.rules"

install -Dm644 "${ROOT}/config/reference.toml" \
    "${STAGE_DIR}/usr/share/vold/config/reference.toml"
install -Dm644 "${ROOT}/models/reference-models.toml" \
    "${STAGE_DIR}/usr/share/vold/models/reference-models.toml"
install -Dm644 "${ROOT}/models/qwen-cuda-overlay.toml" \
    "${STAGE_DIR}/usr/share/vold/models/qwen-cuda-overlay.toml"

install -Dm755 "${ROOT}/packaging/void/sv/vold/run" \
    "${STAGE_DIR}/usr/share/vold/sv/vold/run"
install -Dm755 "${ROOT}/packaging/void/sv/vold/log/run" \
    "${STAGE_DIR}/usr/share/vold/sv/vold/log/run"

install -Dm644 "${ROOT}/packaging/void/keyd/default.conf" \
    "${STAGE_DIR}/usr/share/vold/keyd/default.conf"
install -Dm644 "${ROOT}/packaging/void/niri/vold.kdl" \
    "${STAGE_DIR}/usr/share/vold/niri/vold.kdl"

for asset in plugin.json StatusSpec.js EventReducer.js VoldStatusBar.qml VoldBarWidget.qml VoldDashboardContent.qml VoldDashboard.qml VoldDashCard.qml VoldLauncher.qml VoldSettings.qml shell.qml dashboard-shell.qml tray-shell.qml README.md; do
    install -Dm644 "${ROOT}/ui/VoldStatusBar/${asset}" \
        "${STAGE_DIR}/usr/share/vold/ui/VoldStatusBar/${asset}"
done

for asset in vold-symbol.svg wordmark-dark.png; do
    install -Dm644 "${ROOT}/ui/VoldStatusBar/assets/${asset}" \
        "${STAGE_DIR}/usr/share/vold/ui/VoldStatusBar/assets/${asset}"
done

install -Dm644 "${ROOT}/assets/vold-symbol.svg" \
    "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps/vold.svg"
install -Dm644 "${ROOT}/assets/vold-symbol-512.png" \
    "${STAGE_DIR}/usr/share/icons/hicolor/512x512/apps/vold.png"

install -Dm644 "${ROOT}/packaging/void/README.md" \
    "${STAGE_DIR}/usr/share/doc/vold/README.md"

find "$STAGE_DIR" -exec touch -h -d "@${SOURCE_DATE_EPOCH:-0}" {} +

PKG_FILE="vold-${PKGVER}.${ARCH}.xbps"
echo "==> Creating ${OUT_DIR}/${PKG_FILE}..."
(
    cd "$OUT_DIR"
    for output in "$PKG_FILE" "${ARCH}-repodata" SHA256SUMS; do
        if [ -e "$output" ] || [ -L "$output" ]; then echo "Refusing existing output: $output" >&2; exit 1; fi
    done
    xbps-create \
        -A "$ARCH" \
        -n "vold-${PKGVER}" \
        -s "CUDA-first offline English voice dictation daemon for Void Linux" \
        -H "https://github.com/Bongbetic/vold" \
        -m "soubarna <soubarna@live.in>" \
        -D "sqlite>=3.40_1 libpipewire>=1.0_1 zlib>=1.2_1 libgcc>=10_1 glibc>=2.36_1 wtype>=0.4_1 xdotool>=3.0_1" \
        --shlib-requires "libsqlite3.so.0 libpipewire-0.3.so.0 libz.so.1 libgcc_s.so.1 libm.so.6 libc.so.6" \
        "$STAGE_DIR"
    xbps-rindex -a "${OUT_DIR}/${PKG_FILE}"
    sha256sum "$PKG_FILE" "${ARCH}-repodata" > SHA256SUMS
)

echo "==> Release artifacts ready in ${OUT_DIR}:"
ls -lh "${OUT_DIR}/${PKG_FILE}" "${OUT_DIR}/${ARCH}-repodata" "${OUT_DIR}/SHA256SUMS"
