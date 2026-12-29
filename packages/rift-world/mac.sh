#!/bin/sh
# Walks in a world in a window on a Mac: sh packages/rift-world/mac.sh target/hills-web
# With a file, an x, a z, and a turn after the folder, it writes a picture of that place and opens no window.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
folder=${1:?the first argument is the folder that build_web.sh wrote}
sh packages/rift-gpu/build.sh
[ -f "$folder/world.bin" ] || gunzip -k "$folder/world.bin.gz"
DYLD_LIBRARY_PATH="$PWD/target/rift-gpu" exec "$rift" run --entry mac_world.main packages/rift-world packages/rift-gpu packages/rift-film packages/rift-ui packages/rift-native -- "$@"
