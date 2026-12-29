# Stack0 Rift

A programming language for AI agents. The compiler checks a program fast enough that an
agent gets feedback after every edit, proves away runtime traps statically, records and
replays every effect deterministically, and compiles to native code, WebAssembly, or
freestanding C11.

Status: v0.3.0. One crate dependency (`libc`). Runs on **macOS** (`aarch64` and `x86_64`
native JIT), **Linux** (`aarch64` and `x86_64` native JIT), and **Windows** (`x86_64`). See
`docs/plan.md` for the roadmap and `docs/guide.md` (`rift guide`) for the full language
reference embedded in the binary.

## Install

```sh
# macOS / Linux
curl -fsSL https://raw.githubusercontent.com/stack0dev/rift/main/scripts/install.sh | sh

# Windows (PowerShell)
irm https://raw.githubusercontent.com/stack0dev/rift/main/scripts/install.ps1 | iex

# Or build from source (requires Rust stable)
cargo build --release
```

## Run a script

Build the CLI from `main` for script support. Run statements directly or read
them from standard input. Use `print` to show a result.

```sh
target/release/rift run -e 'print("hello")'
printf '%s\n' 'print("hello")' | target/release/rift run -
target/release/rift run examples/greet -- Ada Lin
```

The [executable example](examples/greet) uses the same type checker and runtime
as a project. See the [script guide](docs/guide.md#standalone-scripts) for
arguments, imports, and effect limits.

For repeated calls, keep one process open. Each line supplies a new input.
`--batch` reuses compiled code until a source file changes. See [batch runs](docs/guide.md#batch-runs).

```sh
printf '%s\n' '{"args":["Ada"]}' '{"args":["Lin"]}' | target/release/rift run --batch examples/greet
```

For separate launches on Unix, use `rift run --cached-aot app.rift` with
trusted code. The first launch needs a C compiler. Short scripts can run
faster with the default JIT. See the [application measurements](docs/scorecard.md#application-benchmarks).

## Commands

```sh
rift new my-app [--template basic|web|fullstack]    # scaffold a new Rift project
rift check examples                                 # check types, effects, examples, laws, stops
rift check --json examples                          # diagnostics with structured repairs
rift check --policy .                               # enforce .rift/policy.json CI gates
rift policy init --block-open-stops .               # initialize .rift/policy.json
rift stops examples                                 # list proved / open / failing trap sites
rift lsp [DIR]                                      # serve editor requests over standard input and output
rift fmt examples                                   # format in place (--check lists files)
rift fix .                                          # apply unambiguous compiler repairs

rift run examples/dice                              # run main (arm64/x86_64 JIT or typed IR)
rift run examples/dice --record run.trace           # record all effects deterministically
rift run examples/dice --replay run.trace           # replay with zero live I/O
rift trace examples/dice --replay run.trace         # inspect recorded events

rift ts-types packages/rift-web --json -o web.d.ts  # generate HTTP/JSON TypeScript declarations
rift build examples/calc -o calc                    # standalone native bundle (full runtime)
rift build examples/calc --aot-c -o calc            # monomorphized TIR -> C99 native binary
rift build examples/wasm --wasm --js -o app.wasm    # pure-Rust WebAssembly + WASI + .mjs/.d.ts
rift build examples/system/packet.rift --freestanding --deny-open --emit-c packet.c -o packet.o

rift pkg init                                       # initialize rift.json
rift pkg add NAME SOURCE [--rev REF] [--key PUB]    # content-addressed, Ed25519-verifiable packages
rift pkg keygen|sign|verify|audit|upgrade|update|gc # signing, authority diffs, shared store cache

rift guide                                          # full agent guide (--brief for ~2.5k tokens)
rift bench --defs 100000                            # latency on a 100k-definition program
sh scripts/verify.sh                                # fmt, clippy, typed/tir/off/audit/debug/fault/Miri
```

## Highlights

- **Immediate incremental checks**: 100,000 definitions cold-check in ~55 ms; body edits
  re-check in ~7 µs. `rift_impact` lists the code, laws, examples, and entry points that a
  change can reach.
- **Static stop prover & laws**: `rift stops` proves overflow, divide-by-zero, shift,
  index, range, record-field, and contract sites, eliminates proved checks at runtime and
  in AOT output, tests `law`s with constraint-aware input sampling, and enforces `proved`
  modules and `.rift/policy.json` commit gates.
- **Batteries-included ergonomics**: local call-site generic inference (`list_length(xs)`),
  `f"..."` string interpolation, compound assignment (`+=`, `-=`, `*=`), and 16 built-in
  lazy `std_*` / `web_*` modules embedded directly in the compiler with zero install.
- [**Refined integers**](docs/guide.md#refined-integers) check an inclusive range on
  `I64`, `I32`, `U32` or `U8`. A generic helper can check an index against a list length.
  [**Static handlers**](docs/guide.md#static-effect-handlers) replace calls and function
  values at compile time. A test can pass a fixed clock to a service without clock access.
- **Deterministic record & replay**: every effect (`io`, `fs`, `net`, `clock`, `random`,
  `env`, `process`, `ffi`), task spawn, channel op, and `select` records to a trace that
  replays identically across thread counts with no live I/O.
- **Structured concurrency & post-quantum TLS**: multi-threaded `spawn`/`wait`, typed
  channels, `select`, TCP (`net_*`), UDP (`udp_*`), Unix domain sockets (`unix_*`), and
  TLS 1.2/1.3 (`tls_*` via dynamic OpenSSL 4/3.x, or the system TLS on macOS and iOS) with
  automatic hybrid post-quantum key exchange (`X25519MLKEM768`) and `tls_protocol` /
  `tls_group` inspection. Tasks run on a few threads and switch stacks when they wait, in
  `rift run` and in `--aot-c` programs.
- **Standalone AOT & WebAssembly**: full-runtime bundles, specialized TIR → C99 (`--aot-c`),
  pure-Rust WebAssembly 1.0 + WASI preview1 + RC-driven power-of-2 free-list allocator +
  zero-dependency ESM/TypeScript bindings (`--wasm --js`), and zero-libc / zero-heap
  freestanding C11 (`--freestanding`) for `profile system` modules with `repr(C)` layout
  verification (`_Static_assert`).
- **Content-addressed packages**: zero install-time code execution, SHA-256 pinning,
  transitive dependency resolution, shared `~/.rift/store/` cache, pure-Rust RFC 8032
  Ed25519 signing/verification, and signature-derived authority audits on upgrade.

## Packages and editor support

- **Web & database stack** ([packages/rift-web](packages/rift-web/)): HTTP/1.1 and HTTPS servers, RFC 6455 WebSockets, signed sessions, auto-escaping HTML, SQLite, PostgreSQL over TLS with SCRAM-SHA-256 and `LISTEN`/`NOTIFY`, checksum-verified migrations, HTTP client & middleware (`web_client`, `web_mw`), batteries (`web_query`, `web_cache`, `web_jobs`, `web_mail`, `web_storage`), and stateless serverless Web Fetch WASM deployment (`web_edge` + `edge/` for Stack0, Vercel, Cloudflare Workers, Deno, Bun, and Node).
- **Agent-native UI** ([packages/rift-ui](packages/rift-ui/)): deterministic Elm-style state/view UI framework compiling to a ~78 KB constant-memory WebAssembly bundle with browser DOM + Expo runtimes, plus a native/headless verification stack with a pure-Rift TrueType `.ttf` rasterizer, Flexbox+Grid layout engine & `LAY001`–`LAY007` auditor, 2× Retina SDF PNG renderer, composable widget kit (`data_table`, `bar_chart`, `kpi_strip`, cursor-based text editing), pixel-level visual regression diff engine, closed-form analytic springs, BFS state-space explorer, 7-tool MCP server (`mcp.run_demo_mcp`), and a macOS window and iOS app that draw the UI on the GPU ([packages/rift-ui-native](packages/rift-ui-native/)). [packages/rift-sheet](packages/rift-sheet/) is a spreadsheet for macOS, iOS, and the browser, and [packages/rift-chat](packages/rift-chat/) is a chat app for macOS and iOS.
- **Agent browser, layout auditor & JS runtime** ([packages/rift-browser](packages/rift-browser/)): pure-Rift headless browser & parallel UI/accessibility/visual verifier with an Arena DOM, HTML5 parser, CSS selector engine, CSS cascade + Flexbox/Grid layout & WCAG 2.1 contrast auditor, zero-Chromium PNG renderer with violation overlays, parallel external CSS/JS subresource loading, QuickJS-NG ES2023 + cooperative `fetch()` hydration (with zero-dep `rift-lite` fallback), persistent stdio server (`serve`), and 10-tool MCP server (`mcp`).
- **Agent-native 2D/3D game engine** ([packages/rift-engine](packages/rift-engine/)): deterministic pure-Rift 2D/3D engine with immutable ECS, fixed-timestep swept AABB physics, JSON scene serialization & Wavefront `.obj` mesh import, 3D raycasting & deterministic grid A* pathfinding, 2D tilemaps/sprites, software Z-buffer triangle rasterizer, procedural 16-bit PCM `.wav` synthesizer, multi-scenario soft-lock & beatability prover, and a macOS window and a web page that draw the world on the GPU ([packages/rift-engine-native](packages/rift-engine-native/)).
- **Terminal UI** ([packages/rift-tui](packages/rift-tui/)): terminal apps from stacks, cards, tables, and inputs. It writes only the cells that changed, runs without a terminal in tests, and has an MCP server that reads the screen and sends keys.
- **Films** ([packages/rift-film](packages/rift-film/)): a film is a Rift program that gives the frame at a time. Ready-made scenes for text, numbers, code, app windows, phones, and ray traced solids, music that follows the cuts, a contact sheet to check a film in one picture, and MP4 files with no `ffmpeg` (macOS).
- **A world in a web page** ([packages/rift-world](packages/rift-world/)): a snowy shore at sunset with a traveller to walk around, drawn with WebGPU. Rift makes the land, the trees, the traveller, and the commands of each frame.
- **Coding agent** ([packages/rift-agent](packages/rift-agent/)): general-purpose multi-provider coding agent written in Rift with provider adapters, structured tool execution, and session orchestration.
- **React & TypeScript bridge** ([packages/rift-react](packages/rift-react/)): run compiled Rift modules in React through WebAssembly (`useRiftWasm`), call HTTP/WebSocket endpoints with typed hooks, and generate declarations with `rift ts-types`.
- **Standard library** ([packages/rift-std](packages/rift-std/)): pure-Rift `std_json`, `std_path`, `std_url`, `std_csv`, `std_toml`, `std_regex`, `std_time`, and `std_cli` — embedded lazily in the compiler (along with `web_http`, `web_client`, `web_html`, `web_auth`, `web_mw`, `web_webhook`, and `web_ws`) for zero-install `import`.
- **3D CAD, roof meshes & rendering** ([packages/rift-3d](packages/rift-3d/)): zero-dependency pure-Rift SDF/CSG CAD engine, exact-polygon 3D roof/house builder with textured multi-material `.glb` + OBJ/MTL/PNG export, 3D roof geometry defect validator (`roof_check`), multi-core studio PNG raymarcher & triangle raytracer, and watertight binary STL/OBJ/GLB exporters — compiles natively or to standalone zero-import WebAssembly (`rift build --wasm --js`). Includes a live browser studio server ([packages/rift-3d-examples/studio](packages/rift-3d-examples/studio/)).
- **Computer vision** ([packages/rift-vision](packages/rift-vision/)): zero-dependency pure-Rift PNG encoding and stored-DEFLATE 8-bit RGB PNG decoding, Gaussian blur, Sobel gradients, Canny edge detection, Otsu thresholding, morphological ops, Standard Hough line detection, Manhattan orientation estimation, and connected-component labeling.
- **Editor extension** ([editors/vscode](editors/vscode/)): syntax highlighting and `rift lsp` integration for VS Code and Grok Build (diagnostics, hover, quick fixes, formatting, go-to-definition).

## Showcases & Examples

- **`docs/showcase.md` / `examples/kv`**: an HTTP key-value service in Rift with a
  concurrency bug, a load client that triggers it, and a recorded trace that replays
  identically on 1 and 8 threads with no network (`sh examples/kv/demo.sh`).
- [**rift-ml**](packages/rift-ml/README.md) computes gradients for matrix operations in Rift.
  The [JEPA examples](packages/rift-ml-examples/README.md) train a model to predict motion
  from a noisy image and run the trained model in a browser with WebAssembly.
  The [Metal backend](packages/rift-ml-metal/README.md) trains the bank shot planner
  on an Apple GPU. The planner scores 1,408 shots before a simulator checks its choice.
- **`examples/microgpt`**, **`examples/gpt2`**, **`examples/qwen`**: pure-Rift ML/LLM
  engines — Karpathy's `microgpt` with gradient check, GPT-2 124M / DialoGPT inference,
  and a Qwen2.5-0.5B-Instruct chatbot with optional Apple Accelerate AMX FFI.
- **`packages/rift-3d-examples/studio`**: interactive pure-Rift live 3D CAD studio server
  serving live `.glb`/`.stl`/`.obj` meshes and multi-core raymarched studio `.png` sheets.
- [**Rift search**](tools/rift-search/) indexes one document per line in parallel.
  It ranks matches with BM25. Pipe queries into
  `rift run --tasks 8 tools/rift-search -- documents.txt 10`.
- [**rlog**](tools/rift-log/) filters JSON Lines and ranks groups by count.
  The tool uses a refined integer for its output limit. See the
  [1 GiB comparison with jq and Python](docs/scorecard.md#counting-errors-in-1-gib-of-logs).
  Run `rift run tools/rift-log -- --count-by http.code < events.jsonl`.
- **`tools/rift-coder`**: MLX SFT + live-verifier GRPO training, evaluation, OpenCode +
  `rift mcp --compact` harness, and adaptive CLI self-repair for local coding models.
- **`examples/wasm`**: pure-Rust `rift build --wasm --js` demo running in Node.js and
  browsers with typed JS/TS marshaling.
- **`examples/system`**: `profile system` + `proved` zero-copy binary packet parser
  (`packet.rift`) and bounded aligned bump allocator (`arena.rift`) with `repr(C)` structs
  and 0 open stops, called from an `app` module (`app_demo.rift`) and compiled freestanding
  with `cc -std=c11 -O3 -ffreestanding -c`.

## Use it from an agent

`rift mcp DIR` is an MCP server over stdio for the project in `DIR` (pass `--compact` to
send the brief guide instead of the full guide in `initialize.instructions` for smaller
local-model contexts; `tools/list` still returns all 15 tools).
It starts one daemon per project; every agent session on that project shares it.

```sh
claude mcp add rift -- /path/to/rift mcp /path/to/project
```

The tools are listed in `docs/guide.md`. Edits are optimistic transactions: each change
names the revision it read, and a stale revision changes nothing. `rift daemon --stop DIR`
stops the daemon; it also stops after an hour without a client.

## Benchmarks

The [scorecard](docs/scorecard.md) compares agent tasks, run times, and memory.
It separates ahead-of-time builds from `rift run`. It also shows the effect of
tuning the Rust and Go implementations. On 2026-12-29, programs built with `--aot-c`
used less CPU time than Rust on 9 of the 10 core programs. The other one (`loop`) was
0.16 ms faster in this run and about the same in another run of that night. Eight of the Rust programs are tuned versions. The Rift programs
used less memory on 4 and more on 6. `rift run`, whose time includes compiling, used less
CPU time than Rust on 2 (`sort` and `strings`) and than Go on 7. A compiled JSON
[server](docs/scorecard.md#http-json-responses) answered 112,279 requests a second with 64
connections, against 105,996 for Rust and 102,540 for Go. It used 40 µs of CPU time
for a request, more than Rust (23 µs) and less than Go (52 µs). See the
[method and requirements](bench/lang/README.md) to reproduce the results on macOS or Linux.

```sh
python3 -B bench/lang/run_suite.py --output target/benchmarks
```

For a short demonstration of a compiler repair, static checks, and replay,
run `python3 -B bench/lang/demo.py` after `cargo build --release --locked`.

## Latency

`rift bench --defs 100000` on an M-series Mac with 28 threads. The generated program
has 100,305 definitions in 500 modules, 1.19 million lines. Each number is the median of
three runs on 2026-12-25 at `ef9aba9`.

| Measurement | Target | Result |
|---|---|---|
| Cold check, all threads | under 1 s | 55 ms |
| Cold check, 1 thread | | 347 ms |
| Body edit, p99 | under 10 ms | 0.013 ms |
| Signature edit, p99 | | 0.025 ms |
| Union variant added or removed, p99 | | 0.050 ms |
| Edit with a typo, 100k names in one module, p99 | under 10 ms | 6.6 ms |
| `rift_edit` transaction on disk (500 files), p99 | under 10 ms | 17.9 ms (p50 9.6 ms) |
| `rift_edit` transaction, half of 100k functions old versions, p99 | under 10 ms | 13.9 ms (p50 7.8 ms) |
| `rift_edit` transaction, 100k functions in one 5.3 MB file | under 10 ms | p50 33 ms; p99 44 ms |
| `rift fmt`, 1.19 million lines in 500 files | | 50–70 ms |
| Save outside Rift, body change in one of 500 files, to `rift_diagnostics`, p99 | under 10 ms | 14.7 ms (p50 8.0 ms) |
| Save outside Rift, signature change, p99 | | 19.2 ms (p50 13.4 ms); via `rift_edit` 15.7 ms (p50 8.8 ms) |
| Save outside Rift, a definition added; removed, p99 | | 9.5 ms; 9.5 ms |
| Save outside Rift, 50 files at once, p99 | | 25.5 ms (p50 20.7 ms) |
| Save outside Rift, 100k functions in one 5.3 MB file, body change, p99 | | 22.0 ms (p50 19.3 ms) |
| Request with nothing changed on disk: look at 500 files, p99 | | 1.2 ms (p50 0.7 ms) |

Edit times are for the in-process store: re-parse, re-check, and dependency update. The
transaction time also covers revision checking, scanning for outside changes, comparing
errors, the write-ahead log record (`F_FULLFSYNC` on macOS, ~5–7 ms), writing the file,
and the journal entry. It includes the impact report of `rift_edit`, which raised the p99
on disk from 14.2 to 17.1 ms when it was added.

## Execution Modes

Three execution modes (`--native` / `RIFT_NATIVE`), all tested for identical semantics:

- **`typed` (default)**: native arm64 and x86_64 machine code built per function from typed IR
  (`src/tir/`, `src/native/`) on macOS and Linux (`aarch64` and `x86_64`), with unboxed numbers,
  inline refcounting, flat numeric lists, borrowed reads, and proved check elimination; falls
  back to `tir` on FreeBSD and Windows.
- **`tir`**: typed IR interpreter, the reference for native codegen.
- **`off`**: stack bytecode interpreter (`src/compile.rs`, `src/vm.rs`), the oracle for
  differential tests.

For deployment, `rift build` produces standalone executables (default bundle or
monomorphized `--aot-c`), WebAssembly (`--wasm --js`), or zero-runtime freestanding C11
object files (`--freestanding`).

## What runs where

| Platform | Checker, tools, AOT | How code runs | Tasks | Channels, `select`, timers |
|---|---|---|---|---|
| arm64 macOS | Full | Machine code by default. | Work (`StackArena` stack switching). | Work (`kqueue`). |
| arm64 Linux | Full | Machine code by default. | Work (`StackArena` stack switching). | Work (`epoll`). |
| x86_64 macOS | Full | Machine code by default. | Work (`StackArena` stack switching). | Work (`kqueue`). |
| x86_64 Linux | Full | Machine code by default. | Work (`StackArena` stack switching). | Work (`epoll`). |
| x86_64 Windows | Full | Typed interpreter (`tir`) by default; bytecode (`off`) available. | Work (`StackArena` stack switching). | Work (`WSAPoll`). |
| FreeBSD | Full | Typed interpreter (`tir`) by default; bytecode (`off`) available. | Work (OS threads). | Timers work (`kqueue`); `channel` and waiting `select` are run-time errors. |

On platforms without stack switching, the checker accepts a program that makes a channel
or uses `select`, and running it stops with the explicit error message:
- `channel`: `channels need stack switching, which this platform does not have yet`
- waiting `select`: `select needs stack switching to wait, which this platform does not have yet`
- stack allocation failure: `the system gave no stack for a task that waits`

Values are reference-counted. A cycle can only close through a channel or a task: a
message sent on a channel that holds that channel, or a task whose result holds that task.
A collector (`src/cycle.rs`) frees these cycles during the run and when it ends. Unstarted
jobs left on a queue when a run stops are freed with their arguments.

## How it stays fast

- Every top-level definition starts at column 0, so a file splits into definitions
  without parsing. Each definition parses on its own.
- Signatures are explicit and call-site generic inference stays local to each call, so
  each body checks against signatures only. No inference crosses a function boundary.
- No macros, compile-time code, overloading, implicit conversions, or trait search.
- Definitions have stable ids. The store records what each signature and body read.
  A body edit re-checks one body. A signature edit re-checks the bodies that use it,
  and only when the resolved signature changed.
- Cold checks parse, resolve signatures, and check bodies in parallel.

## Layout

| Path | Contents |
|---|---|
| `src/lexer.rs`, `src/parser.rs`, `src/ast.rs` | Lexer, per-definition parser, syntax tree |
| `src/check.rs`, `src/exhaust.rs` | Type/effect/profile checker (`SYS001`–`SYS006`), `repr(C)` layout, linear/inout, match exhaustiveness |
| `src/store.rs`, `src/project.rs`, `src/wal.rs` | Incremental workspace, transactions, revisions, policy gates, WAL crash recovery |
| `src/fsafe.rs` | Safe symlink-free directory/file access and locking (Unix `*at`/`fcntl`, Windows Win32) |
| `src/impact.rs` | What a change to a definition can reach (`rift_impact` and the result of `rift_edit`) |
| `src/stops/` | Static stop prover (zone analysis, proved-site reporting, proof auditing, inductive law proving) |
| `src/tir/` | Typed IR, ownership/borrowing passes, release monomorphization (`specialize.rs`), `tir` interpreter |
| `src/native/` | Per-function arm64 & x86_64 JIT (macOS & Linux) and stack switching (macOS, Linux, Windows x86_64) |
| `src/compile.rs`, `src/vm.rs`, `src/value.rs`, `src/items.rs`, `src/map.rs`, `src/array.rs` | Bytecode oracle, values, flat numeric lists, COW maps, dense `F64` `Array` kernels |
| `src/pool.rs`, `src/cycle.rs` | Allocator for small blocks from pages that each thread owns, collector for cycles through channels and tasks |
| `src/tasks.rs`, `src/channel.rs`, `src/poller.rs`, `src/net.rs`, `src/tls.rs` | Multi-threaded tasks, channels, `select`, `kqueue`/`epoll`/`WSAPoll`, TCP/UDP/TLS |
| `src/host.rs`, `src/ffi.rs` | Effects, deterministic record/replay traces, dynamic `extern "C"` FFI |
| `src/bundle.rs`, `src/aot_c.rs`, `src/aot_c_freestanding.rs`, `src/aot_wasm/` | Standalone bundles, C99 AOT, freestanding C11 AOT, pure-Rust WebAssembly + JS/TS codegen |
| `src/pkg.rs`, `src/ed25519.rs` | Content-addressed package manager, transitive resolution, pure-Rust RFC 8032 Ed25519 signing |
| `src/daemon.rs`, `src/mcp.rs`, `src/tools.rs` | Per-project daemon (Unix sockets / authenticated Windows loopback) and MCP server |
| `src/format.rs`, `src/report.rs`, `src/prelude.rift` | Formatter, JSON diagnostics, built-in prelude |
| `packages/rift-std/`, `packages/rift-web/`, `packages/rift-ui/`, `packages/rift-tui/`, `packages/rift-react/` | Pure-Rift standard library, web/DB/serverless stack, UI framework for WASM and native windows, terminal UI framework, and React bridge |
| `packages/rift-film/` | films as Rift programs: scenes, text, solids, music, and MP4 files on macOS |
| `packages/rift-gpu/` | one set of GPU calls and WGSL shaders for WebGPU and Metal |
| `packages/rift-realm/` | a renderer for large outdoor scenes with scanned models, on Metal |
| `packages/rift-world/` | a shore to walk around in a web page: land, plants, a traveller, and a WebGPU renderer |
| `packages/rift-native/`, `packages/rift-ui-native/`, `packages/rift-engine-native/`, `packages/rift-sheet/`, `packages/rift-chat/` | macOS and iOS window, input, and GPU drawing for `rift-ui` and `rift-engine`, a spreadsheet app, and a chat app |
| `packages/rift-browser/`, `packages/rift-engine/`, `packages/rift-agent/`, `packages/rift-3d/`, `packages/rift-vision/` | Pure-Rift agent browser, deterministic 3D game engine, coding agent, 3D SDF/CAD/roof-mesh/PNG/STL/OBJ/GLB engine (+ validator & live studio), and computer vision package |
| `tools/rift-coder/`, `site/` | Local model training/eval/MCP harness (`rift-coder`) and Pylon website (`rift.stack0.app`) |
| `docs/guide.md`, `docs/guide-brief.md`, `docs/plan.md` | Embedded agent guides and roadmap |
| `tests/` | Checker, runtime, multi-mode parity, daemon, WAL, sync, networking, FFI, WASM, packages, `system` profile, and fault-injection suites |

## Tests that matter most

- `sh scripts/verify.sh` runs `fmt`, `clippy`, release tests in `typed`, `tir`, `off`, and
  `RIFT_AUDIT_PROOFS=1` modes, end-of-entry network stress tests, debug assertions,
  macOS fault-injection tests, and Miri over all unsafe runtime modules.
- `incremental_results_match_a_cold_rebuild` compares incremental edits against full
  rebuilds after every edit; `tests/sync.rs` compares in-place outside saves against
  rebuilds across 2,000 generated save sequences.
- `tests/guide.rs` verifies exact 1:1 parity between `docs/guide.md` and every prelude
  signature, effect, MCP tool, and diagnostic code in the compiler.

## License

Dual-licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this repository by you, as defined in the Apache-2.0 license, shall be
dual-licensed as above, without any additional terms or conditions.
