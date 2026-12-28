#!/usr/bin/env bash
# Builds the app the live tests drive, for the simulator, into OUT/InputFixture.app.
# Usage: build.sh OUT
set -euo pipefail
cd "$(dirname "$0")"
app=$1/InputFixture.app
mkdir -p "$app"
xcrun --sdk iphonesimulator clang -arch arm64 -mios-simulator-version-min=17.0 -fobjc-arc -O1 -c app.m -o "$1/app.o"
xcrun --sdk iphonesimulator swiftc -target arm64-apple-ios17.0-simulator -parse-as-library -O \
  screen.swift gestures.swift "$1/app.o" -framework UIKit -framework QuartzCore -framework UserNotifications \
  -framework WebKit -framework SafariServices -framework AuthenticationServices \
  -framework PhotosUI -framework MapKit -o "$app/InputFixture"
cp Info.plist "$app/"
codesign -s - -f "$app" 2>/dev/null
