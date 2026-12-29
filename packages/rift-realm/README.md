# rift-realm

A renderer for large outdoor scenes with scanned models, on `rift-gpu`. It runs on a Mac with Metal.

```sh
python3 -I packages/rift-realm/fetch.py ASSETS 2k NAME...
sh packages/rift-realm/bake.sh ASSETS SOLID 300000 NAME...
sh packages/rift-realm/mac.sh SOLID ASSETS forest
sh packages/rift-realm/mac.sh SOLID ASSETS forest picture.png 0 1.7 8 0 0
```

`fetch.py` loads models and materials of [Poly Haven](https://polyhaven.com), which are CC0. `bake.sh`
makes the simpler forms of each model and writes a file that goes to the GPU as it is. The third line
opens a window: W, A, S, and D fly, the mouse turns, and Shift is faster. The last line writes a picture
from a place: x, the height above the land, z, the turn, and the tilt. The scene `yard:NAME,NAME` shows
the shapes of models in a row.

| File | What it has |
| --- | --- |
| `gltf.rift` | reads glTF files |
| `solid.rift` | simpler forms of a mesh, forms of a plant with fewer leaves, and clusters of 128 triangles |
| `bake.rift` | writes models for the renderer. Its first comment describes the file |
| `models.rift` | loads those files |
| `render.rift` | the types of a scene and the passes of a frame |
| `forest.rift`, `yard.rift` | the scenes |
| `realm.rift` | the window and the pictures |
| `shaders/` | the shaders. Each line of `parts.txt` has the files of one shader |

## A frame

1. Plants, twigs, and small stones grow on the land around the camera (`grow.wgsl`).
2. For the camera and for each of the four shadow maps, the GPU finds the things in view, picks a form
   for each part of them by its error in pixels, and puts the triangles of the clusters in view into one
   index buffer (`cull.wgsl`).
3. The camera draws the number of a triangle into each pixel (`draw.wgsl`). The land is 12 square rings of
   cells around the camera, moved by the height maps of its materials.
4. `resolve.wgsl` works out the material, the normal, and the movement of each pixel once.
5. The light that small gaps lose (`gaps.wgsl`), fog with shafts of light in a box of 240 by 135 by 128
   cells (`fog.wgsl`), and the light of the sun and the sky (`light.wgsl`). The sky comes from the
   air (`sky.wgsl`).
6. Many frames go into one picture, bright things glow, the exposure follows the picture, and the
   colours get the curve of a film (`after.wgsl`, `film.wgsl`).

The forest has 10,700 placed things and grows 150,000 more. A frame of 1920 by 1080 with 24 million
triangles, shadows included, took 13.6 ms on an M3 Ultra with 60 GPU cores (measured 2026-12-29).

## Checks

`cargo test --release --test rift_realm` checks the meshes, the matrices, and that each shader can be
turned into Metal. `sh packages/rift-realm/check_shaders.sh` also compiles them with the tools of Xcode.
