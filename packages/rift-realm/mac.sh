#!/bin/sh
# Flies through a scene in a window on a Mac, or writes a picture of a place: see realm.rift.
#   sh packages/rift-realm/mac.sh SOLID ASSETS SCENE [FILE X HEIGHT Z TURN TILT]
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
sh packages/rift-gpu/build.sh
DYLD_LIBRARY_PATH="$PWD/target/rift-gpu" exec "$rift" run --entry realm.main packages/rift-realm packages/rift-gpu -- "$@"
