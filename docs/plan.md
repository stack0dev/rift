# Stack0 Rift: implementation plan

A programming language for AI agents. Compile time must be immediate.

## Name
- Product: Stack0 Rift. CLI: `rift`. File extension: `.rift`.
- Repo in the Stack0 GitHub org. Crates: `stack0-rift`, `riftc`. Docs: rift.stack0.dev.
- Taken elsewhere: GitHub orgs `rift` and `riftlang`, the `rift` crate and npm package, rift.dev, riftlang.dev. Hobby languages only; no established language uses the name.

## Design summary
- Store: stable SymbolIds and immutable revisions; interface, body, and docs hashed separately. Text edits and structured edits become the same atomic transaction.
- Syntax like TypeScript, with a small semantic model: nominal records, tagged unions, exhaustive match, explicit generics passed as dictionaries, inference only inside bodies.
- No macros, compile-time execution, implicit conversions, overloading, `any`, or trait search.
- Signatures list effects, errors, ownership (`borrow`, `inout`, `consume`), and contracts.
- Latency targets: a body edit under 10ms at p99; an interface edit reports the affected set at once; a cold check of 100k definitions under 1s.
- Interface changes are versioned. Old callers keep the old revision; migrations are tracked.
- `app` profile: GC with per-task heaps, structured tasks, green threads, no async/await split.
- `system` profile: no GC, no runtime, allocator and `Unsafe` capabilities, second-class references, linear resources, explicit layout. `app` code can call `system` code; the reverse is not allowed.
- All effects go through the runtime, so failures replay exactly. Tests use a seeded scheduler.
- Packages: no code runs at install time, content-hash pins, symbol-level dependencies, authority derived from signatures, authority diffs on upgrade, signed revisions, a store with GC.
- Builds: one global content-addressed artifact store. Standalone AOT binaries (`rift build` via LLVM or C emission) and specialization for release builds, once per function revision.
- Proof tier: `law` declarations and `rift stops` static proving are live; next is a commit-blocking gate with human-locked laws, optional inductive lemmas where automatic proving gives up, and later a kernel formalized in Lean.
- Agent interface: an MCP server, a 5k-token guide shipped with the compiler and matched to its version, diagnostics with repair operations.

## Stack
- The compiler and runtime are in Rust. The runtime and GC move to the Rift `system` profile later.
- Self-hosting rule: dogfood a Rift-in-Rift frontend/formatter whenever useful as a testbed, but switch the production compiler only after standalone AOT `rift build` and packages exist and still meet the <1s cold-check and <10ms edit targets.
- One persistent daemon holds the store, the query engine, and the runtime. The CLI and the MCP server are thin clients.
- Store: an append-only object log plus an index (redb or SQLite).
- Query engine in the style of salsa. Evaluate the salsa crate first.
- Interned type IDs, flat node arrays, per-function arenas, effect sets as bitsets, reverse dependency lists.

## Scope
Decided 2026-11-08: Rift is a general-purpose language meant to replace the languages in use today, from application code (TypeScript, Python, Go) to systems code (Rust, C). It is independent of any Stack0 product or framework.

Near-term winning wedge: high-assurance, deterministically replayable services, agent runtimes, and inference/serving control planes (calling GPU/ML kernels like CUDA, Metal, or ggml over C FFI). A custom GPU kernel or HVM compiler is explicitly out of scope.

Long-term goal: rebuild Pylon on Rift. Pylon has a Rust server and runs app code on Bun, so this needs the `system` profile, the app profile, and a UI story. It is a proving target for a mature Rift, not a driver of near-term phases.

## Phases
0. Done. Synthetic program generator, latency bench, agent guide draft.
1. Done. Per-definition parser, type and effect checker, incremental store (~187 ms cold check for 100k defs, <1 ms incremental edits), JSON diagnostics with repairs, structured edits, versioned interfaces.
2. Done. Typed IR (`tir`) and custom arm64/x86_64 native JITs (`typed`, default), bytecode oracle (`off`), reference counting with flat numeric lists and inline codegen, checked integer arithmetic, `Bytes` and bit operations, opaque dense `F64` `Array` with 61 shape/indexing/elementwise/reduction/axis/`matmul` kernels and scalar `f64_*` math (plan 105), contracts, `example`s, `law`s, full effect record-and-replay (`rift trace`), multi-threaded tasks (`spawn`/`wait`) with single-stack `typed` execution and a fixed-reservation 256-slot `StackArena` with eviction copy-out/restore (plan 090, 10k+ concurrent waiting tasks in bounded OS VM regions), channels, `select`, TCP/UDP/TLS networking (`net_*`, `udp_*`, `tls_*` with dynamic OpenSSL), timers (`sleep_ms`, `*_within`), files, processes, and JSON. Left: a tracing collector once heap values can mutate.
3. Done. Per-project daemon, MCP server with ten tools, optimistic multi-agent transactions with rollback, rename across modules, repairs as transactions, file sync, journal, WAL durability, versioned interfaces (`change_signature`, `rift_migrations`), dry-run behavior diffs, and `.rift/policy.json` commit gates (`lock_laws`, `block_failed_laws`, `block_unproved_laws`, `block_open_stops`) with CLI `rift policy init|show` and `rift check --policy`.
4. Decision gate (current priority — run before Phases 5–7). Two measures on 10–15 held-out tasks (bug fixes, concurrency/replay debugging, API migrations) in strict TypeScript, Go/Rust, typed Python, and Rift (plus a tooling-only control arm where practical):
   - Throughput: correct tasks per agent-hour for frontier models. Target: 25% more with no loss in correctness.
   - Model lift: how close cheap open models (small open-weight models served locally or cheaply) get to frontier models. Report correct tasks per dollar too.
5. C FFI, standalone AOT (`rift build`), and Packages. Done: `extern "C"` C FFI with explicit `ffi` effect, `dlopen`/`dlsym`, `ffi`-effected C memory/pointer helpers (`c_alloc`, `c_free`, `c_read_u64`, `c_write_u64`, `c_read_bytes`, `c_write_bytes`, `c_read_text`), deterministic record/replay, and end-to-end `libsqlite3` bindings (`src/ffi.rs`, `tests/ffi.rs`); standalone executables via `rift build` (full-runtime bundles and `--aot-c` TIR → C99 native binaries compiling all 11 single-threaded `bench/lang/rift` programs including `json` and NEON-accelerated `strings` plus real `libsqlite3` binaries and POSIX OpenSSL TLS networking, `src/bundle.rs`, `src/aot_c.rs`, `tests/build.rs`, `tests/build_tls.rs`); and content-addressed packages via `rift pkg` (`rift.json`/`rift.lock`/`rift.sig`, local paths, `git+` commit-pinned repos, `.rift`/`.tar.gz` URLs, SHA-256 `.rift/store/` + shared `~/.rift/store/` cache, zero install-time code execution, transitive dependency resolution with diamond deduplication & orphan pruning, pure-Rust RFC 8032 Ed25519 `keygen`/`sign`/`verify` & pinned signer verification, signature-derived authority audit, authority-diff gating on upgrade, store GC, and read-only daemon/MCP integration with `rift_status.packages`, `src/ed25519.rs`, `src/pkg.rs`, `src/project.rs`, `src/tools.rs`, `tests/pkg.rs`).
6. Release optimization and WASM. Done: pure-Rust zero-dependency WebAssembly 1.0 AOT backend (`rift build --wasm [--js]`, `src/aot_wasm/`, `tests/build.rs`) lowering reachable TIR with proved check elimination, structured nested `block`/`loop` CFG emission, inline COW/RC hot paths, full WASI preview1 stdlib (`fd_write`, `clock_time_get`, `random_get`, `args_sizes_get`/`args_get`, `proc_exit`), and `--js` generating zero-dependency `.mjs` + `.d.ts` bindings marshaling `Text`, `Bytes`, `List<T>`, `Map<K, V>`, `Option<T>`, `Result<T, E>`, `record`, and tagged `union` types across browsers, Node.js, Deno, and Bun; plus release TIR monomorphization and closure devirtualization (`src/tir/specialize.rs`, shared by `--aot-c` and `--wasm`, eliminating boxing and `call_indirect` in generic HOFs like `list_map`/`list_fold`/`list_filter` — 2.46× speedup on `bench/lang/rift/records.rift` in `--wasm`, 175.8 ms → 71.4 ms); plus `rift pkg list`, `rift pkg remove [--gc]`, `rift pkg update`, and `upgrade --dry-run` (`src/pkg.rs`, `tests/pkg.rs`).
7. `system` profile. Done: `profile system` / `profile app` preamble directive, static checker enforcement (`SYS001` no GC/runtime-managed types, `SYS002` one-way `app` -> `system` call boundary & zero-allocation prelude allowlist, `SYS003` no `spawn`/`select`/runtime effects outside `ffi`, `SYS004` explicit `repr(C)` record layout with exact C99/LP64 size/align/offset computation, `SYS005` static `linear` resource types with defining-module `consume`, `SYS006` second-class exclusive `inout` references), zero-libc/zero-heap freestanding C11 AOT backend (`rift build --freestanding` / `--emit-c --freestanding`, `src/aot_c_freestanding.rs`, `_Static_assert` layout verification, zero-copy C pointer lowering for `inout`, proved-site trap elimination), and `examples/system/` (`proved` zero-copy binary packet parser + aligned bump-allocator math + `app` caller, `tests/system.rs`). Next: rewriting the runtime/GC in Rift.
8. Proof tier (partially pulled forward). Done: `law` declarations, `rift stops` static range/difference prover with immutable record-field tracking (`AVal::Rec`), pure callee symbolic unfolding and strong well-founded inductive `law` proving over recursive functions, explicit zero-runtime-cost `lemma [module.]name(args)` statements with sound acyclic proved-law verification and transitive incremental invalidation, proved check elimination (`plans/096–098`), `.rift/policy.json` locked-law & `0 open stops` commit gates in `rift_edit`, and CLI `rift policy init|show` + `rift check --policy`. Next: a proof kernel formalized in Lean.

## Shipped in v0.1.0
- Web framework (`packages/rift-web`): 10-module package covering `web_db`, `web_http` (HTTP/1.1 + HTTPS), `web_auth` (HMAC-SHA256 sessions & tenant scopes), `web_html` (auto-escaping SSR), `web_sqlite`, `web_pg` (SCRAM-SHA-256, TLS, actor-backed `PgPool`, `LISTEN`/`NOTIFY`), `web_ws` (RFC 6455), `web_migrate`, `web_client` (HTTP/HTTPS client with chunked decoding & redirect handling), and `web_mw` (CORS, CSRF, channel-backed rate limiter, structured JSON access logs, safe static files), plus the `notes` and `live-board` examples.
- Frontend & TypeScript bridge: `rift ts-types` (`.d.ts` emission for JSON and WASM wire formats) and `@rift/react` (`packages/rift-react`, React client, hooks, SSE streams, WebSocket client/hook, islands hydration, and WASM loader).
- Project scaffolding & editors: `rift new <dir> [--template basic|web|fullstack]`, built-in `rift lsp` server, and the VS Code and Grok Build extension (`editors/vscode`).
- Cross-platform runtime & AOT: `--aot-c` POSIX TLS (`tls_*` via OpenSSL), Windows x86_64 stack switching for tasks/channels/`select`, and zero-dependency release installers (`scripts/install.sh`, `scripts/install.ps1`).

## Prior art
- Vercel Zero (vercel-labs/zerolang): graph-first store, a `World` capability, JSON diagnostics with repair plans, skills shipped with the compiler. Run agent tasks in it before phase 1.
- Bend 2: a proof gate with 0.1s checks; no inference; a kernel formalized in Lean. Its clang native builds are slow (about 62s for 1k lines). Proofs cost about 3x the code when there is no lemma library.
- Unison (content-addressed code), Hylo (mutable value semantics), Austral (linear types), rustc (incremental queries).

## Unresolved questions
- Open source from day one?
- Rust or Zig for the compiler?
- Which public repos for the decision gate?
- UI: how Rift writes user interfaces (web and native) without macros or JSX.
- Also register rift-lang.org?
