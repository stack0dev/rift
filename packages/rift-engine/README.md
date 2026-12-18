# `rift-engine` — Agent-Native Deterministic 2D/3D Game Engine

A pure-Rift, code-first, deterministic 2D/3D game engine designed for AI agents to build, verify, playtest headlessly at thousands of FPS, and run live in a native macOS Metal desktop window or WebAssembly.

## Modules

- **`math3.rift`** — 3D vectors, AABBs, perspective look-at cameras, and `project_aabb` (projects 3D colliders to exact 2D screen rectangles for semantic agent inspection).
- **`world.rift`** — Immutable pure-data ECS (`World`, `Entity`, `InputFrame`) and deterministic fixed-timestep swept AABB physics (`step_world`) with substepped anti-tunneling collision, coyote-time jumps, patrol hazards, collectibles, and spring-smoothed third-person camera tracking.
- **`render3d.rift`** — Pure-Rift 3D Z-buffer triangle rasterizer with directional + hemisphere + specular lighting, depth fog, glowing octahedral gems/beacons, 3D collider wireframes, glassmorphic SDF HUD + live 2D minimap, PNG encoder, and 2×2 playtest filmstrip composer.
- **`playtest.rift`** — Automated headless playtester (`run_playtest`, `replay_inputs`), per-frame safety invariant checker (`ENG001` non-finite transform, `ENG002` solid interpenetration, `ENG003` world-bounds escape), semantic `world_snapshot_json`, and interactive JSON stdio agent control server (`serve_agent`).
- **`demo_game.rift`** — Built-in 3D platformer ("Rift Runner 3D") whose compile-time `example` proves level beatability, 0 physics invariant failures across every frame, and bit-for-bit deterministic replay inside `rift check`.
- **`native/engine_host.m` & `native_host.rift`** — Native macOS Cocoa + Metal GPU window host (`target/rift-engine/librift_engine_host.dylib`) presenting the exact same framebuffer with live WASD/Arrow + Spacebar controls.

## Quick start

```sh
# Type-check and run compile-time 3D playtest & determinism proofs:
rift check packages/rift-engine

# Run headless autonomous playtest and render a 2x2 3D filmstrip PNG:
rift run packages/rift-engine --entry demo_game.main -- rift_engine_3d_filmstrip.png

# Build and probe the native macOS Metal window host:
sh packages/rift-engine/native/build.sh
rift run packages/rift-engine --entry native_host.check_metal_host

# Play live in a native macOS Metal desktop window:
rift run packages/rift-engine --entry native_host.run_live_game
```
