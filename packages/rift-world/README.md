# `rift-world`

A snowy shore at sunset that you can walk around in a web page. Rift makes the land, the trees, the
rocks, the buildings, the traveller, and their movements. Rift also decides what each frame draws,
and WebGPU draws it.

W, A, S, D or the arrow keys walk, Shift runs, a drag looks around, and the wheel moves the camera
nearer. A page on a phone has a stick.

## Build it

```sh
sh packages/rift-world/build_web.sh target/shore-web
python3 -m http.server 8080 --directory target/shore-web
```

Then open `http://localhost:8080`. A browser gives WebGPU only to `localhost` and to pages with HTTPS,
so a phone needs the folder on a server with HTTPS.

The first build makes `shore.bin.gz` (about 5 MB), which has the land, the plants, and the traveller.
`BAKE=1` makes it again after a change to one of the files that it comes from. This step uses the
figure and the movements of `rift-film`, whose library builds on macOS. The rest of the build runs
wherever Rift runs.

| Query | What it does |
| --- | --- |
| `small` | uses the smaller shadows, textures, and fur, as on a phone |
| `scale=1` | sets how many pixels are drawn for each point of the page |
| `plain` | hides the help |
| `speed` | shows the frames in a second and the size of the picture |
| `measure` | measures the time of each pass on the GPU, which `shore.spent()` gives |

The page is live at [rift.stack0.app/shore](https://rift.stack0.app/shore). The website keeps a build in
`site/public/shore`, so build into that folder after a change:

```sh
BAKE=1 sh packages/rift-world/build_web.sh site/public/shore
```

## Files

| File | What it has |
| --- | --- |
| `land.rift` | the heights of the land, and where the water begins |
| `shape.rift`, `grow.rift` | points and meshes, and the trees, rocks, hut, pier, and fire |
| `traveller.rift` | the clothes and the movements of the traveller, on the figure of `rift-film` |
| `bake.rift`, `pack.rift` | write all of these into `shore.bin`, with numbers in steps of 1/4096 |
| `walk.rift` | walking, what is in the way, footprints, the pose, and the camera behind the traveller |
| `view.rift` | the camera, the three cameras of the sun, and the tiles of the land |
| `render.rift` | the pipelines and the passes of a frame |
| `gpu.rift`, `web/host.mjs` | the calls of WebGPU, and the library that does them in a page |
| `shore.rift`, `web/shore.mjs` | the functions that the page calls, and the loop, the keys, and the stick |
| `shaders/` | the materials, light, land, water, sky, fur, and snow |

`gpu.rift` and `web/host.mjs` do not depend on the shore, so another program can use them. Rift
describes each buffer, texture, and pipeline as JSON once, and gives the commands of a frame as a
list of numbers.

## A frame

1. Three shadow maps, which reach 8, 34, and 170 metres.
2. The shore in HDR with 4 samples for each pixel. Near trees and rocks have full meshes, and far
   ones have about an eighth of the triangles.
3. The glow around bright things, in six steps down and five up.
4. The colours for the screen.

When frames take longer than 22 ms, the page draws fewer pixels, down to 0.6 of `scale` on each side.

## Test it

```sh
sh packages/rift-world/test.sh
```

It checks the walker, the camera, and the land in Rift. Then it builds the page and walks on the
shore in Node.js, with a library in place of the GPU that checks every command.
