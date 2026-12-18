#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Relabel this checkout's Linux packaging as "Open Surround Beta": the menu
# entry, the app-store name and the Flatpak branch. Used by the beta
# installers and the open-surround-beta Arch package. Also build with
# OPENSURROUND_CHANNEL=beta so the app itself says Beta.
set -euo pipefail
cd "$(dirname "$0")"
sed -i 's/^Name=Open Surround$/Name=Open Surround Beta/' org.bennas.opensurround.desktop
sed -i 's|<name>Open Surround</name>|<name>Open Surround Beta</name>|' org.bennas.opensurround.metainfo.xml
m=flatpak/org.bennas.opensurround.yml
grep -q '^branch:' "$m" || sed -i 's/^app-id: org.bennas.opensurround$/&\nbranch: beta/' "$m"
grep -q 'OPENSURROUND_CHANNEL' "$m" || sed -i 's/^        CARGO_NET_OFFLINE: .true.$/&\n        OPENSURROUND_CHANNEL: beta/' "$m"
