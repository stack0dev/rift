#!/bin/sh
# Checks that open windows for a few seconds. Needs a display that is awake, with no full-screen app in front:
# macOS says that a covered window is hidden, and a hidden window does not draw.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
xcrun clang -O1 -g -fsanitize=address,undefined -fobjc-arc -fobjc-arc-exceptions -Wall -Wextra -Werror \
  -mmacosx-version-min=14.0 -framework AppKit -framework Metal -framework QuartzCore -framework ImageIO \
  -framework CoreGraphics -framework CoreText -framework Security -framework Carbon \
  -framework Accelerate -framework AVFoundation -framework MetalPerformanceShaders -framework CoreMedia -framework CoreVideo packages/rift-native/shim/window_check.m \
  packages/rift-native/shim/rift_native_macos.m -o target/rift-native/window_check
target/rift-native/window_check
trace=$(mktemp "$PWD/target/rift-native/trace.XXXXXXXX")
trap 'unlink "$trace"' EXIT
live=$("$rift" run --record "$trace" --entry bench.session packages/rift-native)
again=$(env -u DYLD_LIBRARY_PATH "$rift" run --replay "$trace" --entry bench.session packages/rift-native)
test "$live" = "$again"
echo "ok: a session of 60 frames replays with no shim ($(($(wc -c < "$trace") / 1024)) KB of trace)"
