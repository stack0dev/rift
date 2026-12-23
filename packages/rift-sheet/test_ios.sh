#!/bin/sh
# Builds the app for iOS and starts it in a new simulator, which the script deletes. The argument
# is a file for a picture of the screen. Needs Xcode with an iOS simulator.
set -eu
cd "$(dirname "$0")/../.."
picture=${1:-target/ios-test/screen.png}
packages="packages/rift-ui packages/rift-native packages/rift-ui-native packages/rift-sheet"
export OUT=target/ios-test
# The build for a device is only compiled: to run it needs a signature.
sh packages/rift-native/build_ios.sh --device "Sheets Device" dev.rift.sheets sheets.phone $packages
sh packages/rift-native/build_ios.sh Sheets dev.rift.sheets sheets.phone $packages
simulator=$(xcrun simctl create "rift test" com.apple.CoreSimulator.SimDeviceType.iPhone-16)
trap 'xcrun simctl shutdown "$simulator" 2> /dev/null || true; xcrun simctl delete "$simulator"' EXIT
xcrun simctl bootstatus "$simulator" -b > /dev/null
xcrun simctl install "$simulator" "$OUT/Sheets.app"
xcrun simctl launch "$simulator" dev.rift.sheets
sleep 3
xcrun simctl io "$simulator" screenshot "$picture" 2> /dev/null
# The app ends when its program returns, with an error or without one.
xcrun simctl spawn "$simulator" launchctl list | grep "UIKitApplication:dev.rift.sheets" > /dev/null ||
  { echo "failed: the app ended"; exit 1; }
echo "ok: the app runs, and $picture has its screen"
