#!/usr/bin/env bash
# Builds the app the live tests load the probe into, into OUT/ProbeFixture.app.
# Usage: build.sh OUT
set -euo pipefail
cd "$(dirname "$0")"
app=$1/ProbeFixture.app
mkdir -p "$app"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 -g \
  -framework UIKit -framework CoreGraphics app.m -o "$app/ProbeFixture"
cp Info.plist "$app/"
codesign -s - -f "$app" 2>/dev/null
