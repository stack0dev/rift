# `rift-engine` — Agent-Native Deterministic 2D/3D Game Engine

A pure-Rift, code-first, deterministic 2D/3D game engine designed for AI agents to build, verify, playtest headlessly at thousands of FPS, and run live in a native macOS Metal desktop window or WebAssembly.

## Modules

- **`math3.rift`** — 3D vectors, AABBs, perspective look-at cameras, and `project_aabb` (projects 3D colliders to exact 2D screen rectangles for semantic agent inspection).
- **`world.rift`** — Immutable pure-data ECS (`World`, `Entity`, `InputFrame`) and deterministic fixed-timestep swept AABB physics (`step_world`) with substepped anti-tunneling collision, coyote-time jumps, patrol hazards, collectibles, and spring-smoothed third-person camera tracking.
- **`render3d.rift`** — Pure-Rift 3D Z-buffer triangle rasterizer with directional + hemisphere + specular lighting, depth fog, glowing octahedral gems/beacons, 3D collider wireframes, glassmorphic SDF HUD + live 2D minimap, PNG encoder, and 2×2 playtest filmstrip composer.
- **`playtest.rift`** — Automated headless playtester (`run_playtest`, `replay_inputs`), per-frame safety invariant checker (`ENG001` non-finite transform, `ENG002` solid interpenetration, `ENG003` world-bounds escape), semantic `world_snapshot_json`, and interactive JSON stdio agent control server (`serve_agent`).
- **`demo_game.rift`** — Built-in 3D platformer ("Rift Runner 3D") whose compile-time `example` proves level beatability, 0 physics invariant failures across every frame, and bit-for-bit deterministic replay inside `rift check`.
- **`scene.rift`** — Data-driven JSON scene serializer/deserializer (`world_to_json`, `world_from_json`) and Wavefront `.obj` 3D mesh parser (`parse_obj`).
- **`ai.rift`** — Exact 3D ray-vs-AABB slab raycasting (`raycast_world`), trigger spheres, and deterministic 4-neighbor grid A* pathfinding (`astar_path`).
- **`sprite2d.rift`** — 2D tilemap & sprite engine (`TileMap2D`, `solve_dungeon_path`, `render_tilemap`) with procedural bevel/lava/gem/portal tiles and A* path visualization.
- **`audio.rift`** — Zero-dependency pure-Rift 16-bit mono PCM `.wav` procedural audio synthesizer (`sfx_jump`, `sfx_gem_pickup`, `sfx_victory_fanfare`).
- **`verify.rift`** — Multi-scenario automated level verifier & soft-lock prover (`verify_world_suite`, `certificate_to_json`) checking spawn ground raycast, idle safety, multi-policy beatability, gem reachability, and deterministic replay, plus the `verify.demo_m2_main` 2D+3D showcase.
- **`native/engine_host.m` & `native_host.rift`** — Native macOS Cocoa + Metal GPU window host (`target/rift-engine/librift_engine_host.dylib`) presenting the exact same framebuffer with live WASD/Arrow + Spacebar controls.

## Quick start

```sh
# Type-check and run compile-time 3D playtest & determinism proofs:
rift check packages/rift-engine

# Run headless autonomous playtest and render a 2x2 3D filmstrip PNG:
rift run packages/rift-engine --entry demo_game.main -- rift_engine_3d_filmstrip.png

# Run M2 multi-scenario verifier + 2D A* dungeon + procedural WAV + 2D/3D showcase PNG:
rift run packages/rift-engine --entry verify.demo_m2_main -- rift_engine_m2_showcase.png victory.wav

# Build and probe the native macOS Metal window host:
sh packages/rift-engine/native/build.sh
rift run packages/rift-engine --entry native_host.check_metal_host

# Play live in a native macOS Metal desktop window:
rift run packages/rift-engine --entry native_host.run_live_game
```
