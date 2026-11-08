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
- Builds: one global content-addressed artifact store. LLVM and specialization run only for release builds, once per function revision.
- Proof tier (later): `law` declarations, a proof gate on commit, a kernel formalized in Lean, a lemma library.
- Agent interface: an MCP server, a 5k-token guide shipped with the compiler and matched to its version, diagnostics with repair operations.

## Stack
- The compiler and runtime are in Rust. The runtime and GC move to the Rift `system` profile later.
- One persistent daemon holds the store, the query engine, and the runtime. The CLI and the MCP server are thin clients.
- Store: an append-only object log plus an index (redb or SQLite).
- Query engine in the style of salsa. Evaluate the salsa crate first.
- Interned type IDs, flat node arrays, per-function arenas, effect sets as bitsets, reverse dependency lists.

## Phases
0. Measuring tools. A synthetic program generator and a latency harness. An agent benchmark with the same repo in strict TypeScript, typed Python, and Vercel Zero. A draft of the 5k-token guide.
1. Front end and store. Grammar, a per-definition parser, the type checker, effects, transactions, structured diagnostics. Done when the latency targets pass on a stated machine.
2. Interpreter and runtime. Bytecode, GC, tasks, affine handles, effect recording and replay. Done when the benchmark programs run and a failure replays.
3. Agent interface. MCP tools, multi-agent transactions, versioned interfaces, a translated example corpus.
4. Decision gate. Correct tasks per agent-hour against TypeScript, Python, and Zero. Target: 25% more throughput with no correctness loss.
5. Packages and the Python worker bridge.
6. Native code. Cranelift baseline per function; release builds use LLVM with deduplicated specialization.
7. `system` profile. Prototype a zero-copy parser and an allocator first. Rewrite the GC and scheduler in Rift.
8. Proof tier.

## Prior art
- Vercel Zero (vercel-labs/zerolang): graph-first store, a `World` capability, JSON diagnostics with repair plans, skills shipped with the compiler. Run agent tasks in it before phase 1.
- Bend 2: a proof gate with 0.1s checks; no inference; a kernel formalized in Lean. Its clang native builds are slow (about 62s for 1k lines). Proofs cost about 3x the code when there is no lemma library.
- Unison (content-addressed code), Hylo (mutable value semantics), Austral (linear types), rustc (incremental queries).

## Unresolved questions
- Open source from day one?
- Rust or Zig for the compiler?
- Which repos for the benchmark: a Pylon app slice or public repos?
- Should Rift ever replace TypeScript in Pylon apps?
- Also register rift-lang.org?
