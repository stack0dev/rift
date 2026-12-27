#!/bin/sh
# Builds the shore for a web page. The argument is the folder that gets the files, which any web server can give out:
# sh packages/rift-world/build_web.sh target/shore-web
# The first time, it also makes shore.bin, which has the land, the plants, and the traveller. BAKE=1 makes it again.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=${1:-target/shore-web}
own=packages/rift-world
packages="$own packages/rift-film packages/rift-ui packages/rift-native"
mkdir -p "$out/shaders"
if [ ! -f "$out/shore.bin.gz" ] || [ -n "${BAKE:-}" ]; then
  sh packages/rift-native/build.sh
  DYLD_LIBRARY_PATH="$PWD/target/rift-native" "$rift" run --entry bake.main $packages -- "$out/shore.bin"
  gzip -9 -f "$out/shore.bin"
fi
"$rift" build $packages --wasm --js --entry shore -o "$out/shore.wasm"
mv "$out/shore.mjs" "$out/shore-app.mjs"
cp $own/web/host.mjs $own/web/shore.mjs $own/web/index.html "$out"
cp $own/shaders/*.wgsl "$out/shaders"
