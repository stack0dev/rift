#!/bin/sh
# Builds a world for a web page. The arguments are the world, which is a folder in `worlds`, and the folder that gets the
# files, which any web server can give out:
# sh packages/rift-world/build_web.sh shore target/shore-web
# The first time, it also makes world.bin.gz, which has the land, the plants, and the traveller. BAKE=1 makes it again.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
world=${1:?the first argument is the world: shore or hills}
out=${2:-target/$world-web}
own=packages/rift-world
packages="$own packages/rift-film packages/rift-ui packages/rift-gpu packages/rift-native"
if [ ! -f "$own/worlds/$world/page.sh" ]; then
  echo "There is no world with the name $world." >&2
  exit 1
fi
. "$own/worlds/$world/page.sh"
mkdir -p "$out/shaders"
if [ ! -f "$out/world.bin.gz" ] || [ -n "${BAKE:-}" ]; then
  sh packages/rift-native/build.sh
  DYLD_LIBRARY_PATH="$PWD/target/rift-native" "$rift" run --entry "$world.main" $packages -- "$out/world.bin"
  gzip -9 -n -f "$out/world.bin"
fi
"$rift" build $packages --wasm --js --entry world -o "$out/world.wasm"
mv "$out/world.mjs" "$out/world-app.mjs"
"$rift" build $packages --wasm --js --entry sound -o "$out/sound.wasm"
mv "$out/sound.mjs" "$out/sound-app.mjs"
cp packages/rift-gpu/web/host.mjs $own/steps.bin "$out"
# A shader is the shared part and the part of the world.
for part in paint land things water air; do
  cat "$own/shaders/$part.wgsl" "$own/worlds/$world/$part.wgsl" > "$out/shaders/$part.wgsl"
done
cat $own/shaders/common.wgsl "$own/worlds/$world/light.wgsl" > "$out/shaders/common.wgsl"
cp $own/shaders/after.wgsl "$out/shaders"
# Each address in the page has the number of the build, so files that a browser or a server kept from an older build are
# not mixed with the new ones.
build=$(cat "$out/world.bin.gz" "$out/world.wasm" "$out/world-app.mjs" "$out/sound.wasm" "$out/sound-app.mjs" "$out/steps.bin" "$out/host.mjs" "$out"/shaders/*.wgsl $own/web/world.mjs $own/web/sound.mjs $own/web/sound-worker.mjs $own/web/speed.mjs $own/web/index.html | cksum | cut -d ' ' -f 1)
for part in world sound sound-worker speed; do
  sed -e "s/@BUILD@/$build/" $own/web/$part.mjs > "$out/$part.mjs"
done
sed -e "s/@BUILD@/$build/" -e "s/@TITLE@/$title/" -e "s/@LABEL@/$label/" -e "s/@COLOR@/$color/" -e "s/@BEHIND@/$behind/" $own/web/index.html > "$out/index.html"
