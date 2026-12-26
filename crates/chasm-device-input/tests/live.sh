#!/usr/bin/env bash
# Runs tests/live.rs on a simulator made for it, which is deleted afterwards.
# Needs a Mac with Xcode. Opens no window.
#
# Usage: live.sh [--default-set] [--language LANG] [--unfolded] DEVICE_TYPE RUNTIME [TEST_FILTER...]
#   live.sh iPhone-17 iOS-27-3
#   live.sh --language de-DE iPhone-17 iOS-27-3
#   live.sh --unfolded iPhone-Duo iOS-27-3
#   live.sh --default-set iPad-A16 iOS-26-5 text_arrives
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
set_dir=$work/devices
language=
while [[ ${1-} == --* ]]; do
  case $1 in
    --default-set) set_dir= ;;
    --unfolded) export CHASM_LIVE_UNFOLDED=1 ;;
    --language)
      language=${2:?a language, such as de-DE}
      shift
      ;;
    *)
      echo "unknown option $1" >&2
      exit 2
      ;;
  esac
  shift
done
if [[ -n $set_dir ]]; then mkdir "$set_dir"; fi
type=${1:?a device type, such as iPhone-17}
runtime=${2:?a runtime, such as iOS-27-3}
shift 2

simctl() {
  xcrun simctl ${set_dir:+--set "$set_dir"} "$@"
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

tests/fixture/build.sh "$work" &
udid=$(simctl create "Chasm device-input $type" \
  "com.apple.CoreSimulator.SimDeviceType.$type" \
  "com.apple.CoreSimulator.SimRuntime.$runtime")
if [[ -n $language ]]; then
  # Read at boot. The keyboards follow from it.
  devices=${set_dir:-$HOME/Library/Developer/CoreSimulator/Devices}
  preferences=$devices/$udid/data/Library/Preferences
  mkdir -p "$preferences"
  defaults write "$preferences/.GlobalPreferences.plist" AppleLanguages -array "$language"
  defaults write "$preferences/.GlobalPreferences.plist" AppleLocale "${language/-/_}"
fi
simctl bootstatus "$udid" -b >/dev/null
wait $!
simctl install "$udid" "$work/InputFixture.app"

export CHASM_LIVE_UDID=$udid CHASM_LIVE_SET=$set_dir
export CHASM_LIVE_APP=$work/InputFixture.app
# As for a release, the build fails if what runs in the device doesn't compile.
export CHASM_RELEASE=1
cargo test -p chasm-device-input --test live -- --ignored --test-threads=1 "$@"
