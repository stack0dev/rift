#!/bin/sh
# Builds the models that rift-realm makes in code: bushes, the gate and the wall, the old tree,
# the leafy trees, the cliffs, the castle, and the land of the valley. ASSETS and SOLID as for bake.sh.
#   sh packages/rift-realm/build.sh ASSETS SOLID
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
assets=$1 out=$2
mkdir -p "$out"
make() {
  "$rift" run --entry "$1.main" packages/rift-realm packages/rift-gpu -- "$assets/$2" "$out/$3.solid"
}
# The tree uses the pictures that `leaves` draws.
make leaves leaves leaves
make stone rock_boulder_dry gate
make oldtree bark_willow_02 oldtree
make crown bark_brown_02 crown
make cliff rock_boulder_dry cliff
# The castle takes its materials from rock_boulder_dry, weathered_brown_planks, beige_wall_001, rust_coarse_01, and rough_linen.
"$rift" run --entry castle.main packages/rift-realm packages/rift-gpu -- "$assets" "$out/castle.solid"
"$rift" run --entry valley.main packages/rift-realm packages/rift-gpu -- "$out/valley.land"
