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
Decided 2026-11-08: Rift replaces TypeScript everywhere in Stack0, starting with Pylon apps (server functions, schema, policies, SSR pages). Later it also replaces Rust and Swift through the `system` profile and native targets.

Pylon runs app functions on Bun, so Rift compiles to JavaScript first. That gives running programs, Pylon deployment, and two-way interop with existing TypeScript during the move. Native code and WASM come later.

## Phases
0. Done. Synthetic program generator, latency bench, agent guide draft.
1. Mostly done. Per-definition parser, type and effect checker, incremental store, JSON diagnostics with repairs. Missing: structured edits, versioned interfaces, preamble edits.
2. JavaScript backend. One JS module per definition revision, cached by hash. A small runtime on Bun. Every effect goes through the runtime so runs can be recorded and replayed. Typed `extern` bindings to JS/TS modules with declared effects; generated `.d.ts` so TypeScript can call Rift. Done when Rift code runs and a TS file calls it.
3. Pylon layer. Entities and policies as Rift types, server functions with a `db` effect, `pylon` builds and deploys `.rift` files. Done when one server function in a live Pylon app is Rift.
4. UI. A component model for SSR and hydration, without macros. Needs its own syntax design. Done when one Pylon page renders from Rift.
5. Agent interface. Persistent daemon and store, MCP tools, multi-agent transactions, versioned interfaces.
6. Decision gate. Port a slice of a real Pylon app. Compare agent throughput and correctness with the TypeScript version and with Vercel Zero.
7. Packages. Content-addressed, authority from signatures. npm access through typed bindings in an isolated worker.
8. Native code and WASM. Cranelift baseline per function; release builds use LLVM.
9. `system` profile. Ownership, no GC, freestanding. Then replace Rust code, starting with small tools.
10. Proof tier.

## Prior art
- Vercel Zero (vercel-labs/zerolang): graph-first store, a `World` capability, JSON diagnostics with repair plans, skills shipped with the compiler. Run agent tasks in it before phase 1.
- Bend 2: a proof gate with 0.1s checks; no inference; a kernel formalized in Lean. Its clang native builds are slow (about 62s for 1k lines). Proofs cost about 3x the code when there is no lemma library.
- Unison (content-addressed code), Hylo (mutable value semantics), Austral (linear types), rustc (incremental queries).

## Unresolved questions
- Open source from day one?
- Rust or Zig for the compiler?
- Which Pylon app slice for the decision gate?
- UI syntax: how components and markup look without macros or JSX.
- Also register rift-lang.org?
