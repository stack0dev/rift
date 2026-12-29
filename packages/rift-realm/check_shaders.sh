#!/bin/sh
# Turns the shaders of rift-realm into Metal and compiles them. Needs a Mac with the Metal tools of Xcode.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=target/realm-shaders
mkdir -p "$out"
failed=0
# Each line has the parts of a shader. The renderer puts the same parts together: see `shaders` in render.rift.
while read -r parts; do
  set --
  for part in $parts; do set -- "$@" "packages/rift-realm/shaders/$part.wgsl"; done
  own=${parts##* }
  "$rift" run --entry translate.main packages/rift-gpu -- "$@" > "$out/body"
  cat packages/rift-gpu/shim/prelude.metal.h "$out/body" > "$out/$own.metal"
  if xcrun metal -std=metal3.1 -Wno-unused -c "$out/$own.metal" -o "$out/$own.air" 2> "$out/errors"; then
    echo "ok: $own"
  else
    echo "$own"
    grep -A 2 "error:" "$out/errors" | head -20
    failed=1
  fi
done < packages/rift-realm/shaders/parts.txt
exit $failed
