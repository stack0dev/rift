#!/bin/sh
# Checks the walker, the camera, and the land, then builds the web page of a world and walks in it in Node.js.
# The arguments are the world and the folder of the build.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
world=${1:?the first argument is the world: shore or hills}
out=${2:-target/$world-web}
packages="packages/rift-world packages/rift-film packages/rift-ui packages/rift-gpu packages/rift-native"
"$rift" check $packages
"$rift" run --entry check_world.main $packages
RIFT="$rift" sh packages/rift-world/build_web.sh "$world" "$out"
. packages/rift-world/worlds/$world/page.sh
node packages/rift-world/web/check.mjs "$out" $open
