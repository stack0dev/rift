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
| Script startup | Node, Python | [One greeting](#script-startup) took 5.96 ms with inline Rift, 39.77 ms with Node, and 14.59 ms with Python. Median elapsed time for a fresh process. |
| Repeated script calls | Separate Rift processes | [20 greetings](#repeated-script-calls) from a file took 5.88 ms in one batch and 90.22 ms with separate launches. |
| Diagnostics an agent can act on | TypeScript, Rust | Not compared. `rift stops` gives each place a function can stop a verdict: proved, open, or fails (plan 096) |
| Safe edits by several agents | Any language with git | Not compared |
| Changing an interface | Any | Not compared |
| Record and replay | Any | [Settlement replay](#settlement-replay) reproduced the fault and the corrected output on 1, 4, and 8 threads. No cross-language comparison. |
| Run speed | Python, Node, Go, Rust | [Ten core programs](#run-speed-and-memory-use) against tuned Rust and Go<br>Rift AOT vs Rust (7 lower, 3 close, 0 higher) and Go (9 lower, 1 close, 0 higher)<br>`rift run` vs Rust (2 lower, 0 close, 8 higher) and Go (4 lower, 0 close, 6 higher) |
| Memory use | Python, Node, Go, Rust | [Ten core programs](#run-speed-and-memory-use) against tuned Rust and Go<br>Rift AOT vs Rust (4 lower, 0 close, 6 higher) and Go (5 lower, 1 close, 4 higher)<br>`rift run` vs Rust (0 lower, 0 close, 10 higher) and Go (1 lower, 0 close, 9 higher) |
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

The benchmark ran on 2026-12-15 on Apple M3 Ultra with macOS.
Rift used compiler revision `f879478` and Apple Clang 21.0.0.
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

The `loop` program has fixed inputs. In this build, Rift AOT and tuned Rust
computed the answer at compile time. Their timings mainly measure startup
and output. The native runner also computes the sum during compilation.
Its time includes compilation and step counting. See the [paired measurements](#fixed-sums-in-the-native-runner).
The `weighted` program reads 8 MiB from a file at runtime.
It checks the sum of each byte times its position against a Python calculation.

The `trees` program builds many identical branches. Native `rift run` can share
storage for those branches. It still visits every node. The result can differ
for trees with distinct labels.

| Rift mode | Comparison | Lower CPU | Close | Higher CPU | Lower peak memory | Close | Higher peak memory |
|---|---|---:|---:|---:|---:|---:|---:|
| Rift AOT | Rust tuned | 7 | 3 | 0 | 4 | 0 | 6 |
| Rift AOT | Rust | 9 | 1 | 0 | 8 | 0 | 2 |
| Rift AOT | Go tuned | 9 | 1 | 0 | 5 | 1 | 4 |
| Rift AOT | Go | 10 | 0 | 0 | 10 | 0 | 0 |
| Rift AOT | Node | 10 | 0 | 0 | 10 | 0 | 0 |
| Rift AOT | Python | 10 | 0 | 0 | 10 | 0 | 0 |
| `rift run` | Rust tuned | 2 | 0 | 8 | 0 | 0 | 10 |
| `rift run` | Rust | 5 | 0 | 5 | 2 | 1 | 7 |
| `rift run` | Go tuned | 4 | 0 | 6 | 1 | 0 | 9 |
| `rift run` | Go | 8 | 0 | 2 | 7 | 0 | 3 |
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
| fib | 7.794 | 13.905 | 8.423 | — | 9.800 | — | 49.887 | 210.088 |
| loop | 2.238 | 5.441 | 304.157 | 2.498 | 305.195 | 35.559 | 365.124 | 9799.882 |
| sieve | 12.297 | 19.681 | 15.537 | 12.467 | 26.044 | 12.588 | 121.910 | 1687.487 |
| wordfreq | 23.635 | 54.756 | 64.722 | 25.403 | 104.311 | 31.979 | 368.657 | 453.505 |
| sort | 10.641 | 13.130 | 20.059 | 16.956 | 118.583 | 67.636 | 535.243 | 318.707 |
| json | 37.285 | 102.731 | 71.491 | 46.975 | 562.694 | 111.060 | 119.857 | 278.060 |
| strings | 27.541 | 44.233 | 1128.542 | 1094.615 | 1692.922 | — | 634.912 | 679.916 |
| trees | 18.101 | 80.622 | 92.041 | 22.120 | 764.443 | 25.212 | 173.183 | 711.468 |
| nbody | 9.329 | 18.683 | 9.528 | — | 15.226 | — | 52.850 | 1496.300 |
| records | 12.680 | 24.865 | 17.812 | 13.613 | 39.312 | 17.221 | 110.567 | 509.552 |

**Elapsed time in ms**

| Program | Rift AOT | `rift run` | Rust | Rust tuned | Go | Go tuned | Node | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| fib | 9.497 | 15.795 | 10.061 | — | 11.346 | — | 53.056 | 212.409 |
| loop | 3.746 | 7.117 | 306.182 | 3.927 | 306.889 | 37.080 | 368.992 | 9817.196 |
| sieve | 13.987 | 21.684 | 17.492 | 14.221 | 18.341 | 13.894 | 116.143 | 1693.222 |
| wordfreq | 25.663 | 56.759 | 66.899 | 27.012 | 75.019 | 33.215 | 304.680 | 456.645 |
| sort | 12.245 | 15.236 | 21.769 | 18.721 | 115.049 | 68.972 | 535.673 | 321.460 |
| json | 39.988 | 105.036 | 74.097 | 49.453 | 185.130 | 96.502 | 94.158 | 280.612 |
| strings | 29.561 | 46.715 | 1132.541 | 1098.081 | 1688.786 | — | 597.794 | 683.093 |
| trees | 19.843 | 82.621 | 93.609 | 23.661 | 118.066 | 26.749 | 116.828 | 714.377 |
| nbody | 10.931 | 20.375 | 10.987 | — | 16.636 | — | 54.269 | 1500.292 |
| records | 14.494 | 27.428 | 19.675 | 15.306 | 28.106 | 18.437 | 107.157 | 513.438 |

**Peak resident memory in MB**

| Program | Rift AOT | `rift run` | Rust | Rust tuned | Go | Go tuned | Node | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| fib | 1.638 | 7.799 | 1.786 | — | 4.440 | — | 44.450 | 14.254 |
| loop | 1.622 | 8.012 | 1.786 | 1.769 | 4.456 | 4.440 | 44.810 | 14.205 |
| sieve | 6.668 | 14.270 | 9.011 | 6.816 | 25.461 | 10.273 | 159.842 | 56.492 |
| wordfreq | 19.104 | 24.592 | 50.692 | 8.929 | 70.369 | 12.468 | 196.559 | 136.020 |
| sort | 17.678 | 25.362 | 20.103 | 9.863 | 29.966 | 13.304 | 137.757 | 70.271 |
| json | 96.797 | 73.630 | 74.088 | 58.966 | 106.185 | 58.196 | 135.676 | 107.037 |
| strings | 32.571 | 34.095 | 55.542 | 13.779 | 35.914 | — | 173.916 | 100.663 |
| trees | 7.455 | 8.274 | 3.932 | 3.916 | 18.366 | 6.537 | 82.854 | 22.692 |
| nbody | 1.622 | 8.700 | 1.802 | — | 4.456 | — | 47.989 | 14.860 |
| records | 22.020 | 41.075 | 32.375 | 11.796 | 48.873 | 15.106 | 114.164 | 131.039 |

### Additional workloads and C comparisons

**CPU time in ms**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 7.771 | 22.001 | 10.604 | 12.729 | — | — | 191.953 | — |
| stationsWide | 66.265 | 190.814 | 87.843 | 104.506 | — | — | 544.562 | — |
| csv_rows | 6.409 | 15.006 | — | 8.146 | — | — | — | — |
| events | 16.543 | 29.623 | 22.628 | 59.714 | 63.198 | 82.078 | — | — |
| regex | 3.778 | 15.433 | — | 4.235 | — | — | — | — |
| unicode | 9.581 | 15.597 | 9.699 | 13.193 | — | — | — | — |
| graph | 12.968 | 20.890 | 13.958 | 17.723 | — | — | — | — |
| lru | 7.481 | 11.934 | 7.463 | 8.713 | — | — | — | — |
| weighted | 5.559 | 10.778 | 5.710 | 7.079 | — | — | — | — |
| image | 4.045 | 10.126 | 4.963 | 7.213 | — | — | — | — |
| rle | 5.430 | 17.317 | 5.693 | 9.043 | — | — | — | — |
| matmul | 11.505 | 13.840 | — | — | — | — | — | 42.990 |
| axpy | 28.443 | 26.221 | — | — | — | — | — | 14.141 |
| fnv | 24.546 | 46.720 | 31.696 | 60.372 | — | — | — | — |
| sha | 60.300 | 114.665 | 65.156 | 87.557 | — | — | — | — |
| loop | 2.069 | 5.739 | — | — | — | — | — | 250.092 |
| sieve | 12.282 | 19.467 | — | — | — | — | — | 13.834 |
| nbody | 9.505 | 18.877 | — | — | — | — | — | 9.312 |

**Elapsed time in ms**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 9.540 | 24.156 | 12.137 | 13.968 | — | — | 122.322 | — |
| stationsWide | 68.274 | 193.317 | 89.830 | 102.751 | — | — | 293.765 | — |
| csv_rows | 7.750 | 16.767 | — | 7.843 | — | — | — | — |
| events | 18.563 | 31.710 | 24.394 | 58.066 | 65.460 | 84.164 | — | — |
| regex | 5.357 | 17.348 | — | 5.782 | — | — | — | — |
| unicode | 11.464 | 17.745 | 11.334 | 14.184 | — | — | — | — |
| graph | 15.069 | 23.155 | 15.842 | 19.425 | — | — | — | — |
| lru | 9.044 | 13.808 | 9.137 | 10.463 | — | — | — | — |
| weighted | 7.242 | 12.793 | 7.582 | 8.111 | — | — | — | — |
| image | 5.553 | 11.958 | 6.730 | 8.847 | — | — | — | — |
| rle | 7.035 | 19.290 | 7.599 | 9.881 | — | — | — | — |
| matmul | 13.266 | 15.855 | — | — | — | — | — | 44.951 |
| axpy | 30.693 | 28.554 | — | — | — | — | — | 16.512 |
| fnv | 26.670 | 49.285 | 33.917 | 40.162 | — | — | — | — |
| sha | 62.459 | 117.320 | 67.491 | 80.288 | — | — | — | — |
| loop | 3.567 | 7.590 | — | — | — | — | — | 252.193 |
| sieve | 14.085 | 21.793 | — | — | — | — | — | 15.784 |
| nbody | 11.124 | 20.726 | — | — | — | — | — | 10.992 |

**Peak resident memory in MB**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 4.145 | 11.993 | 3.441 | 8.978 | — | — | 79.790 | — |
| stationsWide | 11.305 | 19.907 | 8.028 | 16.400 | — | — | 180.109 | — |
| csv_rows | 7.455 | 14.746 | — | 9.601 | — | — | — | — |
| events | 11.338 | 17.138 | 6.210 | 15.483 | 71.516 | 39.420 | — | — |
| regex | 2.572 | 12.124 | — | 5.079 | — | — | — | — |
| unicode | 9.863 | 38.879 | 10.076 | 17.383 | — | — | — | — |
| graph | 14.418 | 26.345 | 18.383 | 21.610 | — | — | — | — |
| lru | 1.655 | 8.356 | 1.819 | 4.293 | — | — | — | — |
| weighted | 10.060 | 25.051 | 10.224 | 13.500 | — | — | — | — |
| image | 2.687 | 10.404 | 2.851 | 5.325 | — | — | — | — |
| rle | 12.141 | 21.758 | 10.158 | 13.910 | — | — | — | — |
| matmul | 2.966 | 9.454 | — | — | — | — | — | 2.621 |
| axpy | 25.772 | 32.244 | — | — | — | — | — | 17.662 |
| fnv | 18.448 | 27.263 | 20.824 | 49.496 | — | — | — | — |
| sha | 18.448 | 27.263 | 20.824 | 59.523 | — | — | — | — |
| loop | 1.622 | 8.045 | — | — | — | — | — | 1.622 |
| sieve | 6.668 | 14.287 | — | — | — | — | — | 8.847 |
| nbody | 1.622 | 8.700 | — | — | — | — | — | 1.606 |

### HTTP JSON responses

Two loopback servers generated an ID and a Boolean on each request. The client
checked each response. Rift used eight workers. Go used `GOMAXPROCS=8`. The client
kept 64 connections open. Each of 5 rounds had one second of warmup and 5 measured seconds.
The table gives the median of each per-round measurement. A separate server held
256 connections open after one request on each. Memory includes the whole server.
See the [method](../bench/net/README.md) and [samples](../bench/net/results.csv).

| Server | Requests/s | p50 µs | p95 µs | p99 µs | p99.9 µs | Idle MB |
|---|---:|---:|---:|---:|---:|---:|
| `rift run` | 93,590 | 595.3 | 1,016.2 | 1,400.2 | 2,583.2 | 15.22 |
| Go | 92,081 | 594.2 | 1,041.5 | 1,402.8 | 2,682.0 | 7.63 |

### Compiler and static analysis

These medians cover 5 fresh CLI processes after one warmup. Check time includes
JSON output. Build time includes the C compiler and linker. Each compiled executable
printed the expected result. A proved site is a potential runtime error that the
checker ruled out. An open site needs further analysis. See the [raw measurements](../bench/lang/toolchain.csv).

| Program | Check ms | Build ms | Peak build MB | Binary bytes | Proved | Open |
|---|---:|---:|---:|---:|---:|---:|
| fib | 5.360 | 160.257 | 74.97 | 34,096 | 2 | 1 |
| loop | 5.552 | 154.341 | 74.22 | 33,688 | 4 | 1 |
| sieve | 5.779 | 166.935 | 76.10 | 34,232 | 7 | 0 |
| wordfreq | 5.668 | 268.247 | 85.16 | 35,768 | 17 | 2 |
| sort | 5.798 | 194.348 | 80.07 | 34,696 | 12 | 2 |
| json | 5.556 | 404.394 | 91.98 | 53,912 | 5 | 2 |
| strings | 5.525 | 234.427 | 83.23 | 35,160 | 4 | 2 |
| trees | 5.308 | 177.774 | 77.86 | 34,952 | 2 | 5 |
| nbody | 6.106 | 179.306 | 78.40 | 34,232 | 16 | 0 |
| records | 5.407 | 241.127 | 84.39 | 35,928 | 26 | 13 |

### Settlement replay

The [settlement task](../bench/tasks/trace-channel-race/task.md) includes a trace
of an overdraft. Every replay of that trace reproduced the same incorrect balance.
The corrected program processed the hidden test input on four threads. Its output
matched the expected balances during live execution, recording, and replay.
Each replay received no input. Median elapsed time was 66.51 ms live and
66.39 ms with recording. The median trace size was
22,743 bytes.

| Threads | Original fault reproduced | Fixed output matched | Median fixed replay ms |
|---|---:|---:|---:|
| 1 | 5/5 | 5/5 | 8.80 |
| 4 | 5/5 | 5/5 | 9.01 |
| 8 | 5/5 | 5/5 | 9.37 |
<!-- end bench/lang/scorecard.py -->

### Native runner comparisons

The tests below measure startup, script calls and changes to the
compiler and runtime. Each section gives the revisions and test method.

- [Direct function calls](#direct-function-calls-in-the-native-runner)
- [JSON lines](#json-lines-in-the-native-runner)
- [Split fields](#split-fields-in-the-native-runner)
- [Script startup](#script-startup) and [repeated calls](#repeated-script-calls)
- [Numbered text joins](#numbered-text-joins) and [repeated joins](#repeated-text-joins)
- [Fixed sums](#fixed-sums-in-the-native-runner) and [modular sums](#modular-sums)

### Script startup

Each process read one argument and printed `Hello, Ada!`. We tested Rift
`04a2bef`, Node 22.19.0, and Python 3.13.7 on an Apple M3 Ultra with macOS
26.4.1. The host recorded the measurement date as 2026-12-14.

| Command | Median elapsed ms | Middle 50% ms | Median CPU ms | Median peak MB |
|---|---:|---:|---:|---:|
| `rift run -e` | 5.955 | 5.706–6.263 | 4.246 | 7.80 |
| `rift run examples/greet` | 5.934 | 5.676–6.252 | 4.258 | 7.85 |
| `rift run -` with file input | 5.859 | 5.629–6.119 | 4.223 | 7.80 |
| `rift run` with a module | 6.000 | 5.771–6.268 | 4.286 | 7.80 |
| `node -e` | 39.772 | 39.184–40.678 | 35.998 | 41.14 |
| `python3 -c` | 14.590 | 14.420–14.973 | 12.662 | 14.25 |

The runner checked each output. It started a fresh process for each command
in 31 rounds after one warmup. It changed the order each round. Elapsed time
includes startup, compilation, output, and shutdown. Rift used its typed JIT.
The four Rift time ranges overlap. This test measures a short command on one
host. It does not measure sustained throughput or affect the ten core results.
See the [method](../bench/lang/README.md#script-startup),
[runner](../bench/lang/startup.py), and [samples](../bench/lang/controls/startup.csv).

### Repeated script calls

We ran Rift `60de056` on an Apple M3 Ultra with macOS 26.4.1. We used
the typed JIT for both commands. Each call read a different argument.
The client checked the greeting before it sent the next request.

| Source | 20 launches, ms | One batch of 20, ms | Less elapsed time |
|---|---:|---:|---:|
| Inline code | 91.272 | 5.664 | 93.8% |
| Script file | 90.216 | 5.875 | 93.5% |

Each cell shows the median total time for 20 calls over 31 rounds after
one warmup. The timer includes the Python client work, process startup,
compilation, communication, output checks, and shutdown. Every batch
started in a new process. The last 19 requests in each batch reused the
workspace and compiled zero new functions. Rift read the file again for
each request in the file test.

This measures the benefit of keeping one process open for short calls.
A single launch still pays the startup cost. The test does not affect the
language rankings. See the [method](../bench/lang/README.md#repeated-script-calls),
[runner](../bench/lang/batch.py), and [samples](../bench/lang/controls/batch.csv).

### Numbered text joins

We compared `rift run` at `19e53f1` and `a0a5618` on 2026-12-14. We used an
Apple M3 Ultra with macOS. The new compiler can write decimal digits
directly into the join buffer. It loads a fixed prefix or suffix once
when only the join uses that text. It reserves space for each item and
its separator in one step.

[Generated](../bench/lang/controls/generated.rift) joins 500,000 numbered
strings. [Strings](../bench/lang/rift/strings.rift) builds one million
lines and searches the result 1,000 times. The other two programs
check the effect on word counting and JSON output.

| Program | Pairs | Before ms | After ms | CPU change | Before MB | After MB |
|---|---:|---:|---:|---:|---:|---:|
| generated | 15 | 32.837 | 14.539 | -55.7% | 16.92 | 16.94 |
| strings | 15 | 56.379 | 46.499 | -17.5% | 33.98 | 34.05 |
| wordfreq | 15 | 69.723 | 66.386 | -4.8% | 40.96 | 41.88 |
| json | 15 | 107.542 | 107.380 | -0.2% (close) | 74.87 | 73.56 |
| generated | 45 | 32.923 | 14.492 | -56.0% | 16.91 | 16.96 |
| strings | 45 | 57.475 | 46.904 | -18.4% | 33.57 | 34.49 |
| wordfreq | 45 | 69.835 | 67.106 | -3.9% | 40.96 | 41.88 |
| json | 45 | 107.971 | 108.236 | +0.2% (close) | 73.40 | 73.60 |

Each series started with one warmup per build. Each pair ran both builds
in random order. Each run started a new process and checked the output.
The table shows median CPU time including compilation and median peak
resident memory. A result is close when the middle 50% of the CPU samples
overlap. These [measurements](../bench/lang/controls/numbered.csv) compare
Rift builds. They do not count toward the language rankings.

### Direct function calls in the native runner

We compared `rift run` at `5b17c27` and `f879478` on an Apple M3 Ultra
with macOS 26.4.1. The core `records` program used 27.4% less CPU time.
Its lookup function reads a table one million times. The compiler can
now call that function directly and pass a reference to the table.

| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| local | 15.964 | 6.330 | −60.3% | 17.765 | 8.010 | 7.98 | 8.22 |
| captured | 34.523 | 8.277 | −76.0% | 36.585 | 10.265 | 20.68 | 20.04 |
| searches | 28.143 | 10.144 | −64.0% | 30.104 | 11.881 | 12.40 | 12.83 |
| escape | 14.985 | 15.004 | +0.1% | 16.774 | 16.843 | 8.01 | 8.16 |
| records | 33.529 | 24.354 | −27.4% | 35.984 | 26.781 | 40.99 | 41.06 |

The `local` program isolates the lookup. The `captured` program filters,
maps and sums values with three functions that read separate lists.
The `searches` program tests `list_any`, `list_all` and `list_find`.
All three visit the full list. The `escape` program passes its function
to another function. It keeps the general call path. Its middle 50% CPU
ranges overlap (14.82–15.19 ms and 14.78–15.19 ms).

Each value is a median over 21 paired rounds after one warmup per build.
The runner randomized the order in each pair and checked every answer.
Each sample includes startup and compilation. These comparisons do not
affect the language rankings. See the
[method](../bench/lang/README.md#direct-function-calls-in-the-native-runner),
[runner](../bench/lang/calls.py) and [samples](../bench/lang/controls/calls.csv).

### JSON lines in the native runner

We compared `rift run` at `769917b` and `e4929c1` on an Apple M3 Ultra
with macOS 26.4.1. The event reader used 20.6% less CPU time to parse
30,000 lines. It checks the ID in each object and sums the IDs.
Peak memory changed by less than 0.15 MB on every input.

| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| events | 36.331 | 28.863 | −20.6% | 38.245 | 30.781 | 17.12 | 16.99 |
| tiny | 16.445 | 15.702 | −4.5% | 18.049 | 17.434 | 9.98 | 9.95 |
| unique | 25.210 | 24.792 | −1.7% | 26.859 | 26.581 | 14.96 | 14.93 |
| escaped | 39.044 | 30.027 | −23.1% | 40.963 | 32.057 | 21.66 | 21.64 |
| long | 62.095 | 52.367 | −15.7% | 64.657 | 54.784 | 50.10 | 50.09 |
| many | 68.207 | 58.550 | −14.2% | 70.331 | 60.748 | 24.97 | 24.90 |
| nested | 40.865 | 33.853 | −17.2% | 42.877 | 35.571 | 16.70 | 16.65 |
| json | 102.932 | 99.630 | −3.2% | 105.393 | 102.242 | 73.55 | 73.53 |

The six inputs from `tiny` through `nested` each contain 50,000 lines.
The largest change was on strings with escapes. The `unique` input
introduces two new keys per row. Its middle 50% CPU ranges overlap
(24.85–25.26 ms and 24.31–24.99 ms). The `json` program builds, writes
and parses one array of 100,000 objects.

The reader can reuse storage across small documents. It checks key
contents before it shares a key. The reader and writer scan blocks of
eight bytes for quotes, backslashes and control characters.

Each value is a median over 21 paired rounds after one warmup.
The runner randomized build order in each pair and checked every answer.
Each sample includes startup and compilation. These results are separate
from the language rankings. See the
[method](../bench/lang/README.md#json-lines-in-the-native-runner),
[runner](../bench/lang/fields.py), and [samples](../bench/lang/controls/json-lines.csv).

### Split fields in the native runner

We compared `rift run` at `0e61cc3` and `a962611` on an Apple M3 Ultra
with macOS 26.4.1. The million-row station test used 43.3% less CPU time
and 28.7% less peak memory. Word counting used 13.8% less CPU time and
39.2% less peak memory.

The station program loads each file into memory. The native runner reads
one line at a time from that text. It reads the first two fields without
building a list. It looks up the station name directly in the line and
copies it only for a new map key. It parses the temperature without a
temporary text. The word counter also reads keys from the input.

| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| stations | 34.811 | 22.146 | −36.4% | 36.406 | 23.720 | 17.32 | 11.93 |
| stationsWide | 320.391 | 181.751 | −43.3% | 322.201 | 183.659 | 18.58 | 13.25 |
| events | 35.575 | 35.049 | −1.5% | 37.492 | 36.946 | 22.22 | 17.04 |
| wordfreq | 63.095 | 54.401 | −13.8% | 65.251 | 56.483 | 40.63 | 24.69 |
| json | 106.524 | 106.131 | −0.4% | 108.819 | 108.438 | 73.45 | 73.50 |
| records | 34.439 | 34.323 | −0.3% | 36.523 | 36.337 | 39.96 | 39.94 |
| strings | 45.137 | 46.240 | +2.4% | 47.310 | 48.271 | 34.00 | 34.00 |

The JSON event test used 23.3% less peak memory. Its CPU time fell 1.5%.
The last three programs have no split loop. The median CPU time for
`strings` rose 2.4%. Its middle 50% ranges overlap (44.85–45.85 ms and
45.53–46.70 ms). The ranges for `json` and `records` also overlap.

Each value is a median over 21 paired rounds after one warmup.
The runner randomized the order in each pair and checked every answer.
Each sample includes process startup and compilation. These pairs are
separate from the nine rounds in the language tables. See the
[method](../bench/lang/README.md#split-fields-in-the-native-runner),
[runner](../bench/lang/fields.py), and [samples](../bench/lang/controls/fields.csv).

### Fixed sums in the native runner

We compared `rift run` at `c400747` and `8fae276` on an Apple M3 Ultra
with macOS 26.4.1. The new compiler calculates a fixed sum when it can
prove that each intermediate value and the full sum fit in `I64`.
The ARM64 runner checks groups of up to 64 steps. It can still stop
at the original source location on any step.

| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| loop | 39.187 | 5.933 | −84.9% | 41.916 | 7.919 | 7.73 | 7.95 |
| linear | 25.666 | 5.054 | −80.3% | 27.919 | 6.919 | 7.72 | 7.86 |
| weighted | 11.296 | 11.470 | +1.5% | 13.603 | 13.697 | 24.87 | 24.95 |

The first two programs use fixed inputs. Their peak memory rose by
0.21 MB and 0.15 MB. The third program reads 8 MiB from a file.
Its middle 50% CPU ranges overlap (11.08–11.44 ms and 11.00–11.76 ms).
This test shows no clear speed change for that workload.

Each cell shows a median over 31 paired rounds after one warmup.
Each sample includes process startup and compilation. The runner
randomized the build order and checked each answer. These pairs are
separate from the nine rounds in the language tables. See the
[method](../bench/lang/README.md#fixed-sums-in-the-native-runner),
[runner](../bench/lang/series.py), and [samples](../bench/lang/controls/series.csv).

### Modular sums

Revision `80a5667` takes the remainder once after a loop when the compiler
proves that the full sum fits in `I64` and the loop needs no intermediate
remainder. Revision `e996b2a` reduces the sum on each pass.

In those revisions, `rift run` executed the [fixed loop](../bench/lang/rift/loop.rift)
100 million times. The [weighted sum](../bench/lang/workloads/weighted.rift) reads
8 MiB from a file. Both programs used less CPU time in both series.
Two text programs used more CPU time. [Strings](../bench/lang/rift/strings.rift)
builds and searches a large text. [Generated](../bench/lang/controls/generated.rift)
joins 500,000 numbered strings. Neither text program uses a remainder.

| Program | Pairs | Before ms | After ms | CPU change | Before MB | After MB |
|---|---:|---:|---:|---:|---:|---:|
| loop | 15 | 142.769 | 38.806 | -72.8% | 7.68 | 7.75 |
| weighted | 15 | 33.505 | 10.962 | -67.3% | 24.67 | 24.81 |
| strings | 15 | 55.913 | 57.427 | +2.7% | 33.19 | 33.85 |
| generated | 15 | 32.687 | 33.487 | +2.4% | 16.74 | 16.73 |
| loop | 45 | 138.940 | 38.531 | -72.3% | 7.67 | 7.75 |
| weighted | 45 | 32.747 | 10.744 | -67.2% | 24.69 | 24.81 |
| strings | 45 | 55.237 | 57.053 | +3.3% | 33.60 | 33.82 |
| generated | 45 | 32.572 | 33.337 | +2.3% | 16.73 | 16.73 |

We compared the two revisions on an Apple M3 Ultra with macOS on 2026-12-14.
Each series started with one warmup per build. Each pair ran the two builds
in random order. Each run started a new `rift run` process and checked its output.
The table shows medians for CPU time including compilation and peak resident
memory. The second series repeated these four tests after the first series
showed changes in both directions. These [individual measurements](../bench/lang/controls/sums.csv)
are separate from the language rankings.

### Repeated text joins

The [test program](../bench/lang/controls/short.rift) joins 500,000 copies of
one letter with a one-character separator. Each run checked the final length
of 999,999. This test compares two Rift revisions. It does not count toward
the language rankings.

Revision `c471f13` copied each letter and separator into a growing buffer.
Revision `12f43ad` counts the pushes and writes the final text in one allocation.
The loop still executes every step.

| Series | Host load | Pairs | Before ms | After ms | CPU reduction | Before MB | After MB |
|---|---|---:|---:|---:|---:|---:|---:|
| 1 | High | 15 | 24.450 | 9.009 | 63.2% | 10.01 | 8.77 |
| 2 | Lower | 15 | 9.661 | 4.325 | 55.2% | 9.98 | 8.73 |
| 3 | High | 45 | 24.652 | 9.563 | 61.2% | 10.01 | 8.78 |

Each pair ran both revisions in random order on an Apple M3 Ultra with macOS
on 2026-12-14. Each series started with one warmup per revision. The table
shows median CPU time and peak resident memory. Each `rift run` process
started from source and included compilation. Other work on the Mac slowed
both builds in series 1 and 3. Compare revisions within each series.
See the [individual measurements](../bench/lang/controls/short.csv).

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
