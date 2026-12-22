#!/bin/sh
# Runs jobs beside a window for a few seconds. Needs a display that is awake.
set -eu
cd "$(dirname "$0")/../.."
. packages/rift-ui-native/https_server.sh
rift=${RIFT:-rift}
packages="packages/rift-ui packages/rift-native packages/rift-ui-native"
sh packages/rift-native/build.sh
library="$PWD/target/rift-native"
xcrun clang -O1 -fobjc-arc -Wall -Wextra -Werror -mmacosx-version-min=14.0 -dynamiclib -framework AppKit \
  packages/rift-ui-native/window_closer.m -o "$library/libwindow_closer.dylib"
work=$(mktemp -d "$library/jobs.XXXXXXXX")
trap 'stop_https "$work"; for name in trace out error app app.c; do test ! -e "$work/$name" || unlink "$work/$name"; done; rmdir "$work"' EXIT

# Fails unless the file has each check, and none that failed.
passed() {
  test "$(grep -c '^ok: ' "$work/out")" = 6 && ! grep -q '^FAILED' "$work/out" || { echo "failed: $1"; cat "$work/out"; exit 1; }
  echo "ok: $1"
}
DYLD_LIBRARY_PATH="$library" "$rift" run --entry check_jobs.main $packages > "$work/out"
cat "$work/out"
passed "jobs run beside a window"
DYLD_LIBRARY_PATH="$library" "$rift" run --record "$work/trace" --entry check_jobs.main $packages > "$work/out"
passed "jobs run in a recording"
"$rift" run --replay "$work/trace" --entry check_jobs.main $packages > "$work/out"
passed "the recording replays with no window"
LIBRARY_PATH="$library" "$rift" build $packages --entry check_jobs.main --aot-c -o "$work/app" > "$work/error"
DYLD_LIBRARY_PATH="$library" "$work/app" > "$work/out"
passed "jobs run in an app compiled to C"
if DYLD_LIBRARY_PATH="$library" "$rift" run --entry check_jobs.broken $packages > "$work/out" 2> "$work/error"; then
  echo "failed: a run-time error in a job ends the app"
  exit 1
fi
grep -q "check_jobs.divide" "$work/error" || { echo "failed: the error names the job"; cat "$work/error"; exit 1; }
echo "ok: a run-time error in a job ends the app and names the job"

start_https "$work"
export SSL_CERT_FILE="$authority" RIFT_CHECK_URL="https://localhost$https" RIFT_CHECK_WRONG_URL="https://127.0.0.1$https"
https_app="$packages packages/rift-web/web_client.rift tests/tls/app_https.rift"
RIFT_TLS=apple DYLD_LIBRARY_PATH="$library" "$rift" run --entry app_https.main $https_app > "$work/out"
passed_https "$work/out" "a job loads a page over HTTPS"
LIBRARY_PATH="$library" "$rift" build $https_app --entry app_https.main --aot-c -o "$work/app" > "$work/error"
RIFT_TLS=apple DYLD_LIBRARY_PATH="$library" "$work/app" > "$work/out"
passed_https "$work/out" "a job of an app compiled to C loads a page over HTTPS"
