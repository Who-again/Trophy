#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ARCH="${ARCH:-x86_64}"
VERSION="$(
  sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT_DIR/crates/trophy-ui/Cargo.toml" | head -n1
)"
VERSION="${VERSION:-0.1.0}"

OUT_DIR="$ROOT_DIR/target/appimage"
APPDIR="$OUT_DIR/Trophy.AppDir"
OUT_FILE="$OUT_DIR/Trophy-${VERSION}-${ARCH}.AppImage"

echo "WARNING: Trophy AppImage packaging is experimental and untested."
echo "         Host tools (gpu-screen-recorder, ffmpeg, GStreamer plugins,"
echo "         PipeWire, Wayland, and Vulkan drivers) must still be installed."
echo

if [[ "${SKIP_BUILD:-0}" != "1" ]]; then
  echo "Building release binaries..."
  cargo build --release --locked --workspace --manifest-path "$ROOT_DIR/Cargo.toml"
fi

echo "Staging AppDir at $APPDIR..."
rm -rf "$APPDIR"
mkdir -p \
  "$APPDIR/usr/bin" \
  "$APPDIR/usr/share/applications" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
  "$APPDIR/usr/share/icons/hicolor/256x256/apps"

install -Dm755 "$ROOT_DIR/target/release/trophy" "$APPDIR/usr/bin/trophy"
install -Dm755 "$ROOT_DIR/target/release/trophy-ui" "$APPDIR/usr/bin/trophy-ui"
install -Dm755 "$ROOT_DIR/packaging/appimage/AppRun" "$APPDIR/AppRun"
install -Dm644 "$ROOT_DIR/packaging/trophy.desktop" "$APPDIR/trophy.desktop"
install -Dm644 "$ROOT_DIR/packaging/trophy.desktop" "$APPDIR/usr/share/applications/trophy.desktop"
install -Dm644 "$ROOT_DIR/packaging/trophy.png" "$APPDIR/trophy.png"
install -Dm644 "$ROOT_DIR/packaging/trophy.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/trophy.png"
install -Dm644 "$ROOT_DIR/packaging/trophy.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/trophy.svg"
ln -sf trophy.png "$APPDIR/.DirIcon"

APPIMAGETOOL_BIN="${APPIMAGETOOL:-appimagetool}"
if ! command -v "$APPIMAGETOOL_BIN" >/dev/null 2>&1; then
  echo
  echo "AppDir is staged at: $APPDIR"
  echo "appimagetool was not found ('$APPIMAGETOOL_BIN')."
  echo "Install appimagetool (or pass APPIMAGETOOL=/path/to/appimagetool) and re-run:"
  echo "  SKIP_BUILD=1 ./packaging/appimage/build-appimage.sh"
  exit 1
fi

echo "Building AppImage at $OUT_FILE..."
ARCH="$ARCH" "$APPIMAGETOOL_BIN" "$APPDIR" "$OUT_FILE"
echo "Done: $OUT_FILE"
