# Stack0 Rift

A programming language for AI agents. The compiler checks a program fast enough that an
agent gets feedback after every edit.

Status: v0.0.1. The checker and a bytecode interpreter work, with record and replay of
effects. See `docs/plan.md` for the full plan and `docs/guide.md` for the language as
it exists today.

## Commands

```sh
cargo build --release
./target/release/rift check examples          # check .rift files
./target/release/rift check --json examples   # diagnostics with repairs, as JSON
./target/release/rift run examples/dice       # run main
./target/release/rift run examples/dice --record run.trace
./target/release/rift run examples/dice --replay run.trace
./target/release/rift guide                   # the agent guide for this version
./target/release/rift bench --defs 100000     # latency on a generated program
cargo test
```

## Latency

`rift bench --defs 100000` on an M-series Mac with 28 threads. The generated program
has 100,003 definitions in 500 modules, 1.19 million lines.

| Measurement | Target | Result |
|---|---|---|
| Cold check, all threads | under 1 s | 100 ms |
| Cold check, 1 thread | | 293 ms |
| Body edit, p99 | under 10 ms | 0.011 ms |
| Signature edit, p99 | | 0.016 ms |
| Union variant added, p99 | | 0.032 ms |
| Edit with a typo, 100k names in one module, p99 | under 10 ms | 5.5 ms |

Edit times are for the in-process store: re-parse, re-check, and dependency update.
They do not include a daemon round trip, because there is no daemon yet.

## Interpreter

The interpreter runs bytecode compiled per function and cached until the body is
checked again. `fib(30)` plus a 10-million-step loop takes 0.5 s; CPython 3 takes
0.78 s for the same program. Native code comes in phase 6.

Memory is reference counted. Heap values never change after they are built and there
are no closures, so no value can point back to itself. Mutable heap objects or closures
will need a tracing collector.

## How it stays fast

- Every top-level definition starts at column 0, so a file splits into definitions
  without parsing. Each definition parses on its own.
- Signatures are explicit and type arguments in calls are written out, so each body
  checks against signatures only. No inference crosses a function boundary.
- No macros, compile-time code, overloading, implicit conversions, or trait search.
- Definitions have stable ids. The store records what each signature and body read.
  A body edit re-checks one body. A signature edit re-checks the bodies that use it,
  and only when the resolved signature changed.
- Cold checks parse, resolve signatures, and check bodies in parallel.

## Layout

| Path | Contents |
|---|---|
| `src/lexer.rs` | Tokens and token hashing |
| `src/parser.rs` | File splitting and per-definition parsing |
| `src/ast.rs` | Syntax tree |
| `src/check.rs` | Signature resolution and body checking |
| `src/store.rs` | Workspace, incremental edits, diagnostic locations, bytecode cache |
| `src/compile.rs` | Bytecode compiler |
| `src/vm.rs` | Interpreter |
| `src/host.rs` | Effects, traces, record and replay |
| `src/value.rs` | Run-time values |
| `src/synth.rs` | Generated programs for benchmarks |
| `src/bench.rs` | Latency benchmark |
| `src/prelude.rift` | Built-in declarations |
| `docs/guide.md` | Agent guide, embedded in the binary |
| `docs/plan.md` | Design and implementation plan |
| `tests/check.rs` | Diagnostics, repairs, incremental consistency, CLI |
| `tests/run.rs` | Program semantics, run-time errors, record and replay |
| `tests/review_phase1.rs` | Regression tests for the phase 1 review |
| `tests/review_phase2.rs` | Regression tests for the phase 2 review |

## Tests that matter most

- `incremental_results_match_a_cold_rebuild` makes a sequence of edits (body edits,
  renames, removals, syntax errors, type changes) and compares the incremental
  result with a full rebuild after each edit.
- The repair tests apply each repair and check that the result has no errors.
