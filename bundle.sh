#!/bin/sh
# Wrap the release binary in a minimal maser.app: macOS only shows the Location, Camera and
# Microphone permission prompts to bundled apps. Run target/release/maser.app (or its inner binary).
set -e
cd "$(dirname "$0")"
APP=target/release/maser.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/maser "$APP/Contents/MacOS/maser"
cp Info.plist "$APP/Contents/Info.plist"
[ -f assets/icon.icns ] && cp assets/icon.icns "$APP/Contents/Resources/icon.icns"
codesign -s - -f "$APP" >/dev/null 2>&1
echo "$APP"
