#!/bin/sh
# Builds the game for a web page. The argument is the folder that gets the files, which any web
# server can give out: sh packages/rift-engine-native/build_web.sh target/runner-web
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=${1:-target/runner-web}
packages="packages/rift-engine packages/rift-native packages/rift-engine-native"
mkdir -p "$out"
"$rift" build $packages --wasm --js --entry play_page -o "$out/game.wasm"
cp packages/rift-native/web/gpu.mjs packages/rift-engine-native/web/play.mjs packages/rift-engine-native/web/index.html "$out"
