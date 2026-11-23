# Stack0 Rift

A programming language for AI agents. The compiler checks a program fast enough that an
agent gets feedback after every edit.

Status: v0.0.1. The checker, a bytecode interpreter with record and replay of effects,
and an MCP server for agents work. See `docs/plan.md` for the full plan and `docs/guide.md` for the language as
it exists today.

## Commands

```sh
cargo build --release
./target/release/rift check examples          # check .rift files
./target/release/rift check --json examples   # diagnostics with repairs, as JSON
./target/release/rift fmt examples            # format in place (--check lists files)
./target/release/rift run examples/dice       # run main
./target/release/rift run examples/dice --record run.trace
./target/release/rift run examples/dice --replay run.trace
./target/release/rift guide                   # the agent guide for this version
./target/release/rift bench --defs 100000     # latency on a generated program
sh scripts/verify.sh                          # format check, clippy, tests, fault tests, Miri
```

## Showcase

`docs/showcase.md`: a key-value service over HTTP in Rift (`examples/kv`) with a
concurrency bug, a load client in Rift that finds it, and a recording of the failing run
that replays with the same output on 1 and on 8 threads, with no network.
`sh examples/kv/demo.sh` runs it on loopback.

## Use it from an agent

`rift mcp DIR` is an MCP server over stdio for the project in DIR. It starts one daemon
per project; every agent session on that project shares it.

```sh
claude mcp add rift -- /path/to/rift mcp /path/to/project
```

The tools are listed in `docs/guide.md`. Edits are optimistic transactions: each change
names the revision it read, and a stale revision changes nothing. `rift daemon --stop
DIR` stops the daemon; it also stops after an hour without a client.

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
| Edit with a typo, 100k names in one module, p99 | under 10 ms | 5.7 ms |
| `rift_edit` transaction on disk (500 files), p99 | under 10 ms | 10.6 ms (p50 8.1 ms) |
| `rift_edit` transaction, half of 100k functions old versions, p99 | under 10 ms | 10.1 ms (p50 7.2 ms) |
| `rift_edit` transaction, 100k functions in one 5.3 MB file | under 10 ms | p50 22 ms; p99 30 ms |
| `rift fmt`, 1.19 million lines in 500 files | | 50–70 ms |
| Save outside Rift, body change in one of 500 files, to the answer of `rift_diagnostics`, p99 | under 10 ms | 27.1 ms (p50 18.7 ms); 574 ms when every save built everything again |
| Save outside Rift, signature change, p99 | | 26.0 ms (p50 18.8 ms); the same change through `rift_edit` 15.4 ms (p50 8.9 ms) |
| Save outside Rift, a definition added; removed, p99 | | 18.8 ms; 19.6 ms |
| Save outside Rift, 50 files at once, p99 | | 40.1 ms (p50 34.0 ms) |
| Save outside Rift, 100k functions in one 5.3 MB file, body change, p99 | | 31.3 ms (p50 27.3 ms) |
| Request with nothing changed on disk: the look at 500 files, p99 | | 1.0 ms (p50 0.6 ms) |

Edit times are for the in-process store: re-parse, re-check, and dependency update. The
transaction time also covers the revision check, the scan for outside changes, comparing
errors, the write-ahead log record, writing the file, and the journal entry. It does not
include the socket round trip to the daemon.

Each transaction waits until the disk stores its log record, so a commit survives a power
loss. On this Mac that wait (`F_FULLFSYNC`) takes 5 to 7 ms, and it is most of the
transaction time; before the log, a transaction took about 2 ms. The 5.3 MB file is
written twice, once to the log and once to the file.

A save outside Rift is a file written by an editor, an agent's own file tools, or git.
The daemon finds it at the next request, by the stamps of the files, and reads only the
files that changed. The rows for saves outside Rift are from 2026-11-22, with a load
average of 2.5, and run from the end of the write to the answer of the next
`rift_diagnostics` request, without the socket. Of the 18.7 ms of a body change, two
waits for the disk take about 5 ms each: one flushes the journal entry of the save
before, and one stores the record of the new snapshot before any revision that uses it
can be read. A `rift_diagnostics` request with nothing changed takes 3.3 ms on 100,000
definitions, the look at the 500 files included, which takes 0.6 to 1.3 ms.
Finding what changed in the file takes 0.2 ms, and checking it again about 1 ms. In
the 5.3 MB file, finding what changed takes 14 ms: 5.1 ms to read the file and cut it
into definitions, and the rest for the hash of its text and the comparison of 100,000
definitions. A save that adds, removes, or renames a file, changes the lines before the
first definition, or holds a definition that does not parse builds everything again:
555 ms for the 500 files and 242 ms for the one file.

A change is found by the stamp of its file: length, modification time, change time, and
inode. A file whose content changed while all four stayed the same is not seen. Before
saves were taken in place, the next save of any other file read every file again and
picked such a file up; now only a rebuild does. Reading and hashing every file at each
save would keep that: by the measurement of the 5.3 MB file, about 50 ms more for the
18.8 MB of the 500 files. It is not built.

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
| `src/project.rs` | Files, revisions, transactions, rename, journal, crash recovery |
| `src/fsafe.rs` | File access through directory handles, without following links |
| `src/format.rs` | The formatter |
| `src/wal.rs` | Write-ahead log records and disk flushes |
| `src/tools.rs` | The agent tools |
| `src/daemon.rs` | Per-project daemon over a Unix socket |
| `src/mcp.rs` | MCP server over stdio |
| `src/report.rs` | Diagnostics as JSON |
| `src/synth.rs` | Generated programs for benchmarks |
| `src/bench.rs` | Latency benchmark |
| `src/prelude.rift` | Built-in declarations |
| `docs/guide.md` | Agent guide, embedded in the binary |
| `docs/plan.md` | Design and implementation plan |
| `tests/check.rs` | Diagnostics, repairs, incremental consistency, CLI |
| `tests/run.rs` | Program semantics, run-time errors, record and replay |
| `tests/review_phase1.rs` | Regression tests for the phase 1 review |
| `tests/review_phase2.rs` | Regression tests for the phase 2 review |
| `tests/project.rs` | Transactions, rename, file sync, tools, two MCP sessions |
| `tests/review_phase3.rs` | Regression tests for the phase 3a review |
| `tests/versions.rs` | Versioned interfaces and migrations |
| `tests/review_phase3b.rs` | Regression tests for the phase 3b review |
| `tests/review_phase3c.rs` | Regression tests for the review of the phase 3b fixes |
| `tests/sync.rs` | Saves made outside Rift, taken in place, against a copy of the project that rebuilds |

## Tests that matter most

- `incremental_results_match_a_cold_rebuild` makes a sequence of edits (body edits,
  renames, removals, syntax errors, type changes) and compares the incremental
  result with a full rebuild after each edit.
- The repair tests apply each repair and check that the result has no errors.
- `tests/sync.rs` makes the same saves in two copies of a project, takes them in place
  in one and by a rebuild in the other, and compares the two after every save, for
  each kind of save and for 2,000 generated sequences of saves.
