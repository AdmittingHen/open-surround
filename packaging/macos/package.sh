#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Package Open Surround for macOS (plan 18): Open Surround.app + the
# OpenSurround.driver audio plug-in in one .pkg, shipped inside a .dmg with
# an uninstaller. Unsigned (ad-hoc signatures only): first launch needs
# right-click → Open, as the README explains.
#
# usage: package.sh VERSION APP_BINARY DRIVER_DIR OUT_DIR
# With OPENSURROUND_CHANNEL=beta it builds "Open Surround Beta.app"
# (bundle id org.bennas.opensurround.beta), which installs next to the
# regular app and shares its audio driver and settings.
set -euo pipefail
VERSION="$1"; BIN="$2"; DRIVER="$3/OpenSurround.driver"; OUT="$4"
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ "${OPENSURROUND_CHANNEL:-}" = beta ]; then
  NAME="Open Surround Beta"; ID="org.bennas.opensurround.beta"; FILE="Open-Surround-Beta"
else
  NAME="Open Surround"; ID="org.bennas.opensurround"; FILE="Open-Surround"
fi
# Names in the template files, for this channel.
rename() {
  sed -e "s/@VERSION@/$VERSION/g" \
      -e "s/Open Surround\.app/$NAME.app/g" \
      -e "s/<string>Open Surround<\/string>/<string>$NAME<\/string>/g" \
      -e "s/org\.bennas\.opensurround\([\"<]\)/$ID\1/g" \
      -e "s/--forget org\.bennas\.opensurround /--forget $ID /" \
      -e "s/removes Open Surround and/removes $NAME and/" \
      -e "s/<title>Open Surround /<title>$NAME /" \
      -e "s/title=\"Open Surround\"/title=\"$NAME\"/" \
      -e "s/tell application \"Open Surround\"/tell application \"$NAME\"/" \
      -e "s/LaunchAgents\/Open Surround\.plist/LaunchAgents\/$NAME.plist/" \
      "$1"
}

APP="$WORK/app-root/$NAME.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/open-surround"
chmod +x "$APP/Contents/MacOS/open-surround"
rename "$HERE/Info.plist" > "$APP/Contents/Info.plist"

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
  --identifier "$ID" --version "$VERSION" \
  "$WORK/app.pkg"
pkgbuild --root "$WORK/driver-root" --install-location /Library/Audio/Plug-Ins/HAL \
  --identifier org.bennas.opensurround.driver --version "$VERSION" \
  --scripts "$HERE/scripts" \
  "$WORK/driver.pkg"

rename "$HERE/distribution.xml" > "$WORK/distribution.xml"
mkdir -p "$WORK/resources"
cp "$HERE/welcome.html" "$WORK/resources/"
cp "$HERE/../../LICENSE" "$WORK/resources/LICENSE.txt"
mkdir -p "$OUT"
PKG="$OUT/$FILE-$VERSION-macOS.pkg"
productbuild --distribution "$WORK/distribution.xml" --package-path "$WORK" \
  --resources "$WORK/resources" "$PKG"

# Disk image: installer + uninstaller + read-me.
mkdir -p "$WORK/dmg"
cp "$PKG" "$WORK/dmg/Install $NAME.pkg"
rename "$HERE/uninstall.command" > "$WORK/dmg/Uninstall $NAME.command"
chmod +x "$WORK/dmg/Uninstall $NAME.command"
cp "$HERE/README-macOS.txt" "$WORK/dmg/Read Me.txt"
hdiutil create -volname "$NAME $VERSION" -srcfolder "$WORK/dmg" \
  -ov -format UDZO "$OUT/$FILE-$VERSION-macOS.dmg" >/dev/null
echo "Built $PKG and $OUT/$FILE-$VERSION-macOS.dmg"
