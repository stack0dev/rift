# `rift-3d` — Native Pure-Rift 3D CAD Engine, Studio Renderer & Mesh Exporter

A zero-dependency, pure-Rift 3D modeling engine inspired by [Forma](https://github.com/wrong-nebula/forma) — built specifically for AI agents and parametric design in Stack0 Rift, with **zero GPU required**, **zero FFI**, and **zero external crates**.

## What's Included

- **[`vec3.rift`](vec3.rift):** 3D vectors, rotations, axis-aligned bounding boxes, and PBR studio materials (`mat_aluminum`, `mat_charcoal`, `mat_accent_orange`, `mat_cobalt`).
- **[`sdf.rift`](sdf.rift):** Composable watertight SDF/CSG CAD tree:
  - **Primitives:** `box`, `rounded_box`, `sphere`, `cylinder`, `capsule`, `torus`, `cone`
  - **Booleans & modifiers:** `union_of`, `cut`, `intersect`, `smooth_union`, `smooth_cut`, `bevel`, `shell`, `move_by`, `rot_x`/`rot_y`/`rot_z`, `scale_by`, `mirror_x`/`mirror_y`/`mirror_z`, `polar_array`, `paint`
  - **Analysis:** `eval_sdf`, `eval_hit`, `normal_at`, `bounds_of`
- **[`png.rift`](png.rift):** Pure-Rift 8-bit RGB PNG encoder (standard signature, `IHDR`, stored-DEFLATE zlib `IDAT` with ISO CRC-32 & Adler-32, `IEND`).
- **[`render.rift`](render.rift):** Multi-core headless studio raymarcher (`spawn`/`wait` across CPU cores) with 3-point studio lighting, soft penumbra shadows, 5-tap ambient occlusion, ACES filmic tone mapping, subtle scale grid, hero framing (`render_hero_png`), and Forma-style 2×2 multi-angle contact sheets (`render_sheet_png`: Iso / Front / Side / Top).
- **[`mesh.rift`](mesh.rift):** Watertight dual **Surface Nets** mesh extractor (`extract_mesh`) with analytical SDF normals and three standard exporters:
  - **Binary `.stl`** (`to_stl_binary`) — 3D printing / slicers
  - **Wavefront `.obj`** (`to_obj`) — universal text mesh
  - **glTF 2.0 Binary `.glb`** (`to_glb`) — PBR metallic-roughness 3D asset (QuickLook, Blender, Three.js, browsers)
- **[`demo.rift`](demo.rift):** Parametric anodized-aluminum controller housing (recessed display, 4 mirrored bolt holes, USB-C cutout, 8-fluted `polar_array` rotary dial, orange accent ring) + 6-bolt mechanical flange.

## Quick Start

```sh
# 1. Type-check, statically analyze, and run all 26 inline geometry/CRC/IEEE-754 examples
rift check packages/rift-3d

# 2. Render studio PNGs + export watertight STL / OBJ / GLB (~1.0s total on Apple Silicon)
mkdir -p /tmp/rift-3d-demo
rift run --max-steps 5000000000 --entry demo.main packages/rift-3d
```

Outputs in `/tmp/rift-3d-demo/`:
- `housing_hero.png` (`320×240` studio render)
- `housing_sheet.png` (`400×320` 2×2 Iso/Front/Side/Top contact sheet)
- `flange_hero.png` (`320×240` studio render)
- `flange.stl` (watertight binary STL — `2,096` verts, `4,216` tris)
- `flange.obj` (Wavefront OBJ)
- `flange.glb` (glTF 2.0 binary GLB with PBR aluminum material)

## Install via `rift pkg`

```sh
rift pkg add rift-3d /path/to/rift/packages/rift-3d
```
