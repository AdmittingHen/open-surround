#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Package Open Surround for macOS (plan 18): Open Surround.app + the
# OpenSurround.driver audio plug-in in one .pkg, shipped inside a .dmg with
# an uninstaller. Unsigned (ad-hoc signatures only): first launch needs
# right-click → Open, as the README explains.
#
# usage: package.sh VERSION APP_BINARY DRIVER_DIR OUT_DIR
set -euo pipefail
VERSION="$1"; BIN="$2"; DRIVER="$3/OpenSurround.driver"; OUT="$4"
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

APP="$WORK/app-root/Open Surround.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/open-surround"
chmod +x "$APP/Contents/MacOS/open-surround"
sed "s/@VERSION@/$VERSION/g" "$HERE/Info.plist" > "$APP/Contents/Info.plist"

# Icon.
python3 "$HERE/../icon.py" "$WORK/icons" 16 32 64 128 256 512 1024
mkdir -p "$WORK/OpenSurround.iconset"
for s in 16 32 128 256 512; do
  cp "$WORK/icons/icon-$s.png" "$WORK/OpenSurround.iconset/icon_${s}x${s}.png"
  cp "$WORK/icons/icon-$((s * 2)).png" "$WORK/OpenSurround.iconset/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$WORK/OpenSurround.iconset" -o "$APP/Contents/Resources/OpenSurround.icns"
cp "$HERE/../../LICENSE" "$APP/Contents/Resources/LICENSE.txt"
cp "$HERE/../../THIRD_PARTY_NOTICES.md" "$APP/Contents/Resources/"
codesign --force --deep --sign - "$APP"

# Component packages.
mkdir -p "$WORK/driver-root"
cp -R "$DRIVER" "$WORK/driver-root/"
pkgbuild --root "$WORK/app-root" --install-location /Applications \
  --identifier org.bennas.opensurround --version "$VERSION" \
  "$WORK/app.pkg"
pkgbuild --root "$WORK/driver-root" --install-location /Library/Audio/Plug-Ins/HAL \
  --identifier org.bennas.opensurround.driver --version "$VERSION" \
  --scripts "$HERE/scripts" \
  "$WORK/driver.pkg"

sed "s/@VERSION@/$VERSION/g" "$HERE/distribution.xml" > "$WORK/distribution.xml"
mkdir -p "$WORK/resources"
cp "$HERE/welcome.html" "$WORK/resources/"
cp "$HERE/../../LICENSE" "$WORK/resources/LICENSE.txt"
mkdir -p "$OUT"
PKG="$OUT/Open-Surround-$VERSION-macOS.pkg"
productbuild --distribution "$WORK/distribution.xml" --package-path "$WORK" \
  --resources "$WORK/resources" "$PKG"

# Disk image: installer + uninstaller + read-me.
mkdir -p "$WORK/dmg"
cp "$PKG" "$WORK/dmg/Install Open Surround.pkg"
cp "$HERE/uninstall.command" "$WORK/dmg/Uninstall Open Surround.command"
chmod +x "$WORK/dmg/Uninstall Open Surround.command"
cp "$HERE/README-macOS.txt" "$WORK/dmg/Read Me.txt"
hdiutil create -volname "Open Surround $VERSION" -srcfolder "$WORK/dmg" \
  -ov -format UDZO "$OUT/Open-Surround-$VERSION-macOS.dmg" >/dev/null
echo "Built $PKG and $OUT/Open-Surround-$VERSION-macOS.dmg"
