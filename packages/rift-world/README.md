# `rift-world`

Worlds that you can walk around in a web page. Rift makes the land, the plants, the rocks, the
buildings, the traveller, and their movements. Rift also decides what each frame draws, and WebGPU
draws it. All sounds but the steps come from Rift too. There are two worlds:

- `shore`, a snowy shore at sunset, live at [rift.stack0.app/shore](https://rift.stack0.app/shore)
- `hills`, green hills with a village at a lake, a ring of standing stones, a tomb, a tower, and an
  old wood, live at [rift.stack0.app/hills](https://rift.stack0.app/hills)

W, A, S, D or the arrow keys walk, Shift runs, a drag looks around, and the wheel moves the camera
nearer. M or the button at the top turns the sound on or off. A page on a phone has a stick.

## Build it

```sh
sh packages/rift-world/build_web.sh hills target/hills-web
python3 -m http.server 8080 --directory target/hills-web
```

Then open `http://localhost:8080`. A browser gives WebGPU only to `localhost` and to pages with HTTPS,
so a phone needs the folder on a server with HTTPS.

The first build makes `world.bin.gz` (4 MB for the shore, 7 MB for the hills), which has the land, the plants, and the traveller.
`BAKE=1` makes it again after a change to one of the files that it comes from. This step uses the
figure and the movements of `rift-film`, whose library builds on macOS. The rest of the build runs
wherever Rift runs.

| Query | What it does |
| --- | --- |
| `small` | uses the smaller shadows, textures, and fur, as on a phone |
| `scale=1` | sets how many pixels are drawn for each point of the page |
| `plain` | hides the help and the sound button |
| `speed` | shows the frames in a second and the size of the picture |
| `test` | tests the speed of the device and shows the time of each part of the picture |
| `measure` | measures the time of each pass on the GPU, which `world.spent()` gives |

The website keeps a build of each world in `site/public`, so build into those folders after a change:

```sh
BAKE=1 sh packages/rift-world/build_web.sh shore site/public/shore
BAKE=1 sh packages/rift-world/build_web.sh hills site/public/hills
```

## Files

| File | What it has |
| --- | --- |
| `land.rift` | the grids of the heights of the land, near and far |
| `place.rift` | what the walker and the page must know about a world, which the baked file has |
| `shape.rift`, `grow.rift` | points and meshes, and the rocks, boards, pier, fire, and pictures of leaves |
| `clothes.rift`, `dress.rift` | the clothes that both travellers have, and the meshes and the movements, on the figure of `rift-film` |
| `simple.rift` | meshes with fewer triangles, which use the corners of the full ones |
| `bake.rift`, `pack.rift` | write all of these into `world.bin`, with numbers in steps of 1/4096 |
| `walk.rift` | walking, what is in the way, footprints, the pose, and the camera behind the traveller |
| `view.rift` | the camera, the three cameras of the sun, and which parts of the land, the grass, and the water are in the picture |
| `sound.rift`, `web/sound-worker.mjs` | makes the sounds from noise and sines and unpacks the steps, in a worker beside the page |
| `steps.py`, `steps.bin` | cuts the steps out of recordings, and the steps, with a byte for each sample |
| `hear.rift`, `web/sound.mjs` | what the traveller hears in each frame and from which side, and the player |
| `render.rift` | the pipelines and the passes of a frame |
| `gpu.rift`, `web/host.mjs` | the calls of WebGPU, and the library that does them in a page |
| `world.rift`, `web/world.mjs` | the functions that the page calls, and the loop, the keys, and the stick |
| `shaders/` | the parts of the shaders that both worlds use |
| `worlds/` | a folder for each world, below |

One Wasm program runs both worlds, and a second one makes the sounds. What only one world has is in its folder in `worlds/`: a module that
makes the land, the places, and the plants and writes the baked file, a module with its models, a
module with its traveller, the ground and the birds that are heard, the light, the colours, and the materials in WGSL, and `page.sh` with the
words of the page. A new world is a new folder.

`gpu.rift` and `web/host.mjs` do not depend on the worlds, so another program can use them. Rift
describes each buffer, texture, and pipeline as JSON once, and gives the commands of a frame as a
list of numbers.

## A frame

1. Three shadow maps, which reach 8, 34, and 170 metres.
2. The world in HDR with 4 samples for each pixel. Near trees and rocks have full meshes, and far
   ones have fewer triangles. In between, a thing goes over slowly from one mesh to the other.
3. The glow around bright things, in six steps down and five up.
4. The colours for the screen.

The picture has only the tiles of the land, the grass, the loose things, and the water that the camera can see.

The file has up to three forms of each solid mesh and of the traveller. The two larger shadow maps
always use the simpler ones. A phone also uses a simpler form for the picture, reads 5 places of a
shadow map for a pixel in place of 9, and keeps the larger shadow maps: it draws the second one in every second frame, and
the third one after the traveller has gone 10 metres. In six places measured on an upright
screen of 487 × 1055 pixels, a frame has 390 to 890 thousand triangles.

When frames take longer than 22 ms, the page draws fewer pixels, down to 0.6 of `scale` on each side.

## Sound

`sound.rift` makes wind, leaves, a lake, the sea, a fire, the hum of the old stones, and birds from
noise and sines, which takes less than a second on a Mac. The steps are recordings: six for each of six grounds, in
`steps.bin`, which has 576 KB. `steps.py` cuts them out of these recordings, which their makers put in the public
domain ([CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/)):

| Ground | Recording |
| --- | --- |
| grass | [Footsteps_Mountain_Boots_Grass_Mono](https://freesound.org/people/Nox_Sound/sounds/556042/) by Nox_Sound |
| stone | [Hiking Boot Footsteps on Stone](https://freesound.org/people/Fission9/sounds/521590/) by Fission9 |
| gravel | [Footsteps_Boots_Gritty_Ground_(Gravel)](https://freesound.org/people/Nox_Sound/sounds/530589/) by Nox_Sound |
| snow | [Footsteps_Mountain_Boots_Snow_Walk_Mono](https://freesound.org/people/Nox_Sound/sounds/613849/) by Nox_Sound |
| wood | [Footsteps_Wood_Walk_Mono](https://freesound.org/people/Nox_Sound/sounds/543685/) by Nox_Sound |
| water | [Footsteps Water 01](https://freesound.org/people/aglinder/sounds/265582/) by aglinder |

`ear_parts` in `bake.rift` writes into the file of a world what the ground is at each square metre, how many leaves are
around, and which sounds have a place. A step sounds as the ground under it: grass, stone, gravel, snow,
wood, or water.

A browser starts sound only after a key, a click, or a tap. The choice of the button is kept for the
next visit, and a page in the background is silent.

## Test it

```sh
sh packages/rift-world/test.sh shore
sh packages/rift-world/test.sh hills
```

It checks the walker, the camera, the land, the simpler meshes, and what is heard in Rift. Then it builds the page and walks in the
world in Node.js, with a library in place of the GPU that checks every command. It also makes each sound and checks its samples.
