#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Build the "Open Surround" macOS audio driver: a renamed, 12-channel build of
# BlackHole (GPL-3.0, https://github.com/ExistentialAudio/BlackHole), pinned to
# a release tag. The only changes are build-time constants, our own plug-in
# factory UUID (so it never clashes with a real BlackHole install) and our
# icon. Output: $OUT/OpenSurround.driver (ad-hoc signed).
set -euo pipefail

BLACKHOLE_TAG="${BLACKHOLE_TAG:-v0.7.2}"
OUT="${1:-$PWD/dist/macos}"
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

BUNDLE_ID="org.bennas.opensurround.driver"
FACTORY_UUID="7f1c6a52-3b0e-4d9a-9a51-6e0b2c4f8d13"   # ours, not BlackHole's

git clone --quiet --depth 1 --branch "$BLACKHOLE_TAG" \
  https://github.com/ExistentialAudio/BlackHole.git "$WORK/BlackHole"
cd "$WORK/BlackHole"

# Our settings, prepended so no shell quoting of spaces is needed.
{
  echo '/* Open Surround build settings (packaging/macos/build-driver.sh) */'
  echo '#define kDriver_Name "Open Surround"'
  echo '#define kPlugIn_BundleID "'"$BUNDLE_ID"'"'
  echo '#define kPlugIn_Icon "OpenSurround.icns"'
  echo '#define kHas_Driver_Name_Format 0'
  echo '#define kDevice_Name "Open Surround"'
  echo '#define kDevice2_Name "Open Surround Mirror"'
  echo '#define kDevice2_IsHidden 1'
  echo '#define kManufacturer_Name "Open Surround project"'
  echo '#define kNumber_Of_Channels 12'
  echo '#define kSampleRates 44100, 48000, 88200, 96000'
  echo '#define kEnableVolumeControl 0'
  cat BlackHole/BlackHole.c
} > BlackHole/BlackHole.c.new
mv BlackHole/BlackHole.c.new BlackHole/BlackHole.c

# Own plug-in factory UUID.
sed -i '' "s/e395c745-4eea-4d94-bb92-46224221047c/$FACTORY_UUID/g" BlackHole/BlackHole.plist

xcodebuild \
  -project BlackHole.xcodeproj \
  -configuration Release \
  -target BlackHole \
  CONFIGURATION_BUILD_DIR="$WORK/build" \
  PRODUCT_NAME=OpenSurround \
  PRODUCT_BUNDLE_IDENTIFIER="$BUNDLE_ID" \
  MACOSX_DEPLOYMENT_TARGET=15.0 \
  ARCHS="arm64 x86_64" ONLY_ACTIVE_ARCH=NO \
  CODE_SIGN_IDENTITY="" CODE_SIGNING_REQUIRED=NO CODE_SIGNING_ALLOWED=NO \
  | tail -5

DRIVER="$WORK/build/OpenSurround.driver"
test -d "$DRIVER"

# Our icon instead of BlackHole's.
ICONSET="$WORK/OpenSurround.iconset"
python3 "$HERE/../icon.py" "$WORK/icons" 16 32 64 128 256 512 1024
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  cp "$WORK/icons/icon-$s.png" "$ICONSET/icon_${s}x${s}.png"
  cp "$WORK/icons/icon-$((s * 2)).png" "$ICONSET/icon_${s}x${s}@2x.png"
done
rm -f "$DRIVER/Contents/Resources/BlackHole.icns"
iconutil -c icns "$ICONSET" -o "$DRIVER/Contents/Resources/OpenSurround.icns"

# The source we built from, for the GPL.
{
  echo "Built from BlackHole $BLACKHOLE_TAG ($(git rev-parse HEAD))"
  echo "https://github.com/ExistentialAudio/BlackHole (GPL-3.0)"
  echo "Changes: build constants and plug-in factory UUID, see"
  echo "https://github.com/AdmittingHen/open-surround/blob/main/packaging/macos/build-driver.sh"
} > "$DRIVER/Contents/Resources/SOURCE.txt"
cp LICENSE "$DRIVER/Contents/Resources/LICENSE-BlackHole.txt"

# Ad-hoc signature: coreaudiod only loads signed plug-ins on Apple silicon.
codesign --force --deep --sign - "$DRIVER"

mkdir -p "$OUT"
rm -rf "$OUT/OpenSurround.driver"
cp -R "$DRIVER" "$OUT/"
echo "Built $OUT/OpenSurround.driver"
lipo -info "$OUT/OpenSurround.driver/Contents/MacOS/OpenSurround" || true
