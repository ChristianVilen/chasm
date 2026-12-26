#!/usr/bin/env bash
# Runs tests/live.rs on a simulator made for it, which is deleted afterwards.
# Needs a Mac with Xcode. Opens no window.
#
# Usage: live.sh DEVICE_TYPE RUNTIME [TEST_FILTER...]
#   live.sh iPhone-17 iOS-27-3
set -euo pipefail
cd "$(dirname "$0")/.."
type=${1:?a device type, such as iPhone-17}
runtime=${2:?a runtime, such as iOS-27-3}
shift 2

work=$(mktemp -d)
mkdir "$work/devices"
simctl() {
  xcrun simctl --set "$work/devices" "$@"
}

udid=
cleanup() {
  if [[ -n $udid ]]; then
    simctl shutdown "$udid" 2>/dev/null || true
    simctl delete "$udid" || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

tests/fixture/build.sh "$work"
udid=$(simctl create "Chasm device-probe $type" \
  "com.apple.CoreSimulator.SimDeviceType.$type" \
  "com.apple.CoreSimulator.SimRuntime.$runtime")
simctl bootstatus "$udid" -b >/dev/null
simctl install "$udid" "$work/ProbeFixture.app"

export CHASM_LIVE_UDID=$udid CHASM_LIVE_SET=$work/devices
# As for a release, the build fails if what runs in the device doesn't compile.
export CHASM_RELEASE=1
cargo test -p chasm-device-probe --test live -- --ignored --test-threads=1 "$@"
