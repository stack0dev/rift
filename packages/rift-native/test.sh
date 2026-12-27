#!/bin/sh
# Checks on a Mac with a Metal device. Opens no window.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
sh packages/rift-native/build.sh
xcrun clang -O1 -g -fsanitize=address,undefined -fobjc-arc -fobjc-arc-exceptions -Wall -Wextra -Werror \
  -mmacosx-version-min=14.0 -framework AppKit -framework Metal -framework QuartzCore -framework ImageIO \
  -framework CoreGraphics -framework CoreText -framework Security -framework Carbon \
  -framework Accelerate -framework AVFoundation -framework MetalPerformanceShaders -framework CoreMedia -framework CoreVideo packages/rift-native/shim/scene_check.m \
  packages/rift-native/shim/rift_native_macos.m -o target/rift-native/scene_check
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 target/rift-native/scene_check
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" check packages/rift-native
trace=$(mktemp "$PWD/target/rift-native/trace.XXXXXXXX")
trap 'unlink "$trace"' EXIT
"$rift" run --record "$trace" --entry headless_check.main packages/rift-native
# A replay reads the recorded results, so it needs no shim.
env -u DYLD_LIBRARY_PATH "$rift" run --replay "$trace" --entry headless_check.main packages/rift-native > /dev/null
echo "ok: the checks replay with no shim"
