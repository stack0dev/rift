#!/bin/sh
# Checks the walker, the camera, and the land, then builds the web page and walks on the shore in Node.js.
# The argument is the folder of the build.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=${1:-target/shore-web}
packages="packages/rift-world packages/rift-film packages/rift-ui packages/rift-native"
"$rift" check $packages
"$rift" run --entry check_world.main $packages
RIFT="$rift" sh packages/rift-world/build_web.sh "$out"
node packages/rift-world/web/check.mjs "$out"
