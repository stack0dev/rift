#!/bin/sh
# Uses the app in a window for some seconds. Needs a display that is awake. The server is a program,
# so the test uses no key. With a folder as the argument, the test writes pictures of the window there.
set -eu
cd "$(dirname "$0")/../.."
. packages/rift-chat/packages.sh
. packages/rift-chat/server.sh
rift=${RIFT:-rift}
sh packages/rift-native/build.sh
library="$PWD/target/rift-native"
xcrun clang -O1 -fobjc-arc -Wall -Wextra -Werror -mmacosx-version-min=14.0 -dynamiclib -framework AppKit \
  packages/rift-chat/window_user.m -o "$library/chat_user.dylib"
work=$(mktemp -d "$library/chat.XXXXXXXX")
trap 'stop_server "$work"; test ! -e "$work/chats.json" || unlink "$work/chats.json"; rmdir "$work"' EXIT
start_server "$work" 5
if test $# -gt 0; then mkdir -p "$1"; export CHATS_PICTURES="$1"; fi
CHATS_FILE="$work/chats.json" DYLD_LIBRARY_PATH="$library" DYLD_INSERT_LIBRARIES="$library/chat_user.dylib" \
  "$rift" run --entry chats.main $packages -- "$work/chats.json"
echo "ok: the window closes"
