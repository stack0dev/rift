#!/bin/sh
# Turns models that fetch.py loaded into files for the renderer. A model whose file is newer than its glTF file stays.
#   sh packages/rift-realm/bake.sh ASSETS OUT MOST NAME...
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
assets=$1 out=$2 most=$3
shift 3
mkdir -p "$out"
for name in "$@"; do
  if [ "$out/$name.solid" -nt "$assets/$name/$name.gltf" ] && [ -z "${AGAIN:-}" ]; then continue; fi
  "$rift" run --entry bake.main packages/rift-realm packages/rift-gpu -- "$assets/$name" "$name.gltf" "$out/$name.solid" "$most"
done
