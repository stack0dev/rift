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
packages="$own packages/rift-film packages/rift-ui packages/rift-native"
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
cp $own/web/host.mjs $own/web/world.mjs "$out"
sed -e "s/@TITLE@/$title/" -e "s/@LABEL@/$label/" -e "s/@COLOR@/$color/" -e "s/@BEHIND@/$behind/" $own/web/index.html > "$out/index.html"
# A shader is the shared part and the part of the world.
for part in paint land things water air; do
  cat "$own/shaders/$part.wgsl" "$own/worlds/$world/$part.wgsl" > "$out/shaders/$part.wgsl"
done
cat $own/shaders/common.wgsl "$own/worlds/$world/light.wgsl" > "$out/shaders/common.wgsl"
cp $own/shaders/after.wgsl "$out/shaders"
