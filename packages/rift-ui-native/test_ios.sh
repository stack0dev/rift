#!/bin/sh
# Runs the jobs of check_jobs.rift and the HTTPS requests of tests/tls/app_https.rift in a new iOS
# simulator, which the script deletes. The argument is a folder for pictures of the screen. Needs
# Xcode with an iOS simulator.
set -eu
cd "$(dirname "$0")/../.."
. packages/rift-ui-native/https_server.sh
pictures=${1:-target/ios-test}
export OUT=target/ios-test
packages="packages/rift-ui packages/rift-native packages/rift-ui-native"
sh packages/rift-native/build_ios.sh Jobs dev.rift.jobs check_jobs.phone $packages
sh packages/rift-native/build_ios.sh Https dev.rift.https app_https.phone $packages \
  packages/rift-web/web_client.rift tests/tls/app_https.rift
work=$(mktemp -d "$PWD/$OUT/https.XXXXXXXX")
simulator=$(xcrun simctl create "rift test" com.apple.CoreSimulator.SimDeviceType.iPhone-16)
trap 'stop_https "$work"; rmdir "$work"
  xcrun simctl shutdown "$simulator" 2> /dev/null || true; xcrun simctl delete "$simulator"' EXIT
xcrun simctl bootstatus "$simulator" -b > /dev/null

# Runs the app NAME with the bundle id ID, prints its report, and sets `report` to the file.
run_app() {
  xcrun simctl install "$simulator" "$OUT/$1.app"
  xcrun simctl launch "$simulator" "$2"
  report=$(xcrun simctl get_app_container "$simulator" "$2" data)/Documents/report.txt
  seconds=0
  while [ ! -e "$report" ] && [ $seconds -lt 30 ]; do
    sleep 1
    seconds=$((seconds + 1))
  done
  xcrun simctl io "$simulator" screenshot "$pictures/$1.png" 2> /dev/null
  cat "$report"
}

run_app Jobs dev.rift.jobs
test "$(grep -c '^ok: ' "$report")" = 6 || { echo "failed: jobs run in an app on iOS"; exit 1; }
echo "ok: jobs run in an app on iOS"
start_https "$work"
export SIMCTL_CHILD_SSL_CERT_FILE="$authority" SIMCTL_CHILD_RIFT_CHECK_URL="https://localhost$https" \
  SIMCTL_CHILD_RIFT_CHECK_WRONG_URL="https://127.0.0.1$https"
run_app Https dev.rift.https
passed_https "$report" "a job loads a page over HTTPS on iOS"
echo "$pictures has a picture of each app"
