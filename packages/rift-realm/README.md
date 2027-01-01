# rift-realm

A renderer for large outdoor scenes with scanned models, on `rift-gpu`. It runs on a Mac with Metal.

```sh
python3 -I packages/rift-realm/fetch.py ASSETS 2k NAME...
sh packages/rift-realm/bake.sh ASSETS SOLID 300000 NAME...
sh packages/rift-realm/build.sh ASSETS SOLID
sh packages/rift-realm/people.sh PEOPLE ASSETS SOLID
sh packages/rift-realm/mac.sh SOLID ASSETS forest
sh packages/rift-realm/mac.sh SOLID ASSETS forest picture.png 0 1.7 8 0 0
sh packages/rift-realm/mac.sh SOLID ASSETS street FOLDER 10 "0,19,34,0,-0.15 0,9,21,0,-0.07 0,2,10,0,0.06"
```

`fetch.py` loads models and materials of [Poly Haven](https://polyhaven.com), which are CC0. `unpack.py ASSETS NAME ZIP...`
does the same for packs of Quixel Megascans that you loaded from [Fab](https://www.fab.com) as glTF. The Fab Standard License
does not allow anyone to give those files away on their own, so they stay out of this repository. `bake.sh`
makes the simpler forms of each model and writes a file that goes to the GPU as it is. `build.sh` does
the same for the models that are made in code. The fifth line
opens a window: W, A, S, and D fly, the mouse turns, and Shift is faster. The sixth line writes a picture
from a place: x, the height above the land, z, the turn, and the tilt. The last line writes the pictures of a film
of 10 seconds, 30 for each second, into a folder that exists. The camera goes smoothly through the places. The scene `yard:NAME,NAME` shows
the shapes of models in a row.

`people.sh` makes the people who walk and stand in the street and the village. Without it nobody is there. It needs these files:

- `PEOPLE/data/mh`: the [source of MakeHuman](https://github.com/makehumancommunity/makehuman). Only its data are read. They are CC0.
- `PEOPLE/sys`: the pack of system assets of MakeHuman, unpacked. It is CC0 too.
- `SOLID/walk.bvh`: walk 07_01 of the [motion capture of Carnegie Mellon University](http://mocap.cs.cmu.edu) as a BVH file. The clothes fall on a
  body that stands as its first person does.

There are twelve people, from `man` to `crone` (`person.names`). In a scene each person after the first wears colours of their own, so two
people from one model do not look the same.

| File | What it has |
| --- | --- |
| `gltf.rift` | reads glTF files |
| `solid.rift` | simpler forms of a mesh, forms of a plant with fewer leaves, and clusters of 128 triangles |
| `bake.rift` | writes models for the renderer. Its first comment describes the file |
| `models.rift` | loads those files |
| `canopy.rift` | the closed skins that stand for the leaves of a tree far away |
| `stone.rift` | builds the ruin of a gate and a dry wall from single stones |
| `leaves.rift` | builds bushes and ivy with leaves that have real outlines, and draws their pictures |
| `sculpt.rift` | turns a shape that is given as a distance into triangles |
| `oldtree.rift` | builds a hollow tree with ivy and mushrooms |
| `crown.rift` | builds trees with leaves |
| `cliff.rift` | builds pieces of a high cliff and the blocks that fell from it |
| `mason.rift` | walls, arches, windows, battlements, beams, and roofs from single stones, planks, and slates |
| `crag.rift` | builds the layered rocks of a hill |
| `cottage.rift` | builds the houses, the barn, the fences, and the haystack of a village |
| `shaped.rift` | smooth things: what a lathe turns, bent bars, rings, stars, and cloth |
| `city.rift` | builds what stands in the street of a rich town: paving, an arch, a sphere of rings, lamps, pots, a cart, and cloths |
| `town.rift` | builds the houses of that street |
| `winter.rift` | builds birches without leaves, spruces, bushes with berries, and dry grass, and draws a picture of snow |
| `castle.rift` | builds the parts of a castle with them: a gatehouse, a house, a keep, a round tower, a wall, and what hangs on them |
| `guild.rift` | builds the house of a guild: a window with shutters and leaded panes, a pointed door with a shield, a copper pipe, and tall windows |
| `birds.rift` | builds a rook, and puts flocks into a scene |
| `person.rift` | builds people: a body, a face, hair, and clothes, with the bones that move them |
| `drape.rift` | lets cloth fall on a body, which gives clothes their folds |
| `hair.rift` | grows hair, braids, and beards from the skin as strips, and draws the picture of their strands |
| `motion.rift` | reads a recorded walk, and makes the pose of a body that walks or stands |
| `steps.rift` | keeps each foot of someone who walks where it came down, and bends the leg to reach it |
| `crowd.rift` | people who walk along a way, around each other and the camera, or stand at a place |
| `terrain.rift` | land that water cuts, its file, and its height at a place |
| `world.rift` | the land around that of a scene: mountains, lakes, and the sea on a square of 32 km |
| `rays.rift` | what rays meet: a simple form of each thing, the land, and the people |
| `render.rift` | the types of a scene and the passes of a frame |
| `forest.rift`, `valley.rift`, `falls.rift`, `bailey.rift`, `village.rift`, `street.rift`, `snow.rift`, `lake.rift`, `square.rift`, `yard.rift` | the scenes. `bailey.rift` is the scene `castle`. `valley.rift`, `village.rift`, and `street.rift` also make their land |
| `realm.rift` | the window and the pictures |
| `shaders/` | the shaders. Each line of `parts.txt` has the files of one shader |

## A frame

1. The land around that of the scene is made while the camera moves (`world.wgsl`). `world.rift` keeps a height for each 16 metres
   of it. The GPU makes seven squares around the camera from that, with cells of 1 to 64 metres, and three squares of trees. When the camera
   goes on, only the new cells of a square are made. The scenes without such land go on behind their edge as in a mirror.
2. Plants, twigs, and small stones grow on the land around the camera (`grow.wgsl`).
3. The GPU finds the things that the camera sees, picks a form for each part of them by its error in
   pixels, and puts the triangles of the clusters in view into one index buffer (`cull.wgsl`). It draws
   the clusters that nothing hid one frame before, makes a picture of what hides things (`far.wgsl`), and
   then draws the others that this picture does not hide. Triangles that are solid fill the buffer from
   its start, and those of pictures with holes from its end. When it gets full, the forms get coarser.
4. People are posed on the GPU (`pose.wgsl`): each corner follows up to four bones, and a skirt with its folds hangs around the legs.
   Only the forms that the camera or a shadow map of the frame can choose move, and one dispatch moves everybody. The corners go
   into a buffer that every later pass reads as those of any other thing. Rays meet people too, in the coarsest form that is within
   2 cm of the finest. People have a small ray scene of their own, which is made again in each frame, so the large one never changes. The
   pose that rays meet is new in each frame within 15 m of the camera, and in every fourth frame farther away.
5. The camera draws the number of a triangle into each pixel (`draw.wgsl`). The land is 12 square rings of
   cells around the camera (14 when there is land around that of the scene), moved by the height maps of its
   materials and by the marks of wheels and feet (`Land.marks`).
6. Four shadow maps are drawn in the same way. Each frame draws one of them: the nearest one
   in every second frame, and the others in turn between. With people in the scene the nearest one is drawn in every frame.
7. 32,768 probes around the camera send 8 rays each and keep a mean of the light that they find
   (`probe.wgsl`). Light bounces from one thing to the next through them, and from people.
8. `resolve.wgsl` works out the material, the normal, and the movement of each pixel once. It also puts moss
   or snow on things. Large rocks can take their pictures by the place of each point (`Look.by_place`), so
   that pieces of a cliff meet without seams. Each stone of a wall can have a tone of its own, and the wall marks
   of rain (`Look.pieces`). A part of the trees can have the colours of autumn (`Look.autumn`).
   Snow can lie on all things and as frost on leaves (`Mood.snow`), but not on a thing whose look is `clean`.
   A look that is `glass` shows a room behind each window: walls, beams, a table, a cupboard, curtains, and a lamp in the part of
   the rooms that `Look.lit` says. No model of the room exists (`room.wgsl`), and it moves behind the window as a real one does.
   `mason.glazed` makes such glass.
   Feet press the land down (`render.tread`, `press.wgsl`): deep in snow, less in earth, and not at all on stone. A track has a
   raised rim and fills again, faster while snow falls. The one who walks through a scene leaves such tracks.
   Birds fly around a place in a flock (`birds.over`). The shaders find where each one is and how it beats its wings from the time
   alone (`flight` in `common.wgsl`), so nothing is written for them in a frame. They have no shadow, and no ray meets them.
   After rain all things are darker and smoother, and puddles stand on flat ground (`Mood.wet`, or `wet:` before the name of a scene).
   What people built shows its age where that comes from (`Mood.aged`): pale, smooth edges where hands and carts rub them, dirt
   in the inner corners, earth thrown against the foot of a wall, and soot above flames. `bake.rift` stores how much the
   surface bends at each corner, so files from before that need another build.
   A surface can be metal (`Look.metal`) or glow (`Look.glow`). In skin (`Look.skin`) light
   goes a little way below the surface, so the edge of a shadow is soft and red.
   Hair (`Look.hair`) has the way of its strands in place of a normal, and `strand_light` in `light.wgsl` works out what the outside of
   a strand mirrors, what goes through it, and what its far side mirrors. A strand is thinner than a pixel, so a pixel shows it by
   chance as often as the strand covers it, and many frames make that smooth. The pictures of land far away do not show that they repeat.
9. The light that small gaps lose (`gaps.wgsl`), fog with shafts of light in a box of 240 by 135 by 128
   cells (`fog.wgsl`), and the light of the sun, the sky, the probes, and the lamps (`light.wgsl`). The
   shadows of the 64 nearest lamps are traced with rays (`lamps.wgsl`): two rays for each pixel go to the lamps that
   are the brightest there. A smooth surface sends a ray for what it mirrors (`water.wgsl`). Lamps throw the shadows of people,
   and water mirrors them. Metal that a person wears does not mirror other people. Water first looks for it in
   the picture of the frame before, which has every leaf. The sky comes from the air
   (`sky.wgsl`). The clouds are a picture of the whole sky, made in 64 parts, one in each frame, while the
   last whole one is shown (`clouds.wgsl`). They also shade the land and the fog. A waterfall
   is five curved sheets that a ray meets where an equation says, with spray in the fog (`falls.wgsl`).
10. Many frames go into one picture, bright things glow, the exposure follows the picture, and what moves fast
   blurs along its way (`Mood.shutter`). The camera focuses on what is in the middle. When that is near, what is behind it and
   before it blurs (`Mood.lens`). A far focus closes the lens, so a landscape stays sharp. The
   colours get the curve of a film (`after.wgsl`, `film.wgsl`). Falling snow (`Mood.snowfall`) is found on the ray of each pixel.

The forest has 10,700 placed things and grows 157,000 more. The valley has 254,000 trees on 4 by 4 km of
land and grows 176,000 smaller things. It and the village lie in 32 by 32 km of mountains, lakes, and sea, where the GPU
plants up to 786,000 more trees within 6 km of the camera. The rays and the probes do not find those trees.
The waterfall has cliffs of 60 m around a lake and grows 235,000
plants and stones. The castle grows 174,000. The village has 323,000 trees
around a lake and grows 261,000 plants and stones. The street has 26 lamps under mountains that water cut.
The wood in snow has 2,600 placed things and grows 84,000. The
lake path has 4,600 placed things and grows 45,000, with scans of Quixel Megascans.
The square before the house of a guild grows 69,000. A frame of 1920
by 1080 took 14 ms at the castle and the lake, 15 ms at the waterfall and in the square, 16 ms in the valley,
17 ms in the forest, 19 ms in the snow, 21 ms in the street with 50 people, and 20 to 23 ms in the village with 17, on an M3 Ultra with 60 GPU cores that other programs used too (measured 2026-12-30).

## Checks

`cargo test --release --test rift_realm` checks the meshes, the matrices, the bones and the ways of people, how cloth falls, and that each shader can be
turned into Metal. `sh packages/rift-realm/check_shaders.sh` also compiles them with the tools of Xcode.
