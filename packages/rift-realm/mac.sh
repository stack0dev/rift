#!/bin/sh
# Flies through a scene in a window on a Mac, or writes a picture of a place: see realm.rift.
#   sh packages/rift-realm/mac.sh SOLID ASSETS SCENE [FILE X HEIGHT Z TURN TILT]
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
sh packages/rift-gpu/build.sh
# A window needs the main thread, and with more threads a task that waited or read a file can go on with another one.
tasks=
if [ $# -eq 3 ]; then tasks="--tasks 1"; fi
DYLD_LIBRARY_PATH="$PWD/target/rift-gpu" exec "$rift" run $tasks --entry realm.main packages/rift-realm packages/rift-gpu -- "$@"
