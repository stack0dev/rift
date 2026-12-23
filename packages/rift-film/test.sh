#!/bin/sh
# Checks on a Mac whose GPU can trace rays. Opens no window.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
packages="packages/rift-ui packages/rift-native packages/rift-film"
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" check $packages
folder=$(mktemp -d "$PWD/target/rift-native/film.XXXXXXXX")
trap 'for f in check.mp4 check.png launch.png; do test ! -e "$folder/$f" || unlink "$folder/$f"; done; rmdir "$folder"' EXIT
MTL_DEBUG_LAYER=1 "$rift" run --entry check_film.main $packages -- "$folder"
test "$(ls -A "$folder" | tr '\n' ' ')" = "check.mp4 check.png " || { echo "failed: files are left"; ls -A "$folder"; exit 1; }
echo "ok: no other file is left"
# Every scene of the launch film, wide and tall.
"$rift" run --entry launch.main $packages -- sheet "$folder/launch.png" 22
"$rift" run --entry launch.main $packages -- sheet "$folder/launch.png" 22 tall
echo "ok: the launch film draws in both forms"
"$rift" run --entry glow.main $packages -- sheet "$folder/launch.png" 22
echo "ok: the film of 20 seconds draws"
