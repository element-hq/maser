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
# The version the updater compares (src/update.rs): the release's tag in CI, else the crate's.
V=${MASER_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}
plutil -replace CFBundleShortVersionString -string "$V" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$V" "$APP/Contents/Info.plist"
# "About maser" (the standard panel) shows the icon, the version and this line: when it was built.
plutil -replace NSHumanReadableCopyright -string "Released $(date '+%-d %B %Y')" "$APP/Contents/Info.plist"
# The icon (Finder, and the About panel), from the PNG the Dock icon is set from.
sips -s format icns assets/icon.png --out "$APP/Contents/Resources/icon.icns" >/dev/null
codesign -s - -f "$APP" >/dev/null 2>&1
echo "$APP"
