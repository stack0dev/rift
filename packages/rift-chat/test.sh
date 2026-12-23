#!/bin/sh
# Checks on a Mac with a Metal device. Opens no window and uses no key: the server is a program.
set -eu
cd "$(dirname "$0")/../.."
. packages/rift-chat/packages.sh
rift=${RIFT:-rift}
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" check $packages
"$rift" run --entry check_chat.main $packages
