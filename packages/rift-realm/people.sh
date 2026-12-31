#!/bin/sh
# Makes the people of person.rift. It draws the pictures of their materials from the free pictures of MakeHuman (CC0) and from
# the cloth of the scenes, and then writes a model for each person.
#
#   sh packages/rift-realm/people.sh PEOPLE ASSETS SOLID
#
# PEOPLE has two folders: `data/mh`, the source of MakeHuman, of which only the data are read, and `sys`, its pack of system
# assets. ASSETS is the folder of the materials, and SOLID that of the models. It needs ImageMagick.
set -eu
people=$1
assets=$2
solid=$3
out=$people/look
mkdir -p "$out"

# plain NAME ROUGHNESS: no bumps, and the same roughness, from 0 to 100, all over.
plain() {
  magick -size 16x16 xc:'rgb(128,128,255)' "$out/$1_nor_2k.png"
  magick -size 16x16 xc:"rgb(255,$(($2 * 255 / 100)),0)" "$out/$1_arm_2k.png"
}

# holed NAME PICTURE: colours with holes where the picture is clear.
holed() {
  magick "$2" -alpha off "$out/$1_diff_2k.png"
  magick "$2" -alpha extract "$out/$1_alpha_2k.png"
}

# skin NAME PICTURE COLOUR: the pores and lines of a skin come from what is dark in its picture.
skin() {
  magick "$2" -modulate 101,"$3" "$out/$1_diff_2k.png"
  magick "$2" -colorspace gray \( +clone -blur 0x9 \) -compose mathematics -define compose:args='0,-1,1,0.5' -composite -blur 0x0.7 "$out/$1_high.png"
  magick "$out/$1_high.png" -define convolve:scale='-90%' -bias 50% -morphology Convolve '3x3: -1,0,1 -2,0,2 -1,0,1' "$out/$1_x.png"
  magick "$out/$1_high.png" -define convolve:scale='-90%' -bias 50% -morphology Convolve '3x3: 1,2,1 0,0,0 -1,-2,-1' "$out/$1_y.png"
  magick "$out/$1_x.png" "$out/$1_y.png" \( "$out/$1_x.png" -evaluate set 100% \) -set colorspace sRGB -combine "$out/$1_nor_2k.png"
  magick "$out/$1_high.png" -negate -level 30%,70% +level 38%,62% \( +clone -evaluate set 100% \) +swap \( +clone -evaluate set 0 \) -set colorspace sRGB -combine "$out/$1_arm_2k.png"
  rm "$out/$1_high.png" "$out/$1_x.png" "$out/$1_y.png"
}

# The colours of the pictures are strong, those of the old man most of all.
while read -r name from colour; do
  skin "$name" "$(ls "$people/sys/skins/$from"/*diffuse*.png | head -1)" "$colour"
done <<'LIST'
man middleage_caucasian_male 78
woman young_caucasian_female 90
elder old_caucasian_male 58
widow middleage_caucasian_female 84
farmer young_caucasian_male2 84
smith young_african_male 92
maid young_asian_female 88
monk middleage_caucasian_male 88
youth young_caucasian_male 86
weaver middleage_african_female 92
merchant middleage_asian_male 86
crone old_caucasian_female 66
LIST

for color in blue brown brownlight green grey; do
  cp "$people/sys/eyes/materials/${color}_eye.png" "$out/eye_${color}_diff_2k.png"
  plain "eye_$color" 6
done
teeth=$(ls "$people"/sys/teeth/teeth_base/*.png | head -1)
cp "$teeth" "$out/teeth_diff_2k.png"
plain teeth 25
holed lashes "$people/sys/eyelashes/eyelashes01/eyelashes01.png"
plain lashes 60
holed brows "$people/sys/eyebrows/eyebrow001/eyebrow001.png"
plain brows 70
# Thin hairs would fall between the pixels.
for name in brows lashes; do magick "$out/${name}_alpha_2k.png" -colorspace gray -gamma 1.9 "$out/${name}_alpha_2k.png"; done
magick -size 16x16 xc:'rgb(70,50,34)' "$out/brows_diff_2k.png"
magick -size 16x16 xc:'rgb(42,30,22)' "$out/lashes_diff_2k.png"
# The strands of hair are gray, and the looks of a person give them a colour.
packages=$(dirname "$0")/..
"${RIFT:-rift}" run --entry hair.main "$packages/rift-realm" "$packages/rift-gpu" -- "$out"
magick "$out/strands_diff.bmp" "$out/strands_diff_2k.png"
magick "$out/strands_holes_diff.bmp" -colorspace gray "$out/strands_alpha_2k.png"
plain strands 50

# The threads of all cloth, as good as white. Its looks dye it.
cloth=$assets/rough_linen/textures/rough_linen
magick "${cloth}_diff_2k.jpg" -colorspace gray -normalize +level 45%,100% -colorspace sRGB "$out/linen_diff_2k.png"
magick "${cloth}_nor_gl_2k.jpg" "$out/linen_nor_2k.png"
magick "${cloth}_arm_2k.jpg" "$out/linen_arm_2k.png"
leather=$assets/brown_leather/textures
magick "$leather/brown_leather_albedo_2k.jpg" "$out/leather_diff_2k.png"
magick "$leather/brown_leather_nor_gl_2k.jpg" "$out/leather_nor_2k.png"
magick "$leather/arm.jpg" "$out/leather_arm_2k.png"

# A model takes the place of the one before when it is whole.
model() {
  "${RIFT:-rift}" run --entry person.main "$packages/rift-realm" "$packages/rift-gpu" -- "$people" "$1" "$solid/walk.bvh" "$solid/$1.new"
  mv "$solid/$1.new" "$solid/$1.solid"
}

# Four at once. The script fails when one of them does.
for names in 'man woman elder widow' 'farmer smith maid monk' 'youth weaver merchant crone'; do
  running=
  for name in $names; do
    model "$name" &
    running="$running $!"
  done
  for one in $running; do wait "$one"; done
done
