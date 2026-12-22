#!/bin/sh
# Checks on a Mac with a Metal device. Opens no window.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
packages="packages/rift-ui packages/rift-native packages/rift-ui-native packages/rift-sheet"
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" check $packages
"$rift" run --entry check_sheet.main $packages
