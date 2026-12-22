#!/bin/sh
# Checks on a Mac with a Metal device. Opens no window.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" check packages/rift-ui packages/rift-native packages/rift-ui-native
"$rift" run --entry check_gpu.main packages/rift-ui packages/rift-native packages/rift-ui-native
