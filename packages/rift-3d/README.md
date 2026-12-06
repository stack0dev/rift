# `rift-3d` — Native Pure-Rift 3D CAD Engine, Exact-Polygon Roof Builder, Studio Renderer & Mesh Exporter

A zero-dependency, pure-Rift 3D modeling engine inspired by [Forma](https://github.com/wrong-nebula/forma) — built specifically for AI agents, parametric CAD, and exact-polygon architectural roof/house models in Stack0 Rift, with **zero GPU required**, **zero FFI**, and **zero external crates**.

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
- **[`poly.rift`](poly.rift):** Exact 2D polygon triangulation **with interior holes** (Eberly bridge cutting + ear clipping), exact planar 3D lifting (`z = a*x + b*y + c` → right-handed Y-up glTF), and analytical surface normals (no voxel approximation).
- **[`scene.rift`](scene.rift):** Multi-material, UV-textured (embedded PNG `images`/`textures`/`TEXCOORD_0`), and 3D-edge-tube glTF 2.0 `.glb` & named-object `.obj` scene exporter.
- **[`mesh_render.rift`](mesh_render.rift):** Multi-core CPU triangle-mesh raytracer (Möller–Trumbore + per-part AABB culling + directional sun shadows + metric ground grid) for headless hero isometric PNGs (`render_scene_hero_png`) and 2×2 architectural sheets (`render_scene_sheet_png`).
- **[`roof.rift`](roof.rift):** Pure exact-polygon 3D roof & house builder (`parse_roof_json`, `roof_to_json`, `try_build_house_scene`, `build_house_scene`, `demo_house_model`): lifts roof facets onto exact planes (with reserved v2 keys for source-separated 10-moment `lidar_stats` and `dsm_stats`, optional `data_weight_scale` / numeric `quality` fallback, and explicit edge `seam_role` in `"continuous" | "step" | "outer"`, while all other facet/edge keys pass through losslessly; local origins `(ox, oy)` must lie within 10 km of the facet centroid to preserve binary64 conditioning), extrudes perimeter & step-flashing walls to ground, optionally drapes an aligned orthophoto PNG via UV bounds, and overlays color-coded 3D ridge/hip/valley/eave/rake/flashing edges.
- **[`roof_check.rift`](roof_check.rift):** Pure 3D roof geometry & topology defect detector (`validate_roof`, `report_to_json`, `highlight_defects`): detects 3D seam height gaps (`seam_gap`, respecting `seam_role: "step"` and `"continuous"`), 2D sliver cracks (`plan_gap`), un-punched overlapping facets (`facet_overlap`), disconnected interior edges (`dangling_edge`), architectural edge/footprint errors (`shared_outer_edge`, `outer_interior_edge`, `sloped_eave`, `mislabeled_step_seam`, `crooked_perimeter`, `floating_micro_pocket`), self-intersections, degenerate facets, escaped holes, extreme pitches, and below-ground vertices — with optional bright-magenta 3D overlay markers.
- **[`roof_solve.rift`](roof_solve.rift):** Coupled global Levenberg–Marquardt roof bundle-adjustment optimizer (`solve_roof`, `solve_report_to_json`, `demo_broken_house_model`): safely closes narrow 2D `plan_gap` cracks (sliding corner vertices along flush neighbor edges), jointly optimizes all `3*F` facet planes against source-separated 10-moment per-facet `lidar_stats` and lower-weighted `dsm_stats` (`SolveConfig.dsm_weight`, default `0.20`), per-facet `data_weight_scale`, slope regularization + soft horizontal-eave prior + hard projected pitch-drift radius (`slope_reg_weight`, `eave_level_weight`, `max_pitch_drift_12`), and 2-point Gauss–Legendre seam continuity with Huber robustness; preserves CAD-regularized footprints by default (`snap_seam_vertices: false`), with opt-in Phase 3 snapping (`--snap-vertices`) restricted to strictly interior 3+-facet junctions while locking perimeter eaves/rakes, flashing steps, and 2-facet seam endpoints; and emits per-facet before/after telemetry under `facet_diagnostics`.
- **[`roof_cli.rift`](roof_cli.rift):** CLI runner (`roof_cli.main`) supporting `--in`, `--demo`, `--demo-broken`, `--solve`, `--snap-vertices`, `--out-json`, `--ortho`, `--glb`, `--obj`, `--png`, `--sheet`, `--validate`, `--strict`, and `--highlight-errors`.
- **[`demo.rift`](demo.rift):** Parametric anodized-aluminum controller housing (recessed display, 4 mirrored bolt holes, USB-C cutout, 8-fluted `polar_array` rotary dial, orange accent ring) + 6-bolt mechanical flange.

## Quick Start

```sh
# 1. Type-check, statically analyze, and run all 40 inline geometry/CRC/IEEE-754/roof examples
rift check packages/rift-3d

# 2. Render SDF studio PNGs + export watertight STL / OBJ / GLB (~1.0s total on Apple Silicon)
mkdir -p /tmp/rift-3d-demo
rift run --max-steps 5000000000 --entry demo.main packages/rift-3d

# 3. Build & validate an exact-polygon 3D house model (.glb + .obj + studio PNGs)
rift run --entry roof_cli.main packages/rift-3d -- \
  --demo --validate --strict \
  --glb /tmp/rift-3d-demo/house.glb \
  --obj /tmp/rift-3d-demo/house.obj \
  --png /tmp/rift-3d-demo/house_hero.png \
  --sheet /tmp/rift-3d-demo/house_sheet.png \
  --width 320 --height 240
```

For real Rafter roof JSON + coupled global seam/plane optimization (`--solve`) + optional aligned orthophoto PNG texture draping + magenta 3D defect overlays:

```sh
rift run --entry roof_cli.main packages/rift-3d -- \
  --in roof.json \
  --solve --validate --strict --highlight-errors \
  --out-json roof_solved.json \
  --ortho ortho.png \
  --glb house.glb \
  --png hero.png --width 640 --height 480
```

## Install via `rift pkg`

```sh
rift pkg add rift-3d /path/to/rift/packages/rift-3d
```
