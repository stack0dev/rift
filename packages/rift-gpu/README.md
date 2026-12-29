# rift-gpu

Draws and computes on the GPU from Rift. The same program and the same WGSL shaders run in a web page
with WebGPU and on a Mac with Metal.

| File | What it has |
| --- | --- |
| `gpu.rift` | buffers, textures, groups, pipelines, passes, and the commands of a frame |
| `mac.rift` | a window, its keys and mouse, pictures from files, materials, and the times of the passes |
| `wgsl.rift` | turns WGSL into the language of Metal |
| `translate.rift` | prints a shader for Metal, for `check_shaders.sh` |
| `shim/` | the library for a Mac, in Objective-C, and what the shaders for Metal start with |
| `web/host.mjs` | the library for a web page |

Rift describes each buffer, texture, and pipeline as JSON once, and gives the commands of a frame as a
list of numbers.

## On a Mac

`build.sh` makes `target/rift-gpu/librift_gpu.dylib`. It needs the command line tools of Xcode. A
program runs with that folder in `DYLD_LIBRARY_PATH`:

```sh
sh packages/rift-gpu/build.sh
DYLD_LIBRARY_PATH="$PWD/target/rift-gpu" rift run --entry NAME.main FOLDER packages/rift-gpu
```

`MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1` make Metal check each call and each access of a shader.

A program writes one shader per file in WGSL. `wgsl.rift` reads all of WGSL that `rift-world` and
`rift-realm` use, and gives an error with the line for anything else. `%` of two floats is such a case.

`sh packages/rift-gpu/check_shaders.sh` compiles the shaders of `rift-world` for Metal.
