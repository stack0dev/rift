#!/bin/sh
# Uses the app in a window for a few seconds. Needs a display that is awake.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
packages="packages/rift-ui packages/rift-native packages/rift-ui-native packages/rift-sheet"
sh packages/rift-native/build.sh
xcrun clang -O1 -fobjc-arc -Wall -Wextra -Werror -mmacosx-version-min=14.0 -dynamiclib -framework AppKit \
  packages/rift-sheet/window_user.m -o target/rift-native/window_user.dylib
folder=$(mktemp -d "$PWD/target/rift-native/sheets.XXXXXXXX")
file="$folder/new folder/sheets.json"
trap 'test ! -e "$file" || unlink "$file"; test ! -d "$folder/new folder" || rmdir "$folder/new folder"; rmdir "$folder"' EXIT
SHEETS_FILE="$file" DYLD_LIBRARY_PATH="$PWD/target/rift-native" DYLD_INSERT_LIBRARIES="$PWD/target/rift-native/window_user.dylib" \
  "$rift" run --entry sheets.main $packages -- "$file"
has() {
  grep -qF "$1" "$file" || { echo "failed: $2"; cat "$file"; exit 1; }
  echo "ok: $2"
}
has '[11,0,"Ski pass"]' "typed text is in the file"
has '[11,1,"=SUM(G2:G4)"' "a formula takes references from the pointer"
has '[0,200]' "a column gets the width of a drag"
has '[12,0,"last"]' "the last change is saved when the window closes"
