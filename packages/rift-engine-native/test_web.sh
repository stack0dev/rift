#!/bin/sh
# Builds the web page and plays the game in Node.js. Also writes the page that compares WebGPU
# with Metal, for a browser to open. The argument is the folder of the build.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=${1:-target/runner-web}
packages="packages/rift-engine packages/rift-native packages/rift-engine-native"
RIFT="$rift" sh packages/rift-engine-native/build_web.sh "$out"
node packages/rift-engine-native/web/check.mjs "$out"
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" run --entry check_play_page.main $packages -- "$out"
cp packages/rift-engine-native/web/check.html "$out"
echo "Open check.html of $out in a browser to compare the pixels."
