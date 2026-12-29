#!/bin/sh
# Turns the shaders of rift-world into Metal and compiles them. Needs a Mac with the Metal tools of Xcode.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=target/rift-gpu/shaders
mkdir -p "$out"
world=packages/rift-world
failed=0
for own in hills shore; do
  for part in paint land things water air after; do
    set -- "$world/shaders/common.wgsl" "$world/worlds/$own/light.wgsl" "$world/shaders/$part.wgsl"
    if [ -f "$world/worlds/$own/$part.wgsl" ]; then set -- "$@" "$world/worlds/$own/$part.wgsl"; fi
    "$rift" run --entry translate.main packages/rift-gpu -- "$@" > "$out/body"
    cat packages/rift-gpu/shim/prelude.metal.h "$out/body" > "$out/$own-$part.metal"
    if xcrun metal -std=metal3.1 -Werror -Wno-unused -c "$out/$own-$part.metal" -o "$out/$own-$part.air" 2> "$out/errors"; then
      echo "ok: $own $part"
    else
      grep -A 2 "error:" "$out/errors" | head -20
      failed=1
    fi
  done
done
exit $failed
