# Rift scorecard

The goal is a language for AI agents that is better than existing languages in
every respect. This file lists each respect, the languages to beat, how it is
measured, and where Rift stands. A row is "ahead" or "behind" only when a
measurement says so. Update a row in the same commit that changes its number.

Measured on 2026-11-09 at commit `f518f83`, on an Apple M3 Ultra (28 cores),
macOS, with Python 3.13.7, Node 22.19.0, and Go 1.25.4, except where a section
gives its own date.

## Summary

| Respect | Languages to beat | Status |
|---|---|---|
| Agent success | TypeScript, Python | Not measured on frontier models (see Cheap-model success for local open-model baseline) |
| Cheap-model success | TypeScript, Python | [One local model](#cheap-model-success) passed 22/24 neutral tasks in Rift and 18/24 in strict TypeScript. One trial per task. The difference was inconclusive. Python remains unmeasured. |
| Check latency | TypeScript, Go, Python with a type checker | See [fresh CLI processes](#compiler-and-static-analysis) and [incremental checks](#check-latency). No cross-language comparison. |
| Diagnostics an agent can act on | TypeScript, Rust | Not compared. `rift stops` gives each place a function can stop a verdict: proved, open, or fails (plan 096) |
| Safe edits by several agents | Any language with git | Not compared |
| Changing an interface | Any | Not compared |
| Record and replay | Any | [Settlement replay](#settlement-replay) reproduced the fault and the corrected output on 1, 4, and 8 threads. No cross-language comparison. |
| Run speed | Python, Node, Go, Rust | [Ten core programs](#run-speed-and-memory-use) against tuned Rust and Go<br>Rift AOT vs Rust (7 lower, 2 close, 1 higher) and Go (9 lower, 1 close, 0 higher)<br>`rift run` vs Rust (2 lower, 0 close, 8 higher) and Go (3 lower, 0 close, 7 higher) |
| Memory use | Python, Node, Go, Rust | [Ten core programs](#run-speed-and-memory-use) against tuned Rust and Go<br>Rift AOT vs Rust (4 lower, 0 close, 6 higher) and Go (5 lower, 1 close, 4 higher)<br>`rift run` vs Rust (0 lower, 0 close, 10 higher) and Go (0 lower, 0 close, 10 higher) |
| Program size | Python, Node, Go | Behind: about twice the bytes of Python |
| Expressiveness | TypeScript, Rust, Go | Behind |
| Concurrency | Go, Rust | See [JSON throughput, latency, and idle memory](#http-json-responses) against Go. Earlier [task and channel measurements](#concurrency) cover worker scaling and waiting tasks. |
| Mutable data | All | Not built |
| Libraries and packages | All | Behind. Content-addressed signed packages (`rift pkg`, Ed25519 verification, authority diffs) and first-party packages (`rift-std`, `rift-web` with batteries & serverless WASM adapter, `rift-ui`, `rift-react`, `rift-agent`, `rift-3d`, `rift-vision`) exist, but the ecosystem is early |
| Systems programming | Rust, C | `profile system` shipped (`repr(C)`, `linear` resources, exclusive `inout`, zero-libc `--freestanding` C11 AOT backend, `Bytes` and bit ops); not yet benchmarked head-to-head against Rust/C systems code |
| Model familiarity | TypeScript, Python | Behind |

## Agent success

The measure is correct tasks per agent-hour on held-out tasks (bug fixes, API
migrations, replay debugging), in Rift and in each language to beat. The target
in `docs/plan.md` is 25% more than strict TypeScript with no loss in
correctness.

The [benchmark](../bench/README.md) has 36 paired tasks and two sets of four
harder tasks. The measured comparison below used a local model. We still need
a frontier model and typed Python tasks. We also need to control for differences
in the tools and language guides.

## Cheap-model success

The measure is how close a small open model in Rift gets to a frontier model in
TypeScript on the same tasks, and correct tasks per dollar.

Measured on 2026-12-04 on an Apple M3 Ultra running local Ollama
(`inkling-2-mini:latest`, `--think low`, `--max-turns 25`, `--timeout 480`,
`$0.00` API cost) across all 36 tasks in `bench/measured.txt` (`n = 1` counted
run per task per language; 72 counted runs, 4 uncounted runs left out due to
transient runner/environment errors). Rift ran with `--brief-guide true`
(14.5 KB brief guide, ~3.6k tokens) and `--rift-mcp true` (`rift mcp` tools
attached alongside the 6 base tools); strict TypeScript ran with the 6 base
tools (`tsc -p .`, `node`).

Primary comparison — `group neutral` (24 tasks, 48 runs):

| Language | Kind | Passed | Rate (95% CI) | Correct / agent-hour | Output tok / correct | Timed out |
|---|---|---:|---:|---:|---:|---:|
| Rift MCP | `fix` | 8 / 8 | 100.0% (67.6%–100.0%) | 54.82 | 3,854 | 0 |
| Rift MCP | `change` | 5 / 6 | 83.3% (43.6%–97.0%) | 25.06 | 9,998 | 0 |
| Rift MCP | `trace` | 9 / 10 | 90.0% (59.6%–98.2%) | 18.01 | 8,828 | 1 |
| **Rift MCP** | **all** | **22 / 24** | **91.7% (74.2%–97.7%)** | **26.03** | **7,285** | **1** |
| TypeScript | `fix` | 6 / 8 | 75.0% (40.9%–92.9%) | 15.61 | 14,164 | 0 |
| TypeScript | `change` | 4 / 6 | 66.7% (30.0%–90.3%) | 27.71 | 9,960 | 0 |
| TypeScript | `trace` | 8 / 10 | 80.0% (49.0%–94.3%) | 15.31 | 13,467 | 0 |
| **TypeScript** | **all** | **18 / 24** | **75.0% (55.1%–88.0%)** | **17.12** | **12,920** | **0** |

- `neutral` throughput ratio (Rift over TypeScript): **1.52×** (target 1.25×);
  Rift higher on 4 tasks, TypeScript higher on 0, equal on 20 (`+16.7` points,
  two-sided sign test `p = 0.1250`), using 44% fewer output tokens per correct
  task (7,285 vs. 12,920).
- All 36 tasks (72 runs): Rift **33 / 36 (91.7%, 95% CI 78.2%–97.1%,
  26.69/hr, 7,638 out tok/correct)** vs. TypeScript **29 / 36 (80.6%, 95% CI
  65.0%–90.2%, 17.86/hr, 12,968 out tok/correct)** — **1.49×** throughput,
  Rift higher on 5 tasks, TypeScript higher on 1, equal on 30 (`+11.1` points,
  `p = 0.2188`). By kind across all 36 tasks: Rift went **12 / 12 (100.0%,
  63.13/hr = 2.78× TS)** on `fix`, **10 / 12 (83.3%, 20.47/hr)** on `change`
  (matching TS **10 / 12 = 83.3%, 20.86/hr**), and **11 / 12 (91.7%,
  19.71/hr = 1.54× TS)** on `trace` (vs. TS **9 / 12 = 75.0%, 12.78/hr**).
  The 3 Rift failures were `change-config-result`, `trace-rate-limit` (timed
  out), and `change-vote-ranking`.
- `group rift-favored` (11 tasks): Rift 10 / 11 (90.9%, 27.92/hr) vs.
  TypeScript 10 / 11 (90.9%, 19.08/hr; 1.46×, `p = 1.0000`). `group
  rift-hindered` (1 task, `trace-calc-definitions`): both 1 / 1 (29.99 vs.
  20.83/hr; 1.44×).
- Observed progression from the earlier 2026-11-28 baseline (`neutral` 20 / 24
  = 83.3% at 16.13/hr; all 36: Rift 29 / 36 = 80.6% at 13.51/hr, TypeScript
  27 / 36 = 75.0% at 10.97/hr): between the two runs, `match`/`?` unwrap hints
  were added to `TYP005`, `list_set`/map-key gotchas were added to
  `docs/guide-brief.md`, and per-request timeouts/retries were added to the
  harness; in the 2026-12-04 run, Rift `change` pass rate rose from 5 / 12
  (41.7%) to 10 / 12 (83.3%) and overall throughput rose for both Rift
  (13.51 → 26.69/hr) and TypeScript (10.97 → 17.86/hr). Because these runs did
  not isolate individual changes, the figures are reported as an observed
  progression rather than a controlled attribution.
- Caveats: `n = 1` run per task lacks statistical power for small pass-rate
  differences (5 runs per task are needed to reach ~25-point resolution on
  `neutral`); Rift had MCP tools attached while TypeScript used plain file and
  CLI tools; typed Python and a frontier-model comparison are not yet measured.

### Local tooling pilot

On 2026-12-13, `inkling-2-mini:latest` ran the three [smoke tasks](../bench/smoke.txt)
twice per setup on the same Mac. Each attempt had 90 seconds and 25 turns.
Both Rift setups received the brief guide. TypeScript received no Rift guide.
The [runner](../bench/README.md#compare-local-tools) varied the order of the setups.

| Setup | Passed hidden checks | Reached time limit |
|---|---:|---:|
| Strict TypeScript with base tools | 1/6 | 6/6 |
| Rift with base tools | 0/6 | 6/6 |
| Rift with base tools and MCP | 0/6 | 6/6 |

The harness checked the files on disk after each timeout. The second TypeScript
attempt on `fix-room-free-slots` passed those checks. The machine also ran other
tests during the pilot. One of the three tasks favors Rift. These
[18 attempts](../bench/pilot.csv) cannot establish a language or tooling advantage.
They use a shorter time limit than the 480-second study above.

## Check latency

Measured with `rift bench --defs 100000`: a generated program with 100,003
definitions in 500 modules.

| Measurement | Target | Result |
|---|---|---|
| Cold check, all threads | under 1 s | 177 ms |
| Body edit, p99 | under 10 ms | 0.017 ms |
| Signature edit, p99 | | 0.035 ms |
| Union variant added or removed, p99 | | 0.070 ms |
| Edit with a typo, 100,000 names in one module, p99 | under 10 ms | 7.8 ms |
| `rift_edit` transaction on disk, 500 files, p99 | under 10 ms | 14.3 ms (p50 9.1 ms) |
| `rift_edit` transaction, 100,000 functions in one 5.3 MB file | under 10 ms | p50 28.5 ms, p99 55.5 ms |

Each figure is the worse of two runs. The 500-file transaction p99 varied
between 11 and 14 ms across sessions on the same machine.

Two cases outside the benchmark used to grow with the square of their size
and were fixed in `e418755`: a module of 80,000 functions that call prelude
functions now checks in 210 ms (it took 1.16 s), and one function with 40,000
constants in 17 ms (it took 1.16 s).

A function with many large matches is limited to twice the work of one
`match` (since `bd67d26`): ten heavy matches in one function are rejected with
`MAT006` in 1.2 s, where they took 5.7 s.

Not compared with `tsc`, `go build`, or a Python type checker on a program of
the same size. `rift gen` can write the Rift program; the comparison needs the
same generator for the other languages.

## Diagnostics an agent can act on

What Rift has: every diagnostic has a stable code, a position in characters,
and for most codes a repair as a list of edits. Tests apply each repair and
check that the result has no errors (`tests/check.rs`, `repair_fixes` in
`tests/common/mod.rs`). `tests/guide.rs` checks that the guide lists exactly
the codes in the source.

Proved sites (plan 096, on `main` at `7f9b52c`): `rift stops` and the tool
`rift_stops` list each place a function can stop (overflow, division by zero,
shift count, index, range, `requires`, `ensures`, and the arguments a prelude
function refuses) with a verdict: `proved`, `open` with the condition that
would prove it, or `fails`. The engine is in-house (ranges and difference
relations, `src/stops/`). A program with 0 open sites and 0 fails has no stop
of an analysed kind, live or in replay; the step limit, the nesting limit,
channel misuse, and memory are not analysed. In `examples/kv`, 41 of 45 index
and range sites and 28 of 37 overflow sites are proved. The analysis makes
`rift check` 60% to 67% slower cold on a generated program of 3,000
definitions. Not compared with another language's tools.

No check at a proved site (plan 097, on `main` at `f83c3d8`): `typed` and `tir`
leave out the check for overflow, division by zero, shift count, `requires`,
and `ensures` where the verdict is `proved`; `off` keeps every check, and
`RIFT_AUDIT_PROOFS=1` keeps them all and reports a proved site that stops.
Instructions in `typed`: `loop` 35% fewer (3.09 to 2.01 times C), `fib` 6.5%
fewer, `sieve` 5.6% fewer. Index checks are not removed yet.

Machine code (plans 099 and 100, on `main` at `fa8697f`): immediate forms, a
constant built once per loop, compare and branch as one instruction, and the
loop test at the bottom. Instructions in `typed` against C: `loop` 1.12 times,
`sieve` 3.66 times, `nbody` 6.16 times. `list_sort` uses a radix sort on flat
integer lists and `map_set(m, k, f(map_get_or(m, k, d)))` hashes once: `sort`
38.3% fewer instructions, `wordfreq` 6.5% fewer, `json` 0.1% to 0.4% more.

One slot for an owned value through a loop (plan 101, on `main` at `69b1892`):
a list updated in a loop stays in one frame slot. Instructions in `typed`:
`sieve` 30.6% fewer (3.67 to 2.55 times C), `nbody` 15.5% fewer (6.19 to 5.23
times C), `sort` 6.6% fewer, `hash` 2.9% fewer, `records` 1.9% fewer. The inner
loop of `sieve` runs 19 instructions a pass; C runs 4.

List checks made once (plan 102, on `main` at `9fa4a6c`): in a loop, the kind,
the reference count, and an index of a list are tested once and known until
something can change them; a slow path tests them again. Instructions in
`typed`: `nbody` 34.1% fewer (5.23 to 3.44 times C), `sieve` 7.4% fewer (2.55
to 2.36 times C), `hash` 3.6% fewer, `wordfreq` 1.1% fewer. The pair loop of
`nbody` runs 116 instructions a pass, from 188. The code the benchmarks run is
12.5% larger. `loop` is 1.12 times C.

List checks before the loop (plan 103, on `main` at `f9ead76`): the kind and
the reference count of a list are tested once on the way into a loop, the
address of its elements and its length stay in registers across the loop, and
steps with nothing between them that can stop are counted with one
subtraction. Instructions in `typed`: `sieve` 38.6% fewer (2.36 to 1.45 times
C), `hash` 4.6% fewer, `nbody` 2.3% fewer (3.44 to 3.37 times C). The inner
loop of `sieve` runs 8 instructions a pass, from 16. The code the benchmarks
run is 2.2% larger. No index check was removed. A set whose index is computed
in the body of the loop still tests the reference count in each pass.

A save made outside Rift (plan 106, on `main` at `8a93fc3`): the daemon reads
only the changed files and rechecks only the changed definitions, through the
functions `rift_edit` uses. On 100,000 definitions in 500 files, from the
write to the answer of `rift_diagnostics`, p99: a body change 27.1 ms (was
574 ms), a signature change 26.0 ms, 50 files at once 40.1 ms (was 578 ms).
The bar of 10 ms for a body change is not met: about 10 ms are two flushes to
disk that crash recovery uses. A file added, removed, or renamed, a change
before the first definition, and a definition that does not parse still
rebuild everything. Every such save is compared with a fresh build in debug
builds and in 2,000 generated sequences. That comparison found and fixed five
older faults that `rift_edit` had too: a failed example lost its diagnostic
after a rebuild, the trace of a failed example could name a removed
definition, a name suggestion could name a removed definition of another
module, a tie between suggestions depended on the run, and three tools
listed definitions in an order that changed after an edit.

Laws (plan 098): each law gets a verdict, `proved` for every input, `tried`
on 200 inputs, or `fails`. The engine proves laws over integers and lengths.
None of the 14 laws in `examples/` is proved; they are about text, maps, or
need induction. A proved law says nothing about the step limit.

Not compared. A measure: for a fixed set of seeded mistakes in each language,
the share that the first diagnostic locates correctly, and the share fixed by
applying the tool's own suggested edit with no model in the loop.

## Safe edits by several agents

What Rift has: `rift_edit` applies changes as one transaction against the
revisions the agent read, with a write-ahead log. A stale revision changes
nothing and returns the current text
(`two_agent_sessions_share_one_daemon_and_cannot_overwrite_each_other` in
`tests/project.rs`).

Not compared. A measure: two agents given overlapping tasks on one project, and
the count of lost or broken changes, against the same agents on files and git.

## Changing an interface

What Rift has: `change_signature` keeps the old function as `name_vN`, points
existing callers at it, and `rift_migrations` lists who still has to move
(`tests/versions.rs`). Functions only; a type change still breaks every user in
one transaction.

Not compared. `bench/tasks/migrate-quantity` is the one task of this kind.

## Record and replay

What Rift has: every effect goes through the runtime, so `--record` and
`--replay` reproduce a run exactly, including failed effects (`tests/run.rs`,
`tests/io.rs`). The [settlement replay test](#settlement-replay) checks both a
recorded failure and the output of a corrected program.

`examples/kv` (plan 088, `docs/showcase.md`) is an HTTP service with a
concurrency bug in `/transfer`. A load client breaks its invariant within 7
rounds; the recording of that run replays with the same output 20 of 20
times on 1 thread and 20 of 20 on 8, with no network. The same service in
Go under `-race` shows the bug and the race detector reports nothing.

`rift trace` (plan 091) replays a trace with an observer and prints one event
per effect, channel operation, spawn, wait, and task end: the task's function,
the source line, and the value of each channel message, which the trace does
not hold. Filters narrow by task, function, channel, effect, range, text, and
the events around one event. The demo of `examples/kv` uses it in place of
57 lines of `awk`. The same query is the tool `rift_trace_events`. A query of
100 events in a trace of 190,000 lines takes 0.5 s, since the replay runs from
the start.

Not compared. The languages to beat have no built-in equivalent; the measure is
agent success on replay-debugging tasks, which is part of "Agent success".

## Run speed and memory use

<!-- bench/lang/scorecard.py -->
### How to read these results

The benchmark ran on 2026-12-14 on Apple M3 Ultra with macOS.
Rift used compiler revision `c97af80` and Apple Clang 21.0.0.
The other tools were Rust 1.98.1, Go 1.25.4, Node 22.19.0,
Python 3.13.7, and Java 17.0.17. Each build produced the expected output.

Each cell shows the median of 9 fresh processes after one warmup. The runner changes
the order each round. CPU time includes user and system time across all threads.
Elapsed time includes startup. One MB is 1,000,000 bytes. Lower values are better.
`rift build --aot-c` compiles ahead of time (AOT). The compiled programs exclude build
time. The `rift run` column includes compilation. Java includes JVM startup.

The **tuned** comparisons use alternative Rust and Go implementations selected before
timing. A dash means there is no separate measurement. The summary and homepage
use the original implementation wherever no tuned version exists. The summary counts
a result as close if the middle 50% of samples overlap. This describes sample spread.
It does not establish statistical significance.

| Rift mode | Comparison | Lower CPU | Close | Higher CPU | Lower peak memory | Close | Higher peak memory |
|---|---|---:|---:|---:|---:|---:|---:|
| Rift AOT | Rust tuned | 7 | 2 | 1 | 4 | 0 | 6 |
| Rift AOT | Rust | 9 | 1 | 0 | 8 | 0 | 2 |
| Rift AOT | Go tuned | 9 | 1 | 0 | 5 | 1 | 4 |
| Rift AOT | Go | 10 | 0 | 0 | 10 | 0 | 0 |
| Rift AOT | Node | 10 | 0 | 0 | 10 | 0 | 0 |
| Rift AOT | Python | 10 | 0 | 0 | 10 | 0 | 0 |
| `rift run` | Rust tuned | 2 | 0 | 8 | 0 | 0 | 10 |
| `rift run` | Rust | 2 | 0 | 8 | 0 | 1 | 9 |
| `rift run` | Go tuned | 3 | 0 | 7 | 0 | 0 | 10 |
| `rift run` | Go | 6 | 0 | 4 | 3 | 2 | 5 |
| `rift run` | Node | 10 | 0 | 0 | 10 | 0 | 0 |
| `rift run` | Python | 10 | 0 | 0 | 10 | 0 | 0 |

These counts cover only the ten core programs. Additional workloads use different sets
of languages. C comparisons of three core programs use separate rounds. Compare numbers
within one row. See the [method and implementation differences](../bench/lang/README.md),
[core samples](../bench/lang/results.csv), and [additional samples](../bench/lang/extended.csv).

### Ten core programs

**CPU time in ms**

| Program | Rift AOT | `rift run` | Rust | Rust tuned | Go | Go tuned | Node | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| fib | 6.943 | 12.593 | 7.706 | — | 9.020 | — | 44.579 | 205.398 |
| loop | 81.004 | 306.123 | 284.599 | 80.106 | 285.818 | 81.549 | 340.956 | 9533.358 |
| sieve | 11.337 | 18.024 | 14.130 | 11.327 | 24.821 | 11.864 | 109.608 | 1502.070 |
| wordfreq | 22.321 | 92.033 | 60.807 | 23.852 | 101.791 | 30.768 | 320.041 | 428.495 |
| sort | 9.969 | 12.212 | 18.852 | 16.098 | 111.897 | 64.128 | 464.171 | 298.139 |
| json | 35.341 | 99.204 | 67.646 | 44.905 | 554.232 | 105.726 | 113.401 | 262.599 |
| strings | 24.941 | 87.503 | 1087.301 | 1059.760 | 1575.643 | — | 591.481 | 654.662 |
| trees | 16.980 | 142.221 | 87.783 | 21.179 | 783.741 | 23.486 | 151.977 | 667.509 |
| nbody | 8.751 | 17.221 | 8.755 | — | 14.142 | — | 46.911 | 1449.149 |
| records | 11.820 | 64.760 | 16.223 | 12.608 | 34.974 | 15.669 | 99.426 | 476.887 |

**Elapsed time in ms**

| Program | Rift AOT | `rift run` | Rust | Rust tuned | Go | Go tuned | Node | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| fib | 8.250 | 13.988 | 8.990 | — | 10.251 | — | 47.105 | 207.244 |
| loop | 82.514 | 307.669 | 286.103 | 81.602 | 287.129 | 82.873 | 343.715 | 9537.281 |
| sieve | 12.624 | 19.630 | 15.672 | 12.622 | 16.632 | 12.865 | 103.898 | 1504.358 |
| wordfreq | 23.968 | 94.151 | 62.717 | 25.266 | 72.544 | 31.535 | 270.770 | 430.769 |
| sort | 11.549 | 13.881 | 20.369 | 17.454 | 108.337 | 65.113 | 463.354 | 300.473 |
| json | 37.607 | 101.287 | 69.948 | 46.742 | 176.239 | 91.882 | 89.252 | 264.469 |
| strings | 26.645 | 89.529 | 1089.403 | 1061.592 | 1572.292 | — | 560.531 | 656.800 |
| trees | 18.427 | 144.038 | 89.217 | 22.549 | 115.109 | 24.840 | 106.960 | 669.599 |
| nbody | 10.112 | 18.589 | 10.052 | — | 15.320 | — | 47.945 | 1451.239 |
| records | 13.289 | 66.710 | 17.759 | 14.029 | 24.822 | 16.789 | 94.923 | 479.077 |

**Peak resident memory in MB**

| Program | Rift AOT | `rift run` | Rust | Rust tuned | Go | Go tuned | Node | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| fib | 1.638 | 7.291 | 1.786 | — | 4.571 | — | 44.220 | 14.156 |
| loop | 1.638 | 7.471 | 1.786 | 1.786 | 4.456 | 4.440 | 44.499 | 14.205 |
| sieve | 6.668 | 13.779 | 9.011 | 6.816 | 22.626 | 10.322 | 159.728 | 56.443 |
| wordfreq | 19.055 | 82.313 | 50.676 | 8.929 | 71.516 | 12.386 | 165.003 | 135.971 |
| sort | 17.678 | 24.969 | 20.103 | 9.863 | 25.248 | 13.337 | 137.609 | 68.698 |
| json | 96.797 | 84.197 | 71.942 | 58.950 | 106.004 | 55.804 | 135.086 | 106.889 |
| strings | 32.571 | 68.993 | 55.525 | 13.763 | 35.815 | — | 173.818 | 100.598 |
| trees | 6.144 | 14.090 | 3.932 | 3.916 | 18.383 | 6.537 | 82.723 | 22.626 |
| nbody | 1.622 | 8.110 | 1.802 | — | 4.456 | — | 47.743 | 14.762 |
| records | 22.020 | 47.694 | 32.375 | 11.796 | 48.955 | 15.008 | 113.967 | 128.942 |

### Additional workloads and C comparisons

**CPU time in ms**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 7.483 | 31.686 | 9.895 | 11.710 | — | — | 193.844 | — |
| stationsWide | 61.008 | 310.171 | 81.478 | 93.838 | — | — | 462.709 | — |
| csv_rows | 5.557 | 13.775 | — | 7.019 | — | — | — | — |
| events | 15.417 | 34.983 | 21.051 | 54.552 | 56.525 | 75.771 | — | — |
| regex | 3.190 | 12.728 | — | 3.716 | — | — | — | — |
| unicode | 8.787 | 13.940 | 8.631 | 11.931 | — | — | — | — |
| graph | 11.187 | 18.482 | 12.339 | 15.723 | — | — | — | — |
| lru | 6.692 | 10.767 | 6.852 | 8.101 | — | — | — | — |
| image | 3.369 | 8.938 | 4.373 | 6.325 | — | — | — | — |
| rle | 4.500 | 16.004 | 4.656 | 7.722 | — | — | — | — |
| matmul | 10.805 | 12.705 | — | — | — | — | — | 40.259 |
| axpy | 26.522 | 22.840 | — | — | — | — | — | 12.773 |
| fnv | 22.727 | 45.110 | 29.558 | 52.918 | — | — | — | — |
| sha | 56.806 | 106.442 | 61.412 | 80.046 | — | — | — | — |
| loop | 80.603 | 307.075 | — | — | — | — | — | 233.338 |
| sieve | 11.352 | 17.969 | — | — | — | — | — | 12.639 |
| nbody | 8.609 | 17.256 | — | — | — | — | — | 8.694 |

**Elapsed time in ms**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 8.845 | 33.381 | 11.334 | 12.721 | — | — | 92.936 | — |
| stationsWide | 62.548 | 312.077 | 83.015 | 92.038 | — | — | 266.550 | — |
| csv_rows | 6.837 | 15.212 | — | 6.666 | — | — | — | — |
| events | 16.970 | 36.699 | 22.650 | 53.559 | 58.100 | 77.767 | — | — |
| regex | 4.445 | 14.109 | — | 4.892 | — | — | — | — |
| unicode | 10.110 | 15.525 | 10.055 | 12.798 | — | — | — | — |
| graph | 12.688 | 20.379 | 13.826 | 16.713 | — | — | — | — |
| lru | 7.874 | 12.145 | 8.102 | 9.310 | — | — | — | — |
| image | 4.737 | 10.368 | 5.646 | 7.619 | — | — | — | — |
| rle | 5.868 | 17.689 | 6.069 | 8.376 | — | — | — | — |
| matmul | 12.295 | 14.307 | — | — | — | — | — | 41.651 |
| axpy | 28.378 | 24.729 | — | — | — | — | — | 14.313 |
| fnv | 24.296 | 46.972 | 31.175 | 36.481 | — | — | — | — |
| sha | 58.548 | 108.374 | 63.031 | 73.246 | — | — | — | — |
| loop | 82.224 | 308.857 | — | — | — | — | — | 235.063 |
| sieve | 12.811 | 19.492 | — | — | — | — | — | 14.050 |
| nbody | 9.889 | 18.723 | — | — | — | — | — | 10.018 |

**Peak resident memory in MB**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 4.129 | 16.925 | 3.441 | 8.913 | — | — | 78.283 | — |
| stationsWide | 5.554 | 18.072 | 6.341 | 16.286 | — | — | 178.913 | — |
| csv_rows | 7.422 | 14.320 | — | 9.503 | — | — | — | — |
| events | 11.338 | 21.840 | 6.193 | 15.270 | 71.221 | 39.354 | — | — |
| regex | 2.556 | 11.878 | — | 5.079 | — | — | — | — |
| unicode | 9.863 | 38.404 | 10.076 | 17.351 | — | — | — | — |
| graph | 14.418 | 25.657 | 18.383 | 21.594 | — | — | — | — |
| lru | 1.655 | 7.864 | 1.819 | 4.391 | — | — | — | — |
| image | 2.687 | 9.863 | 2.851 | 5.407 | — | — | — | — |
| rle | 12.141 | 21.266 | 10.174 | 13.779 | — | — | — | — |
| matmul | 2.621 | 8.602 | — | — | — | — | — | 2.621 |
| axpy | 25.772 | 31.687 | — | — | — | — | — | 17.662 |
| fnv | 18.448 | 26.755 | 20.824 | 58.507 | — | — | — | — |
| sha | 18.448 | 26.771 | 20.824 | 59.605 | — | — | — | — |
| loop | 1.638 | 7.487 | — | — | — | — | — | 1.622 |
| sieve | 6.668 | 13.795 | — | — | — | — | — | 8.847 |
| nbody | 1.622 | 8.110 | — | — | — | — | — | 1.606 |

### HTTP JSON responses

Two loopback servers generated an ID and a Boolean on each request. The client
checked each response. Rift used eight workers. Go used `GOMAXPROCS=8`. The client
kept 64 connections open. Each of 5 rounds had one second of warmup and 5 measured seconds.
The table gives the median of each per-round measurement. A separate server held
256 connections open after one request on each. Memory includes the whole server.
See the [method](../bench/net/README.md) and [samples](../bench/net/results.csv).

| Server | Requests/s | p50 µs | p95 µs | p99 µs | p99.9 µs | Idle MB |
|---|---:|---:|---:|---:|---:|---:|
| `rift run` | 96,886 | 579.0 | 1,007.4 | 1,392.3 | 2,727.5 | 14.55 |
| Go | 95,962 | 588.2 | 1,025.7 | 1,392.9 | 2,592.4 | 7.57 |

### Compiler and static analysis

These medians cover 5 fresh CLI processes after one warmup. Check time includes
JSON output. Build time includes the C compiler and linker. Each compiled executable
printed the expected result. A proved site is a potential runtime error that the
checker ruled out. An open site needs further analysis. See the [raw measurements](../bench/lang/toolchain.csv).

| Program | Check ms | Build ms | Peak build MB | Binary bytes | Proved | Open |
|---|---:|---:|---:|---:|---:|---:|
| fib | 4.867 | 139.502 | 74.89 | 34,096 | 2 | 1 |
| loop | 4.646 | 137.164 | 74.96 | 33,992 | 4 | 1 |
| sieve | 5.066 | 150.827 | 75.69 | 34,232 | 7 | 0 |
| wordfreq | 5.335 | 230.255 | 83.85 | 35,768 | 17 | 2 |
| sort | 5.103 | 175.599 | 79.66 | 34,696 | 12 | 2 |
| json | 5.080 | 349.691 | 90.85 | 53,912 | 5 | 2 |
| strings | 5.175 | 207.031 | 82.49 | 35,160 | 4 | 2 |
| trees | 5.375 | 159.703 | 77.58 | 34,952 | 2 | 5 |
| nbody | 6.225 | 158.315 | 78.25 | 34,232 | 16 | 0 |
| records | 5.713 | 214.331 | 83.57 | 35,928 | 26 | 13 |

### Settlement replay

The [settlement task](../bench/tasks/trace-channel-race/task.md) includes a trace
of an overdraft. Every replay of that trace reproduced the same incorrect balance.
The corrected program processed the hidden test input on four threads. Its output
matched the expected balances during live execution, recording, and replay.
Each replay received no input. Median elapsed time was 65.81 ms live and
66.74 ms with recording. The median trace size was
22,743 bytes.

| Threads | Original fault reproduced | Fixed output matched | Median fixed replay ms |
|---|---:|---:|---:|
| 1 | 5/5 | 5/5 | 9.24 |
| 4 | 5/5 | 5/5 | 7.82 |
| 8 | 5/5 | 5/5 | 8.18 |
<!-- end bench/lang/scorecard.py -->

### Earlier results for `rift run` from November 2026

Measured on 2026-11-12 at commit `a33c7c7` with `bench/lang` (see
`bench/lang/README.md`): ten programs, best of five runs, CPU seconds (user
plus system) and peak memory, at a load average of 3.4 to 5.3 (a game was
running on the machine). Rust is 1.98.1, built by `bench/lang/rs/build.sh`
with `-C opt-level=3 -C target-cpu=native`, measured the same way in the same
session.

| Program | Rift | Python | Node | Go | Rust |
|---|---|---|---|---|---|
| fib | 0.01 s, 5 MB | 0.19 s, 14 MB | 0.02 s, 43 MB | 0.00 s, 4 MB | 0.00 s, 2 MB |
| loop | 0.30 s, 5 MB | 8.60 s, 14 MB | 0.31 s, 43 MB | 0.27 s, 4 MB | 0.27 s, 2 MB |
| sieve | 0.02 s, 11 MB | 1.34 s, 54 MB | 0.08 s, 153 MB | 0.01 s, 22 MB | 0.01 s, 9 MB |
| wordfreq | 0.11 s, 105 MB | 0.40 s, 130 MB | 0.28 s, 156 MB | 0.08 s, 67 MB | 0.05 s, 48 MB |
| sort | 0.01 s, 14 MB | 0.27 s, 66 MB | 0.41 s, 131 MB | 0.10 s, 24 MB | 0.01 s, 19 MB |
| json | 0.09 s, 99 MB | 0.23 s, 102 MB | 0.09 s, 129 MB | 0.53 s, 110 MB | 0.05 s, 87 MB |
| strings | 0.31 s, 63 MB | 0.63 s, 96 MB | 0.54 s, 166 MB | 1.53 s, 34 MB | 1.01 s, 53 MB |
| trees | 0.13 s, 11 MB | 0.62 s, 22 MB | 0.10 s, 79 MB | 0.72 s, 18 MB | 0.08 s, 4 MB |
| nbody | 0.03 s, 5 MB | 1.32 s, 14 MB | 0.03 s, 46 MB | 0.01 s, 4 MB | 0.00 s, 2 MB |
| records | 0.06 s, 43 MB | 0.44 s, 123 MB | 0.07 s, 109 MB | 0.02 s, 46 MB | 0.01 s, 31 MB |

- Against Python: faster on all ten.
- Against Node: faster on fib, loop, sieve, wordfreq, sort, strings, and
  records; equal on json and nbody at this resolution; slower on trees
  (0.13 s against 0.10 s).
- Against Go: faster on sort, json, strings, and trees; slower on the other
  six. wordfreq is 0.11 s against 0.08 s.
- Against Rust: faster on strings (0.31 s against 1.01 s; Rust's standard
  library search has no SIMD path on arm64 for this pattern); equal on sort
  at this resolution; slower on the other eight. About 2 times slower on
  wordfreq, json, and trees, 6 times on records; nbody is 0.03 s against
  under 0.005 s.
- Memory against Python, Node, and Go: lowest on sieve, sort, json, trees,
  and records; within 1 MB of Go on fib, loop, and nbody; highest on none.
  Against Rust: lower on sort, higher on the other nine.
- `wordfreq`'s peak memory differs between runs of the same binary: about
  75 MB in most runs and 105 to 110 MB in some, against 69 MB before plan 065.
  Bytes in use at once fell (64.7 MB to 56.4 MB); the macOS allocator does not
  reuse the freed pages. Not fixed. `json` varies the same way (81 to 108 MB).

Changes since the table at `7eab5a0`: wordfreq 0.17 s to 0.11 s, json 0.15 s
and 125 MB to 0.10 s and 96 MB, trees 0.16 s to 0.14 s. What changed:

- A parameter a function only reads is borrowed, with no reference counted
  (plan 068).
- Maps have their own table with stored hashes and a keyed fold hash, and
  `json_parse` shares key texts (plan 069).
- Map keys are hashed with SipHash-1-3 in
  place of the fold hash (plan 078, `2bcc039`, the owner's decision). Measured
  by the executor, base against new: wordfreq 4.4% to 4.8% more CPU time, json
  1.6% more; records and strings unchanged. The table above was measured
  after it.
- A tree is freed by bounded recursion instead of a work list (plan 070).
- A borrowed value that is only read through its words stays in registers
  (plan 072, part 1).
- Each hot built-in has a runtime entry of its own with unboxed numbers and
  borrowed arguments, and `map_get_or` builds no `Option` (plan 073).

Changes since the table of 2026-11-10 (commit `0227682`): sieve 0.37 s and
83 MB to 0.03 s and 10 MB, sort 0.05 s to 0.01 s, nbody 0.44 s to 0.03 s,
strings 1.15 s to 0.31 s, trees 0.26 s to 0.16 s, wordfreq 0.25 s to 0.17 s,
records 0.11 s and 81 MB to 0.06 s and 43 MB, json 0.19 s and 182 MB to 0.15 s
and 125 MB. What changed:

- Lists of integers, `F64`, and `Bool` are stored flat (plan 054).
- Machine code reads and writes list elements, record fields, and case values,
  and counts references, without a runtime call (plans 057, 059, 061).
- A function value written at `list_update` or `map_update` is lowered in
  place of its call (plan 062).
- A value read out of a list, record, or case that is only read while its
  holder lives is read without a reference (plan 063).
- A text and a case are one allocation each, and a record or case is freed
  without a work list unless it frees a nested container (plan 065).
- `json_parse` builds values straight from the text (plan 066).
- Text search scans 64 bytes a step with NEON (plan 067).

Since `c64fc40` the default mode runs every function as arm64 machine code
written in this repository, built from a typed form of the checked source
(`src/tir/`, `src/native/typed.rs`). Against the bytecode interpreter with
native number loops, the default before it (table of 2026-11-09): fib 0.14 s to
0.01 s, sieve 0.71 s to 0.37 s, wordfreq 0.40 s to 0.25 s, trees 0.67 s to
0.26 s, nbody 0.97 s to 0.44 s, records 0.43 s to 0.11 s; loop, sort, json, and
strings changed by 0.02 s or less.

Where the remaining distance to Go and Rust is:

- A record field and an element of a list of records is a 16-byte tagged
  value, and a record is a separate allocation behind a reference count.
  `nbody`'s pair loop is 279 instructions against about 40 floating-point
  instructions in Go: each `bodies[i]` tests the list's kind and the index,
  and each field read reloads the record's address from the stack. No pass
  removes a repeated check or keeps an address in a register.
- A call takes its arguments, so a function that only reads a value still
  costs its caller a copy and a drop. Plan 068 makes such parameters borrowed;
  it is held back until freeing a whole tree at once is as fast as freeing it
  node by node (plan 070).
- Each case and record is built by a runtime call and an allocation of the
  system allocator (`trees`: 48 bytes a node against 16 in Rust).
- A map is an `Arc` holding a vector of entries and a standard-library hash
  index with a copy of every key (`json`: 100,000 maps of 4 entries;
  `wordfreq`: one lookup is 32% of the run). Plan 069.
- A function value that is stored, passed, or returned still makes two runtime
  calls per call and one allocation. No named function is inlined.
- Machine code exists for arm64 only. On another CPU the same typed form runs
  in an interpreter.

Startup: a one-line program runs in 3 ms. A generated program of 2,000
functions takes 47 ms in the default mode against 34 ms in the bytecode
interpreter, and 54 MB against 36 MB, because all the code it can reach is
built before it starts.

## Program size

Measured on the same nine programs in `bench/lang`, non-blank lines and bytes,
comments included.

| Language | Lines | Bytes |
|---|---|---|
| Rift | 269 | 7,599 |
| Go | 167 | 4,574 |
| JavaScript | 91 | 4,081 |
| Python | 119 | 3,831 |

Rift is 1.98 times the bytes of Python and 1.66 times Go. The causes are
written-out type arguments (`list_push<I64>(items, x)`), braces on their own
lines, and explicit signatures. Explicitness is a design choice for agents, so
the number to watch is tokens per solved task in the agent benchmark, not
bytes. That number is not measured.

## Expressiveness

Behind. From "Not in v0" in `docs/guide.md` and the audit:

- A function can have the effects of a function passed to it
  (`effects { ..f }`, since `a196453`), so `list_map` and the other list
  functions can do I/O. It works only for a function passed directly as a
  parameter: not for functions stored in a list or a record, and a function
  value cannot call such a parameter.
- A generic function cannot state that a type has an order or equality. The
  checker lists the four built-in functions that need one by name (`bound_of`
  in `src/check.rs`).
- `Bytes`, the bit operators, integer conversions, and wrapping arithmetic
  exist since plan 086 (`3ddb46f`), with file effects for bytes. A bit
  operator next to a different one or next to arithmetic needs parentheses
  (`SYN009`). Measured 2026-11-14 on `bench/lang` `hash` (16 MB): FNV-1a
  0.010 s against Go's 0.019 s (the same in cycles); SHA-256 written with
  the operators 0.121 s against Go's hand-written loop at 0.053 s.
- Writing `examples/kv` (plan 088) found eight gaps (`docs/showcase.md`).
  Plan 092 closed five: a task, channel, listener, or connection can be a
  record field, a list element, a function result, and a message; `==`
  compares every value that holds no function or handle by structure; an arm
  of a `match` or `if` used as a value can be a block; `b'%'` and `b"\r\n"`
  are literals; and the prelude has split, trim, find, case, number, and
  percent functions on `Bytes`. The three example directories went from
  3,047 to 2,518 lines. `select` exists since plan 095. A time limit on
  a read and a half close exist since plan 094. Values that refer to each
  other in a cycle through a handle are not freed (no cycle collector).
- No methods, traits, or interfaces.
- Types have no versions; functions do.

No measurement yet. A measure: a fixed list of small programs (for example the
Rosetta-style tasks an agent benchmark already uses), and the share that can be
written without a workaround.

## Concurrency

`spawn f(args)` gives a `Task<T>` and `wait` gives its result. Tasks run on
worker threads (`rift run --tasks N`, default the number of cores). One
thread gives the same output, trace, and step count on every run; on more
threads each task's effects and results are the same and a recorded run
replays exactly (plans 075, 076, 081).
Tasks talk through channels: `channel<T>(capacity)`, `send`, `receive`,
`close` (plan 082). A task that waits, for a task or in a channel operation,
leaves its thread, which takes other work, in the three ways of running. When
every task waits the run stops with an error that lists each task and its
line. A recording keeps each channel operation's place in its channel's order,
and a run recorded on 8 threads replays byte-equal on 1 or 8.
A slow effect (`read_line`, `process_run`, a file call) does not hold the
host's lock while it waits: its task leaves its thread, a thread kept for
blocking calls (64 at most) makes the call, and other tasks run meanwhile,
also with `--tasks 1` (plan 085). A stop kills a child process that a task
waits for. Output that tasks wrote is flushed before the run sleeps with an
effect in flight. Recordings replay byte-equal on 1 and 8 threads.
A program opens, accepts, reads, writes, and closes TCP connections with the
`net` effect (`Listener`, `Conn`, nine functions, data as `Bytes`; plan 087).
Sockets are non-blocking and one poller thread (`kqueue`, `epoll`) wakes the
task whose socket can go on, so a waiting connection costs no thread. A stop
closes every socket. A recording holds every byte read and written and
replays with no socket opened, byte-equal on 1 and 8 threads. Measured on
loopback, 64 kept-alive connections, 8 threads: 102,115 requests per second
and p99 1.25 ms, against Go's 104,098 and 1.25 ms (the load generator on the
same machine is probably the limit). With 10,000 idle connections the Rift
server holds 526 MB and Go 45 MB: each waiting task keeps about 50 KB (two
stack pages and a 16 KB value stack). The Linux form compiles and has not
been run.
Timers (plan 094, on `main` at `7f9b52c`): `sleep_ms`; `net_read_within`,
`net_accept_within`, `net_connect_within`, `net_write_within`, and
`receive_within`, which return `Err(timed_out)` after their limit; and
`net_close_write`. The poller thread serves the timers from one heap, so a
timer costs no thread, and a recording replays the time-outs with no clock.
`net_read_within` costs 4.1% more instructions per request than `net_read`.
A sleeping task holds 54 KB; a sleeping goroutine holds 3.8 KB (plan 090).

`select` exists (plan 095): 1.7 to 2.4 times slower than Go on the select
benchmarks. UDP (`udp_*`) and TLS (`tls_*`, preferring OpenSSL 4/3 with TLS 1.2+
and `X25519MLKEM768` post-quantum key exchange, plus `tls_protocol`/`tls_group`)
are implemented for both the VM and `--aot-c`. Pure `spawn`/`wait` also lowers
deterministically in `--wasm`. There is still no channel of capacity 0.

Channels against Go 1.25.4, measured on 2026-11-13 at `912bcd6` (after plan
084) by the reviewer, load average 7.6 to 9, best wall time of five runs,
seconds (`bench/lang/rift/channels.rift`, `bench/lang/go/channels/main.go`):

| Part | Threads | Rift | Go |
|---|---|---|---|
| 1 producer, 1 consumer, 10 million values, capacity 64 | 1 | 0.25 | 0.22 |
| The same | 8 | 0.25 | 0.29 |
| 8 producers, 8 consumers, 10 million values, capacity 64 | 1 | 0.25 | 0.22 |
| The same | 2 | 0.42 | 0.31 |
| The same | 8 | 0.85 | 0.37 |
| The same | 28 | 1.15 | 0.56 |
| A ring of 100 tasks, one token, 100,000 laps, capacity 1 | 1 | 1.32 | 0.93 |
| The same | 2 | 1.15 | 1.38 |
| The same | 8 | 1.14 | 1.36 |

Ahead of Go with one producer and with the ring on more than one thread;
behind on one thread (1.1 to 1.4 times). With 8 producers and 8 consumers on
one channel Rift is 1.4 to 2.3 times Go's wall time and uses 4.08 s of CPU on
8 threads against Go's 0.63 s: threads sleep and wake in the channel's lock
while each holds a task in the middle of an operation. A wake policy did not
help (tasks suspend on 1% of operations). Open: an inline machine-code path
for `send` and `receive`, and placing the tasks of a hot channel on one
thread.

Measured on 2026-11-12 at `a33c7c7`, load average 3.7 to 6.2, best wall time
of five runs, against Go 1.25.4 (goroutines and channels) and Rust 1.98.1
(`std::thread::scope`, one OS thread per task). The programs are in
`bench/lang` (`tasks`, `tree`); the last two rows used programs that are not
in the repository.

`tasks`: 64 independent tasks of 16 million steps each. Wall seconds:

| Threads | 1 | 2 | 4 | 8 | 16 | 28 |
|---|---|---|---|---|---|---|
| Rift | 3.10 | 1.54 | 0.83 | 0.42 | 0.21 | 0.17 |
| Go | 2.80 | 1.45 | 0.79 | 0.40 | 0.21 | 0.14 |

Rust with 64 threads: 0.13 s.

`tree`: a tree 12 levels deep where each node spawns two tasks and waits for
both; 4,096 leaves of 250,000 steps. Wall seconds:

| Threads | 1 | 2 | 4 | 8 | 16 | 28 |
|---|---|---|---|---|---|---|
| Rift, before plan 080 (`a33c7c7`) | 2.97 | 1.62 | 1.12 | 0.54 | 0.32 | 0.21 |
| Rift, `5966492`, measured 2026-11-13 at load 3.8 | 2.96 | 1.53 | 0.82 | 0.42 | 0.21 | 0.14 |
| Go | 2.80 | 1.45 | 0.77 | 0.38 | 0.19 | 0.13 |

Rust with up to 8,190 threads: 0.69 s, 57 MB (Rift 8 MB, Go 15 MB at 28).
Rift's CPU time grows from 2.96 s on 1 thread to 3.68 s on 28; Go's from
2.80 s to 3.49 s. The 16-thread number is the executor's.

| Program | Rift | Go | Rust |
|---|---|---|---|
| 1 million times: spawn an empty function, wait for it; 1 thread | 0.07 s, 5 MB | 0.18 s, 9 MB | 15.3 s, 2 MB |
| The same on 8 threads | 0.07 s, 5 MB | 0.30 s, 10 MB | |
| A chain of 99,990 tasks, each waits for the next; 1 thread | 0.04 s, 260 MB | 0.11 s, 270 MB (100,000) | fails: the OS allows 16,383 threads |
| The same on 8 threads | 0.04 s, 261 MB | 0.12 s, 272 MB (100,000) | |

- A `spawn` puts its job on a queue, and a `wait` for a task that has not
  started runs it on the waiting thread, on every thread count (plan 081;
  the two rows above and the chain were measured after it, on 2026-11-13).
  Before plan 081 a `spawn` on one thread was a call: 0.02 s for the million
  pairs and 14 MB for the chain. That way cannot stay with channels.
- Rift stops a chain of 100,000 with its limit of 100,000 nested calls. Go
  has no such limit.
- One thread is 6% to 10% slower than Go on these loops (integer remainder
  in a loop, as `loop` in the table above).

## Mutable data, systems programming

Mutable heap values with a tracing collector in the `app` profile are not built
yet (phase 2 in `docs/plan.md`). The `system` profile (phase 7) is shipped:
`profile system`, `repr(C)` records, static `linear` resources, second-class
exclusive `inout` references, and the zero-libc `--freestanding` C11 AOT
backend (`examples/system/`, `tests/system.rs`).

## Libraries and packages

Behind mature ecosystems. Content-addressed signed packages (`rift pkg` with
SHA-256 lockfiles, Ed25519 signatures, and authority-diff gating) and
first-party packages (`packages/rift-web`, `packages/rift-react`,
`packages/rift-3d`, `packages/rift-vision`) are shipped, alongside TCP, UDP,
TLS, and `extern "C"` C FFI.

## Model familiarity

Behind, and not fixable by language design alone. Models have no training data
for Rift. The guide (`docs/guide.md`, about 8,000 tokens) is sent to every
session as the substitute. The measure is the first-attempt check-clean rate
for a model that has only the guide, against the same model in TypeScript. Not
measured.
