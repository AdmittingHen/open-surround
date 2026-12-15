#!/bin/sh
# Remove Open Surround and its audio device.
echo "This removes Open Surround and its audio device. Your password is needed."
pgrep -x open-surround >/dev/null && osascript -e 'tell application "Open Surround" to quit' 2>/dev/null
sudo rm -rf "/Applications/Open Surround.app" "/Library/Audio/Plug-Ins/HAL/OpenSurround.driver"
rm -f "$HOME/Library/LaunchAgents/Open Surround.plist" "$HOME/Library/LaunchAgents/org.bennas.opensurround.plist"
sudo pkgutil --forget org.bennas.opensurround >/dev/null 2>&1
sudo pkgutil --forget org.bennas.opensurround.driver >/dev/null 2>&1
sudo launchctl kickstart -k system/com.apple.audio.coreaudiod 2>/dev/null || sudo killall coreaudiod
echo "Done. Your settings are kept in ~/Library/Application Support/org.bennas.opensurround (delete that folder to remove them)."
