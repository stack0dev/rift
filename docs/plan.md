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

## Scope
Decided 2026-11-08: Rift is a general-purpose language meant to replace the languages in use today, from application code (TypeScript, Python, Go) to systems code (Rust, C). It is independent of any Stack0 product or framework.

Long-term goal: rebuild Pylon on Rift. Pylon has a Rust server and runs app code on Bun, so this needs the `system` profile, the app profile, and a UI story. It is a proving target for a mature Rift, not a driver of near-term phases.

## Phases
0. Done. Synthetic program generator, latency bench, agent guide draft.
1. Mostly done. Per-definition parser, type and effect checker, incremental store, JSON diagnostics with repairs. Missing: structured edits, versioned interfaces, preamble edits.
2. Interpreter and runtime. Done: bytecode cached per definition revision, reference counting (complete while values are immutable and acyclic), checked integer arithmetic, contracts at run time, effects through the runtime with record and replay, lists (`[...]`, indexing, `for`, `break`, `continue`; a list grows in place when nothing else refers to it), text functions and number conversions in the prelude, text ordering, maps (insertion order, changed in place when nothing else refers to them), JSON, list sorting and searching, nested and literal patterns, function values and closures, files, standard input and error, environment, processes, and exit status, all recorded and replayed. Left: network access (HTTP needs a TLS library, the first dependency besides libc); structured tasks and affine handles, which first need syntax; a tracing collector once heap values can change.
3. Agent interface. Done (3a): per-project daemon, MCP server with ten tools, optimistic multi-agent transactions with rollback, rename across modules, repairs as transactions, file sync, journal. Done (3b): versioned interfaces. `change_signature` keeps the current function as `name_vN` with `replaced_by name` and points existing callers at it; transactions may not add references to old versions; `rift_migrations` tracks remaining callers, owner, and snapshot. Functions only; types change with `replace`. Durability: commits go through a write-ahead log flushed to the disk (one flush per commit); checkpoints flush the files and empty the log.
4. Decision gate. Two measures, on the same held-out tasks (bug fixes, API migrations, replay debugging) in strict TypeScript, typed Python, Vercel Zero, and Rift:
   - Throughput: correct tasks per agent-hour for frontier models. Target: 25% more with no loss in correctness.
   - Model lift: how close cheap open models (small open-weight models served locally or cheaply) get to frontier models. The question is whether Rift's explicit signatures, structured errors with repairs, and fast checks let a cheap model in Rift match a frontier model in TypeScript. Report correct tasks per dollar too.
5. Packages and FFI. Content-addressed packages, authority from signatures, foreign libraries in isolated workers.
6. Native code and WASM. Cranelift baseline per function; release builds use LLVM with deduplicated specialization. WASM covers browsers.
7. `system` profile. Ownership, no GC, freestanding. Prototype a zero-copy parser and an allocator first. Rewrite the GC and scheduler in Rift.
8. Proof tier.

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
