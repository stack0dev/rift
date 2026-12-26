#!/bin/sh
# Checks on a Mac whose GPU can trace rays. Opens no window.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
export RIFT="$rift"
packages="packages/rift-ui packages/rift-native packages/rift-film"
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" check $packages
folder=$(mktemp -d "$PWD/target/rift-native/film.XXXXXXXX")
clean() {
  for f in "$folder"/*.mp4 "$folder"/*.png "$folder"/*.wav "$folder"/*.pieces/*.mp4 "$folder"/voices/*/*; do test ! -f "$f" || unlink "$f"; done
  for d in "$folder"/*.pieces "$folder"/voices/* "$folder"/voices "$folder"; do test ! -d "$d" || rmdir "$d"; done
}
trap clean EXIT
MTL_DEBUG_LAYER=1 "$rift" run --entry check_film.main $packages -- "$folder"
test "$(ls -A "$folder" | tr '\n' ' ')" = "again.mp4 again.mp4.pieces check.mp4 check.mp4.pieces check.png edited.mp4 edited.mp4.pieces odd.mp4.pieces page.mp4 page.mp4.pieces shaky.mp4 shaky.mp4.pieces sides.mp4 sides.mp4.pieces voices " || { echo "failed: files are left"; ls -A "$folder"; exit 1; }
echo "ok: no other file is left"
# Every scene of the launch film, wide and tall.
"$rift" run --entry launch.main $packages -- sheet "$folder/launch.png" 22
"$rift" run --entry launch.main $packages -- sheet "$folder/launch.png" 22 tall
echo "ok: the launch film draws in both forms"
"$rift" run --entry glow.main $packages -- sheet "$folder/launch.png" 22
echo "ok: the film of 20 seconds draws"
"$rift" run --entry epic.main $packages -- sheet "$folder/launch.png" 44
echo "ok: the film of the 1980s draws"
sh packages/rift-film/film.sh packages/rift-film/spot.rift sheet "$folder/launch.png" 12
sh packages/rift-film/film.sh packages/rift-film/spot.rift check
echo "ok: the ad of the guide draws"
sh packages/rift-film/film.sh packages/rift-film/spot.rift still 4.8 "$folder/launch.png" --set accent=2f7cff --set "button=Get it.png"
! sh packages/rift-film/film.sh packages/rift-film/spot.rift check --set color=2f7cff 2>&1 | grep -v "It has button=Try it today, accent=ff5a36" | grep -q .
echo "ok: the command line changes the ad"
export RIFT_FILM_VOICES="$folder/voices"
mkdir -p "$RIFT_FILM_VOICES"
sh packages/rift-film/film.sh packages/rift-film/told.rift sheet "$folder/launch.png" 6 | grep -q "^reading 3 lines"
sh packages/rift-film/film.sh packages/rift-film/told.rift sheet "$folder/launch.png" 6 | { ! grep -q "^reading"; }
echo "ok: a script makes a film, and is read once"
