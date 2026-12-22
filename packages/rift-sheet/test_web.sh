#!/bin/sh
# Builds the web page and uses its functions in Node.js. Also writes the page that compares WebGPU
# with the CPU renderer, for a browser to open. The argument is the folder of the build.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=${1:-target/sheets-web}
packages="packages/rift-ui packages/rift-native packages/rift-ui-native packages/rift-sheet"
RIFT="$rift" sh packages/rift-sheet/build_web.sh "$out"
node packages/rift-sheet/web/check.mjs "$out"
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
"$rift" run --entry check_page.main $packages -- "$out/geist.ttf" "$out"
cp packages/rift-sheet/web/check.html "$out"
echo "Open check.html of $out in a browser to compare the pixels."
