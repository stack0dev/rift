#!/bin/sh
# Plays the game in a window for about a second. Needs a display that is awake.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
sh packages/rift-native/build.sh
xcrun clang -O1 -fobjc-arc -Wall -Wextra -Werror -mmacosx-version-min=14.0 -dynamiclib -framework AppKit \
  packages/rift-engine-native/window_user.m -o target/rift-native/engine_user.dylib
DYLD_LIBRARY_PATH="$PWD/target/rift-native" DYLD_INSERT_LIBRARIES="$PWD/target/rift-native/engine_user.dylib" \
  "$rift" run --entry check_window.main packages/rift-engine packages/rift-native packages/rift-engine-native
