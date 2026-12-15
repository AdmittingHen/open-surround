#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Build Open-Surround-VERSION-x86_64.AppImage from target/release/open-surround.
# Needs appimagetool on PATH (CI downloads it). pactl comes from the host.
set -euo pipefail
VERSION="$1"; OUT="${2:-dist/linux}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
APPDIR="$(mktemp -d)/OpenSurround.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/metainfo"
install -m755 "$ROOT/target/release/open-surround" "$APPDIR/usr/bin/"
install -m644 "$ROOT/packaging/linux/org.bennas.opensurround.desktop" "$APPDIR/usr/share/applications/"
install -m644 "$ROOT/packaging/linux/org.bennas.opensurround.metainfo.xml" "$APPDIR/usr/share/metainfo/"
python3 "$ROOT/packaging/icon.py" "$APPDIR/icons" 256
install -Dm644 "$APPDIR/icons/icon-256.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/org.bennas.opensurround.png"
cp "$APPDIR/icons/icon-256.png" "$APPDIR/org.bennas.opensurround.png"
rm -rf "$APPDIR/icons"
cp "$APPDIR/usr/share/applications/org.bennas.opensurround.desktop" "$APPDIR/"
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/open-surround" "$@"
RUN
chmod +x "$APPDIR/AppRun"
mkdir -p "$OUT"
ARCH=x86_64 appimagetool --no-appstream "$APPDIR" "$OUT/Open-Surround-$VERSION-x86_64.AppImage"
