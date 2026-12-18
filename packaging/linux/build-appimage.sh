#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Build Open-Surround-VERSION-<arch>.AppImage.
#
#   packaging/linux/build-appimage.sh [VERSION] [OUT_DIR]
#
# VERSION defaults to the one in Cargo.toml, OUT_DIR to dist/linux (inside
# the repo). Builds the app first if target/release/open-surround is
# missing, and fetches appimagetool if it isn't installed. pactl comes from
# the host system at run time.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

die() { echo "error: $*" >&2; exit 1; }

VERSION="${1:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
OUT="${2:-$ROOT/dist/linux}"
ARCH="$(uname -m)"

command -v python3 >/dev/null || die "python3 is needed to draw the icon"

# 1. The app binary.
BIN="$ROOT/target/release/open-surround"
if [ ! -x "$BIN" ]; then
  command -v cargo >/dev/null || die "cargo not found — install Rust from https://rustup.rs, or download a prebuilt AppImage"
  echo "Building Open Surround (release)…"
  cargo build --release --locked -p open-surround
fi

# 2. appimagetool.
TOOL="$(command -v appimagetool || command -v appimagetool-"$ARCH".AppImage || true)"
if [ -z "$TOOL" ]; then
  TOOL="$ROOT/target/appimagetool-$ARCH.AppImage"
  if [ ! -x "$TOOL" ]; then
    echo "Downloading appimagetool…"
    curl -fL --retry 3 -o "$TOOL" \
      "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$ARCH.AppImage" \
      || die "couldn't download appimagetool"
    chmod +x "$TOOL"
  fi
fi
# Without FUSE (common on newer distros and in containers) AppImages can
# still run by extracting themselves first.
have_fuse=0
if [ -e /dev/fuse ] && { command -v fusermount >/dev/null || command -v fusermount3 >/dev/null; }; then
  have_fuse=1
fi
[ "$have_fuse" = 1 ] || export APPIMAGE_EXTRACT_AND_RUN=1

# 3. AppDir.
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
APPDIR="$WORK/OpenSurround.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/metainfo"
install -m755 "$BIN" "$APPDIR/usr/bin/"
install -m644 packaging/linux/org.bennas.opensurround.desktop "$APPDIR/usr/share/applications/"
install -m644 packaging/linux/org.bennas.opensurround.metainfo.xml "$APPDIR/usr/share/metainfo/"
python3 packaging/icon.py "$WORK/icons" 256
install -Dm644 "$WORK/icons/icon-256.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/org.bennas.opensurround.png"
cp "$WORK/icons/icon-256.png" "$APPDIR/org.bennas.opensurround.png"
cp packaging/linux/org.bennas.opensurround.desktop "$APPDIR/"
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/open-surround" "$@"
RUN
chmod +x "$APPDIR/AppRun"

# 4. Pack.
mkdir -p "$OUT"
NAME="Open-Surround"
[ "${OPENSURROUND_CHANNEL:-}" = beta ] && NAME="Open-Surround-Beta"
DEST="$OUT/$NAME-$VERSION-$ARCH.AppImage"
ARCH="$ARCH" "$TOOL" --no-appstream "$APPDIR" "$DEST"
echo "Built $DEST"
