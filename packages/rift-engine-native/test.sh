#!/bin/sh
# Checks on a Mac with a Metal device. Opens no window.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
packages="packages/rift-engine packages/rift-native packages/rift-engine-native"
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" check $packages
"$rift" run --entry check_stage.main $packages
