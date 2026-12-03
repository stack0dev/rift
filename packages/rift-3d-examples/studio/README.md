# `rift-3d Studio` — Live Parametric 3D CAD Server in Pure Rift

A zero-dependency pure-Rift HTTP studio server powered by `packages/rift-3d` and Rift's native `net` + `spawn` runtime.

## Features
- Interactive **Three.js 3D orbit viewport** loading live glTF 2.0 (`.glb`) models meshed on demand in pure Rift.
- Toggleable **Zero-GPU 2×2 Studio Contact Sheet** (Iso / Front / Side / Top) raymarched across CPU cores.
- 4 parametric models (`flange`, `housing`, `gear`, `enclosure`) with live feature-count & mesh-resolution sliders.
- One-click export to **`.glb`**, binary **`.stl`**, **`.obj`**, and studio **`.png`**.

## Run Locally

From the repository root:

```sh
target/release/rift run --max-steps 50000000000 --entry studio.main \
  packages/rift-3d/vec3.rift \
  packages/rift-3d/sdf.rift \
  packages/rift-3d/png.rift \
  packages/rift-3d/render.rift \
  packages/rift-3d/mesh.rift \
  packages/rift-3d/demo.rift \
  packages/rift-3d-examples/studio/studio.rift
```

Then open **http://127.0.0.1:8787** in your browser (or pass a custom `host:port` after `--`).

## HTTP Endpoints
- `GET /` — Interactive 3D Studio UI
- `GET /api/health` — `{"ok":true,"engine":"rift-3d"}`
- `GET /api/model.glb?part=flange&count=6&res=32` — Watertight glTF 2.0 binary
- `GET /api/model.stl?part=flange&count=6&res=32` — Binary STL
- `GET /api/model.obj?part=flange&count=6&res=32` — Wavefront OBJ
- `GET /api/hero.png?part=housing` — Zero-GPU studio hero PNG
- `GET /api/sheet.png?part=housing` — Zero-GPU 2×2 multi-angle studio PNG
