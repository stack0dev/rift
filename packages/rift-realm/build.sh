#!/bin/sh
# Builds the models that rift-realm makes in code: bushes, the gate and the wall, the old tree,
# the leafy trees, the cliffs, the rocks, the castle, the cottages, the town,
# the plants of a wood in winter, a rook,
# and the land of the valley, of the village, and of the street. ASSETS and SOLID as for bake.sh.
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
# The spruces have the picture of the twigs of fir_tree_01.
make winter winter winter
make cliff rock_boulder_dry cliff
make crag rock_boulder_dry crag
# The castle takes its materials from rock_boulder_dry, weathered_brown_planks, beige_wall_001, rust_coarse_01, and rough_linen.
"$rift" run --entry castle.main packages/rift-realm packages/rift-gpu -- "$assets" "$out/castle.solid"
# The cottages take theirs from rock_boulder_dry, weathered_brown_planks, beige_wall_001, rock_surface, and thatch_roof_angled.
"$rift" run --entry cottage.main packages/rift-realm packages/rift-gpu -- "$assets" "$out/cottage.solid"
# The materials of the town are those of `folders` in town.rift.
"$rift" run --entry city.main packages/rift-realm packages/rift-gpu -- "$assets" "$out/city.solid"
# The rook has the picture of brown_leather.
"$rift" run --entry birds.main packages/rift-realm packages/rift-gpu -- "$assets" "$out/rook.solid"
"$rift" run --entry valley.main packages/rift-realm packages/rift-gpu -- "$out/valley.land"
"$rift" run --entry village.main packages/rift-realm packages/rift-gpu -- "$out/village.land"
# The mountains around the valley and the village.
for name in valley village; do
  "$rift" run --entry "$name.surround" packages/rift-realm packages/rift-gpu -- "$out/$name.land" "$out/$name.world"
done
"$rift" run --entry street.main packages/rift-realm packages/rift-gpu -- "$out/street.land"
