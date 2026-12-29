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
| Cheap-model success | TypeScript, Python | [Local open-model studies](#cheap-model-success): `inkling-2-mini` passed 22/24 neutral tasks in Rift MCP vs 18/24 in strict TypeScript; on `muse-glimmer-1.5` (30B), Rift CLI hit 12/12 neutral parity (`4.7 KB` mini guide), tied `ts-mcp` at 8/10 on hard tasks with `rift mcp --compact` (+20 pp over Rift CLI), and hit 6/6 (100%) parity against both strict TypeScript (6/6) and strict Typed Python (`mypy --strict`, 6/6) on `bench/python6.txt`. |
| Check latency | TypeScript, Go, Python with a type checker | See [fresh CLI processes](#compiler-and-static-analysis) and [incremental checks](#check-latency). No cross-language comparison. |
| Script startup | Node, Python | [One greeting](#script-startup) took 3.95 ms with inline Rift, 20.99 ms with Node, and 11.40 ms with Python. Median elapsed time for a fresh process. |
| Repeated script calls | Separate Rift processes | [20 greetings](#repeated-script-calls) from a file took 4.70 ms in one batch and 69.04 ms with separate launches. |
| Diagnostics an agent can act on | TypeScript, Rust | Not compared. `rift stops` gives each place a function can stop a verdict: proved, open, or fails (plan 096) |
| Safe edits by several agents | Any language with git | Not compared |
| Changing an interface | Any | Not compared |
| Record and replay | Any | [Settlement replay](#settlement-replay) reproduced the fault and the corrected output on 1, 4, and 8 threads. No cross-language comparison. |
| Run speed | Python, Node, Go, Rust | [Ten core programs](#run-speed-and-memory-use) against tuned Rust and Go<br>Rift AOT vs Rust (10 lower, 0 close, 0 higher) and Go (10 lower, 0 close, 0 higher)<br>`rift run` vs Rust (2 lower, 0 close, 8 higher) and Go (7 lower, 0 close, 3 higher) |
| Memory use | Python, Node, Go, Rust | [Ten core programs](#run-speed-and-memory-use) against tuned Rust and Go<br>Rift AOT vs Rust (4 lower, 0 close, 6 higher) and Go (6 lower, 0 close, 4 higher)<br>`rift run` vs Rust (0 lower, 0 close, 10 higher) and Go (1 lower, 0 close, 9 higher) |
| Program size | Python, Node, Go | Rift source uses about twice the bytes of Python. |
| Applications | Rust, Go | Compare [CLI and search time, memory and executable size](#application-benchmarks) and [HTTP performance](#http-json-responses). |
| Expressiveness | TypeScript, Rust, Go | Behind |
| Concurrency | Go, Rust | Compare [calculations and channels across worker limits](#worker-scaling), [JSON throughput and latency](#http-json-responses) and [waiting tasks](#concurrency). `rift run` held 10,000 kept-alive connections in `78.4 MB` and Go in `101.1 MB` after one request each. |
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

The [search merge task](../bench/tasks/build-search-merge/task.md) adds
45 cases with up to 100,000 updates per case. The Rift and TypeScript
reference solutions pass. We have no agent scores for this task.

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

### Controlled 2×2 factorial studies (`muse-glimmer-1.5`)

Measured on 2026-12-20 on an Apple M3 Ultra running Meta's 30B local open model
`muse-glimmer-1.5:latest` on Ollama (`/api`, `--think medium`, `$0.00` API cost)
across all four controlled arms of `bench/agent_matrix.py`: `ts` (CLI), `ts-mcp`
(`ts_mcp.py`), `rift` (CLI + 4.7 KB `docs/guide-mini.md`), and `rift-mcp`
(`rift mcp --compact` + 4.7 KB `docs/guide-mini.md`).

**Neutral-12 (48 trials, all 12 language-neutral tasks in `bench/measured.txt`,
`timeout = 360 s`, `max-turns = 25`, run before PR #67 fixed Ollama multi-turn
`thinking` KV-cache invalidation):**

| Arm | Passed | Rate (95% Wilson CI) | Median time | Output tok / success | Correct / agent-hour |
|---|---:|---:|---:|---:|---:|
| `ts` | 12 / 12 | 100.0% (75.8%–100.0%) | 92.6 s | 3,981 | 29.4 |
| `ts-mcp` | 12 / 12 | 100.0% (75.8%–100.0%) | 133.3 s | 4,164 | 22.0 |
| `rift` | 12 / 12 | 100.0% (75.8%–100.0%) | 156.3 s | 4,549 | 22.0 |
| `rift-mcp` | 11 / 12 | 91.7% (64.6%–98.5%) | 240.9 s | 5,047 | 14.0 |

- Zero-shot Rift CLI parity: with only the 4.7 KB mini guide and zero Rift
  pretraining, `muse-glimmer-1.5` passed **12 / 12 (100.0%)** on the neutral
  suite (plus **6 / 6** on the 3-task smoke suite: **18 / 18** overall in Rift
  CLI, matching TypeScript's **18 / 18**). The sole `rift-mcp` miss was a
  360-second timeout caused by Ollama KV-cache misses on MCP turns before PR #67.

**Hard-10 (40 trials, 10 harder / Rift-differentiator tasks: `prove-contract`,
`replay-ledger`, `trace-channel-race`, `build-crash-safe-store`,
`build-http-service`, `change-cross-module-refactor-large`, `fix-dep-planner-dag`,
`integrate-paginated-api`, `migrate-quantity`, `test-scheduler-faults`;
`timeout = 420 s`, `max-turns = 30`, run after PR #67 fixed Ollama KV-cache
invalidation):**

| Arm | Passed | Rate (95% Wilson CI) | Median time | Output tok / success | Correct / agent-hour |
|---|---:|---:|---:|---:|---:|
| `ts` | 9 / 10 | 90.0% (59.6%–98.2%) | 87.9 s | 7,649 | 33.2 |
| `ts-mcp` | 8 / 10 | 80.0% (49.0%–94.3%) | 80.1 s | 7,867 | 29.3 |
| `rift` | 6 / 10 | 60.0% (31.3%–83.2%) | 126.2 s | 14,574 | 13.2 |
| `rift-mcp` | 8 / 10 | 80.0% (49.0%–94.3%) | 220.6 s | 10,986 | 12.2 |

- **Language × Tooling decomposition:** fixing Ollama KV-cache invalidation
  eliminated the MCP latency penalty on TypeScript (`ts-mcp` vs `ts` mean time
  delta `+0.9 s`). On hard tasks, structured Rift MCP lifted pass rate by
  **+20.0 pp** over Rift CLI (`6 / 10 → 8 / 10`, winning `build-crash-safe-store`
  and `test-scheduler-faults`) while cutting output tokens per success by
  **24.6%** (`14,574 → 10,986`) and tying `ts-mcp` at **8 / 10 (80.0%)** — a
  **+30.0 pp** Language × Tooling interaction (95% bootstrap CI `+0.0` to
  `+70.0 pp`, `n = 10` quads, `p = 0.5000` McNemar on `rift-mcp - rift`).
  `change-cross-module-refactor-large` (32 files) failed across all four arms;
  `build-http-service` passed in TypeScript and timed out/exhausted turns in Rift.
- **Follow-up after PR #69 (built-in std-module API lookup in `rift guide --section`
  and unloaded std-module discovery in `rift_search`):** re-running all 10 hard
  tasks on `rift` and `rift-mcp` (`20` trials, `0` timeouts) flipped
  `build-http-service` from `0 / 2` to **`2 / 2`** (`235.0 s` in `rift-mcp`,
  `283.5 s` in `rift`), lifted `rift` CLI from `6 / 10` to **`7 / 10`** (`12,210`
  out tok/success, `-16.2%`, `15.4` tasks/hr), and cut `rift-mcp` median wall
  time by **36.0%** (`220.6 s → 141.1 s`, `7 / 10` passed).

**Rift vs. TypeScript vs. Strict Typed Python (`bench/python6.txt`, 24 trials,
`muse-glimmer-1.5:latest`, `--think medium`, `--guide-mode mini --compact-mcp`,
`timeout = 360 s`, `max-turns = 25`, measured 2026-12-20 after PR #70):**

| Arm | Passed | Rate (95% Wilson CI) | Median time | Output tok / success | Correct / agent-hour |
|---|---:|---:|---:|---:|---:|
| `py` (`mypy --strict`) | 6 / 6 | 100.0% (61.0%–100.0%) | 61.5 s | 3,198 | 57.8 |
| `ts` (`tsc`) | 6 / 6 | 100.0% (61.0%–100.0%) | 70.8 s | 4,053 | 51.5 |
| `rift` (CLI + mini guide) | 6 / 6 | 100.0% (61.0%–100.0%) | 93.6 s | 4,946 | 36.6 |
| `rift-mcp` (`--compact`) | 6 / 6 | 100.0% (61.0%–100.0%) | 118.8 s | 5,002 | 26.1 |

- All four arms passed **6 / 6 (100.0%)** across `fix-card-hands`,
  `fix-league-table`, `change-cost-breakdown`, `change-vote-ranking`,
  `trace-disk-quota`, and `fix-dep-planner-dag`. Typed Python (`mypy --strict`)
  was fastest and most token-concise (`61.5 s`, `3,198` out tok); `rift` CLI
  achieved 100% zero-shot parity and edged both `py` and `ts` on
  `fix-card-hands` (`59.4 s` vs `80.7 s` / `63.9 s`) and `ts` on
  `fix-league-table` (`43.6 s` vs `45.0 s`).

**Hard 3-Language Showdown (`bench/hard_py4.txt`, 16 trials:
`build-crash-safe-store`, `build-http-service`, `trace-channel-race`,
`replay-ledger`; `muse-glimmer-1.5:latest`, `--think medium`,
`--guide-mode mini --compact-mcp`, `timeout = 420 s`, `max-turns = 30`,
measured 2026-12-20 after PR #73 & PR #74):**

| Arm | Passed | Rate (95% Wilson CI) | Median time | Output tok / success | Correct / agent-hour |
|---|---:|---:|---:|---:|---:|
| `ts` (`tsc`) | 3 / 4 | 75.0% (30.1%–95.4%) | 68.0 s | 6,680 | 34.0 |
| `py` (`mypy --strict`) | 3 / 4 | 75.0% (30.1%–95.4%) | 77.7 s | 6,192 | 34.6 |
| `rift-mcp` (`--compact`) | 3 / 4 | 75.0% (30.1%–95.4%) | 142.1 s | 11,116 | 15.6 |
| `rift` (CLI + mini guide) | 2 / 4 | 50.0% (15.0%–85.0%) | 118.9 s | 14,142 | 12.6 |

- On the four hard backend/concurrency/durability tasks, **`rift-mcp` tied both
  TypeScript and Strict Typed Python at 3 / 4 (75.0%)** — lifting pass rate
  **+25.0 pp** over `rift` CLI (`2 / 4`, flipping `build-http-service` to pass),
  cutting output tokens per success by **21.4%** (`14,142 → 11,116`), and
  beating `rift` CLI on `replay-ledger` wall time (`80.1 s` vs `96.4 s`).
  `build-crash-safe-store` failed across all four arms on the 30B local model.
- Across all **10 paired 3-language tasks** (`bench/python6.txt` +
  `bench/hard_py4.txt`, 40 trials, `$0.00` local inference), **`rift-mcp`
  matched TypeScript and Strict Typed Python at 9 / 10 (90.0%)** (`rift` CLI
  `8 / 10`, `+10 pp` pure tooling lift) despite zero Rift pretraining.
- Caveat: `n = 1` trial per task per arm; frontier-model 2×2 runs (via
  `bench/agent_matrix.py --agent claude`) remain pending.

## Check latency

Measured with `rift bench --defs 100000`: a generated program with 100,305
definitions in 500 modules.

| Measurement | Target | Result |
|---|---|---|
| Cold check, all threads (100,305 defs, 500 modules) | under 1 s | 55.2 ms |
| Body edit, p99 | under 10 ms | 0.013 ms (p50 0.007 ms) |
| Signature edit, p99 | | 0.025 ms (p50 0.016 ms) |
| Union variant added or removed, p99 | | 0.050 ms (p50 0.028 ms) |
| Edit with a typo, 100,000 names in one module, p99 | under 10 ms | 6.57 ms (p50 4.90 ms) |
| `rift_diagnostics` alone, 500 files, 0 errors | under 10 ms | p50 0.70 ms, p99 1.26 ms |
| Outside save → `rift_diagnostics` (500 files: add / remove / body) | under 10 ms | p99 9.49 / 9.47 / 14.70 ms (p50 6.78 / 6.80 / 8.02 ms) |
| `rift_edit` transaction on disk, 500 files, p99 | under 10 ms | 17.87 ms (p50 9.65 ms; includes macOS `F_FULLFSYNC` ~5 ms) |
| `rift_edit` transaction, 100,000 functions in one 5.3 MB file | under 10 ms | p50 33.48 ms, p99 44.48 ms |

Measured on 2026-12-25 at `ef9aba9`. Each number is the median of three runs of the
benchmark. A `rift_edit` transaction waits for macOS to write its log to the disk
(`F_FULLFSYNC`, about 5 ms). Its 99th percentile changed from 17 to 20 ms between the runs,
and was 14 ms on 2026-12-20 at `74f571d`.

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

List checks for `Bytes` and borrowed lists, and registers by use: a loop over
a `Bytes`, or over a list that the function only reads, tests it once on the
way in and keeps its address and length in registers. A list read or a write
of a number no longer counts as a call when registers are given out. When
registers run out, the value used least in loops goes to the stack. Retired
instructions of a whole `rift run`, against `f4a841b`: `rle` 45% fewer, `lru`
28%, `sha` 26%, `fnv` 22%, `image` 17%, `weighted` 17%, `graph` 12%, `sort` 7%,
`records` 3%. The other programs changed by about 1% or less, `matmul` by 1.1%
more. Measured 2026-12-22 on a busy machine, so no times were taken.

Records in lists: reading a record in place, taking it out of its list, putting
it back, and updating its number fields no longer count as calls when registers
are given out, and a loop reads the records through the address it keeps in a
register. Instructions of `nbody`, against `d7afd6c`: 6.0% fewer (322 to 303
million). Its pair loop has 102 words. The other programs changed by 0.4% or less.
Measured 2026-12-22, instructions only.

An allocator for blocks of up to 512 bytes (`src/pool.rs`), in place of the
system's: instructions of `events` 25% fewer, `csv_rows` 24%, `json` 24%, and
`regex` 17%. A tree of 2 million nodes with distinct leaves takes 40% fewer and
a list of a million links 34%. `trees` did not change: its nodes are equal, and
the run already shares them. The other programs changed by 2.4% or less, none to
more. The peak memory of eight programs changed by 0.3 MB or less, and `records`
takes 1.3 MB less. Measured 2026-12-22, instructions only.

The allocator now keeps a bit for each block in use in the header of its page,
and reads no byte of a block that is freed. Against the numbers above: `json`
1.4% more instructions, `csv_rows` 1.3%, `events` 1.2%, the tree with distinct
leaves 3.4%, the list 2.3%, and the other programs 0.6% or less. Measured
2026-12-22.

A case of two values that the run has made before is found by its identity, kept
in the table (`typed_rt/pairs.rs`), and the rare paths are out of line. Dropping
one of several references to a record or a case sets up no work list. Against
`1151526`: `trees` 13.4% fewer instructions, the list of links 6.6%, the tree
with distinct leaves 1.3%, and the other programs within 0.5%. Measured
2026-12-22, instructions only.

The allocator finds the heap of its thread on macOS arm64 without a call, its
fast paths need no stack frame, and a text of up to 16 bytes is copied inline.
Against `8729866`: `json` 4.1% fewer instructions, `csv_rows` 3.9%, `events`
3.3%, `regex` 1.3%, the tree with distinct leaves 6.3%, the list of links 5.2%,
and the other programs within 0.3%, but for 0.5% more on `loop` (0.2 million, as
much as an empty program varies). To make and free a text of 11 bytes takes about
165 instructions (224 before). Measured 2026-12-22 on macOS arm64, instructions
only.

Machine code reads a text or `Bytes` constant where its table holds it, with no
call and no reference count, when the function only reads it. Against `68e6818`:
`stations` 10.6% fewer instructions, `events` 1.3%, `json` 0.9%, `csv_rows` 0.6%,
and the other programs within 0.3%, which is as much as one program varies.
Eight tasks on eight threads that each search a text for the same constant
4 million times take 0.07 s (1.82 s before, when every pass changed the one
reference count that the tasks share), median of 3 runs. Measured 2026-12-23 on
macOS arm64.

Machine code reads values that tasks share with no change to their reference
counts in three more places: a call of a function value and the captures it only
reads, `match map_get(...)`, and the callbacks of `list_map`, `list_filter`, and
`list_fold`. Nanoseconds per use, eight tasks on eight threads that read one value,
against `5a8f787`: `list_map` 350 (7,163 before), `list_fold` 113 (7,100), `match
map_get` 12.9 (1,187), a call of a function value with a capture 4.1 (2,527).
`list_filter` takes 9,361 (11,023 before), because each element it keeps gets a
reference. When each task has a value of its own: 346 (1,274), 115 (715), 12.5 (25),
4.0 (10.9), and 426 (1,125) for `list_filter`. The programs of one thread are within
0.3%, which is as much as one program varies, but for `json`, whose two runs differ
(2.4% and 0.1% fewer). Measured 2026-12-23 on macOS arm64.

A check from nothing (`rift check`) decides the proofs of each function once, not
twice, and runs examples, proofs, and code generation on several threads for a small
project too. Milliseconds for the whole process against `6cffdaa`, the medians of two
sets of 25 runs: `rift-3d` 110 and 124 (298 and 368 before), `rift-ui` 79 and 87 (133
and 138), `rift-tui` 84 and 83 (101 and 99), `rift-engine` 40 and 41 (63 and 64),
`rift-std` 27 and 27 (41 and 41). A small project gains nothing: `examples/kv` takes
14.5 and 12.9 (13.5 and 12.4 before). Measured 2026-12-23 on macOS arm64, 28 cores.

A thread that finds the reference count of a value contended borrows many references at
once and counts its own copies apart. Nanoseconds per use, eight tasks on eight threads
that copy one value, against `1184525`: keeping a record in a list 28 (1,238 before),
updating a copy of a record 46 (1,717), returning a record 13 (321), a member two deep in
a JSON value 58 (1,748), the length of a text from `map_get_or` 36 (2,093), `list_filter`
of 64 records 1,280 (9,531), `map_keys` 1,224 (17,111). With a value of its own for each
task they take 19, 32, 4.2, 32, 26, 457, and 1,060. Programs of one thread pay for it.
Median cycles: `events` 3.5% more, `loop` 2.5%, `json` 2.4%, `trees` 2.1%, `wordfreq` 0.8%,
and the others within 0.3%; the noise is about 1%. Instructions: `trees` 3.6% more, `json`
3.0%, `events` 2.7%, `wordfreq`, `loop`, and `stations` 1.2%, the others at most 0.7%. In
a build with one codegen unit the cycles are 1.6% more at most (`events`). `tasks`,
`tree`, and `channels` take the time they took. The handles of tasks, channels, and
sockets still count as before. Measured 2026-12-24 on macOS arm64.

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

`change_signature` keeps the previous function as `name_vN` and redirects
existing callers to it. `rift_migrations` lists callers and can prepare one
checked edit for all of them. The plan can add one literal argument to each
direct call. [Tests](../tests/versions.rs) cover nested calls, module names,
conflicts and rollback. Type definitions still have no version migration.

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

The benchmark ran on 2026-12-29 on Apple M3 Ultra with macOS.
Rift used compiler revision `04610ee` and Apple Clang 21.0.0.
The other tools were Rust 1.98.1, Go 1.25.4, Node 22.19.0,
Python 3.13.7, and Java 17.0.17. Each build produced the expected output.
Times cannot be compared with the measurements of December 28 and before. The Go, Rust and C programs, which did not change, took 10 to 15% less time in this run and in two more runs of the same night. The compilers and the power settings are the same, and the machine was restarted the evening before; the cause is not proved. All languages ran in the same session, so times within a table can be compared. This is the first of the three runs.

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
| Rift AOT | Rust tuned | 10 | 0 | 0 | 4 | 0 | 6 |
| Rift AOT | Rust | 10 | 0 | 0 | 9 | 0 | 1 |
| Rift AOT | Go tuned | 10 | 0 | 0 | 6 | 0 | 4 |
| Rift AOT | Go | 10 | 0 | 0 | 10 | 0 | 0 |
| Rift AOT | Node | 10 | 0 | 0 | 10 | 0 | 0 |
| Rift AOT | Python | 10 | 0 | 0 | 10 | 0 | 0 |
| `rift run` | Rust tuned | 2 | 0 | 8 | 0 | 0 | 10 |
| `rift run` | Rust | 7 | 1 | 2 | 3 | 0 | 7 |
| `rift run` | Go tuned | 7 | 0 | 3 | 1 | 0 | 9 |
| `rift run` | Go | 9 | 0 | 1 | 6 | 1 | 3 |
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
| fib | 6.550 | 11.601 | 7.027 | — | 8.445 | — | 32.535 | 191.361 |
| loop | 1.767 | 4.066 | 277.080 | 1.929 | 277.622 | 31.767 | 324.134 | 8942.730 |
| sieve | 8.853 | 13.502 | 13.694 | 10.787 | 24.343 | 11.067 | 94.923 | 1443.269 |
| wordfreq | 17.469 | 27.134 | 58.433 | 22.751 | 95.429 | 28.955 | 309.179 | 405.971 |
| sort | 9.594 | 10.457 | 18.026 | 15.216 | 107.161 | 61.728 | 448.725 | 290.470 |
| json | 32.218 | 54.671 | 64.670 | 42.478 | 547.505 | 100.328 | 97.700 | 300.868 |
| strings | 22.016 | 30.479 | 1032.863 | 1017.358 | 1552.221 | — | 558.589 | 620.452 |
| trees | 15.040 | 43.318 | 83.710 | 19.877 | 743.385 | 22.614 | 126.367 | 633.836 |
| nbody | 5.854 | 12.337 | 8.446 | — | 13.641 | — | 35.574 | 1365.965 |
| records | 6.367 | 12.859 | 15.331 | 12.027 | 35.140 | 15.229 | 84.156 | 454.334 |

**Elapsed time in ms**

| Program | Rift AOT | `rift run` | Rust | Rust tuned | Go | Go tuned | Node | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| fib | 7.829 | 13.036 | 8.366 | — | 9.601 | — | 33.912 | 192.997 |
| loop | 3.022 | 5.618 | 278.589 | 3.266 | 278.999 | 33.105 | 327.034 | 8958.088 |
| sieve | 10.268 | 15.001 | 15.188 | 12.214 | 15.905 | 12.223 | 89.034 | 1446.373 |
| wordfreq | 19.185 | 28.767 | 60.376 | 24.216 | 66.579 | 30.018 | 252.720 | 408.310 |
| sort | 11.181 | 12.014 | 19.629 | 16.604 | 103.761 | 62.814 | 447.954 | 292.864 |
| json | 34.322 | 56.224 | 66.802 | 44.329 | 170.478 | 87.175 | 74.203 | 302.952 |
| strings | 23.754 | 32.270 | 1035.647 | 1019.755 | 1549.251 | — | 528.824 | 623.316 |
| trees | 16.520 | 45.024 | 85.107 | 21.351 | 109.477 | 23.849 | 88.395 | 635.876 |
| nbody | 7.198 | 13.752 | 9.735 | — | 14.984 | — | 35.376 | 1368.730 |
| records | 7.748 | 14.366 | 16.824 | 13.445 | 23.681 | 16.115 | 80.001 | 456.650 |

**Peak resident memory in MB**

| Program | Rift AOT | `rift run` | Rust | Rust tuned | Go | Go tuned | Node | Python |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| fib | 1.688 | 7.733 | 1.786 | — | 4.440 | — | 44.237 | 14.107 |
| loop | 1.671 | 7.864 | 1.769 | 1.786 | 4.456 | 4.440 | 44.483 | 14.123 |
| sieve | 6.734 | 13.206 | 9.028 | 6.816 | 22.938 | 10.355 | 159.547 | 56.410 |
| wordfreq | 18.186 | 24.773 | 50.692 | 8.929 | 69.911 | 12.468 | 200.229 | 137.658 |
| sort | 17.760 | 25.428 | 20.103 | 9.847 | 24.543 | 13.402 | 137.576 | 69.140 |
| json | 79.708 | 61.620 | 96.092 | 58.950 | 112.509 | 58.196 | 135.053 | 107.004 |
| strings | 32.702 | 33.980 | 55.525 | 13.763 | 35.930 | — | 173.736 | 100.565 |
| trees | 6.177 | 8.438 | 3.916 | 3.916 | 18.678 | 6.537 | 82.657 | 22.446 |
| nbody | 1.688 | 8.765 | 1.819 | — | 4.456 | — | 47.661 | 14.762 |
| records | 21.742 | 39.797 | 32.375 | 11.796 | 48.185 | 15.188 | 113.852 | 128.860 |

### Additional workloads and C comparisons

**CPU time in ms**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 5.283 | 8.979 | 9.336 | 10.900 | — | — | 239.819 | — |
| stationsWide | 40.844 | 62.844 | 77.830 | 91.263 | — | — | 538.587 | — |
| csv_rows | 3.431 | 8.427 | — | 6.444 | — | — | — | — |
| events | 13.271 | 13.371 | 20.039 | 51.539 | 44.729 | 71.250 | — | — |
| regex | 2.806 | 9.436 | — | 3.292 | — | — | — | — |
| unicode | 7.823 | 12.140 | 8.050 | 11.226 | — | — | — | — |
| graph | 10.495 | 14.763 | 10.778 | 13.365 | — | — | — | — |
| lru | 6.262 | 8.295 | 6.509 | 7.723 | — | — | — | — |
| weighted | 4.398 | 8.062 | 4.591 | 5.706 | — | — | — | — |
| image | 3.142 | 7.697 | 3.958 | 6.271 | — | — | — | — |
| rle | 4.212 | 8.842 | 4.104 | 7.216 | — | — | — | — |
| matmul | 7.409 | 9.108 | — | — | — | — | — | 38.104 |
| axpy | 12.254 | 20.496 | — | — | — | — | — | 11.804 |
| fnv | 21.894 | 33.280 | 28.414 | 53.418 | — | — | — | — |
| sha | 52.887 | 67.447 | 58.278 | 75.839 | — | — | — | — |
| loop | 1.738 | 4.093 | — | — | — | — | — | 227.333 |
| sieve | 8.501 | 13.273 | — | — | — | — | — | 11.946 |
| nbody | 5.708 | 12.086 | — | — | — | — | — | 8.007 |

**Elapsed time in ms**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 6.618 | 10.302 | 10.616 | 11.750 | — | — | 87.565 | — |
| stationsWide | 42.443 | 64.601 | 79.428 | 89.366 | — | — | 251.690 | — |
| csv_rows | 4.682 | 10.066 | — | 6.316 | — | — | — | — |
| events | 14.713 | 14.837 | 21.329 | 50.391 | 45.203 | 73.437 | — | — |
| regex | 3.951 | 10.911 | — | 4.483 | — | — | — | — |
| unicode | 9.219 | 13.678 | 9.333 | 11.983 | — | — | — | — |
| graph | 11.855 | 16.294 | 12.211 | 14.696 | — | — | — | — |
| lru | 7.412 | 9.522 | 7.851 | 8.867 | — | — | — | — |
| weighted | 5.766 | 9.563 | 5.889 | 6.648 | — | — | — | — |
| image | 4.451 | 9.273 | 5.106 | 7.358 | — | — | — | — |
| rle | 5.655 | 10.244 | 5.458 | 7.991 | — | — | — | — |
| matmul | 8.772 | 10.590 | — | — | — | — | — | 39.523 |
| axpy | 13.848 | 22.242 | — | — | — | — | — | 13.356 |
| fnv | 23.505 | 35.136 | 30.115 | 35.370 | — | — | — | — |
| sha | 54.544 | 68.949 | 59.893 | 69.440 | — | — | — | — |
| loop | 3.159 | 5.478 | — | — | — | — | — | 229.066 |
| sieve | 9.932 | 14.636 | — | — | — | — | — | 13.305 |
| nbody | 6.985 | 13.395 | — | — | — | — | — | 9.119 |

**Peak resident memory in MB**

| Program | Rift AOT | `rift run` | Rust | Go | Node | Python | Java | C |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| stations | 3.473 | 10.453 | 3.424 | 8.864 | — | — | 81.248 | — |
| stationsWide | 6.291 | 13.124 | 6.554 | 16.351 | — | — | 180.224 | — |
| csv_rows | 7.668 | 15.811 | — | 9.273 | — | — | — | — |
| events | 11.370 | 12.665 | 6.193 | 15.385 | 71.156 | 39.240 | — | — |
| regex | 2.687 | 12.648 | — | 5.063 | — | — | — | — |
| unicode | 13.402 | 35.127 | 10.076 | 17.498 | — | — | — | — |
| graph | 14.565 | 26.362 | 18.366 | 21.742 | — | — | — | — |
| lru | 1.720 | 8.323 | 1.819 | 4.424 | — | — | — | — |
| weighted | 10.174 | 16.646 | 10.207 | 13.615 | — | — | — | — |
| image | 2.818 | 9.437 | 2.851 | 5.341 | — | — | — | — |
| rle | 12.304 | 17.809 | 10.158 | 13.992 | — | — | — | — |
| matmul | 3.047 | 9.044 | — | — | — | — | — | 2.589 |
| axpy | 17.760 | 32.113 | — | — | — | — | — | 17.662 |
| fnv | 18.530 | 27.197 | 20.824 | 60.047 | — | — | — | — |
| sha | 18.612 | 27.197 | 20.824 | 60.146 | — | — | — | — |
| loop | 1.671 | 7.864 | — | — | — | — | — | 1.606 |
| sieve | 6.734 | 13.206 | — | — | — | — | — | 8.815 |
| nbody | 1.688 | 8.765 | — | — | — | — | — | 1.589 |

### Application benchmarks

The CLI reads 100,000 temperatures and prints statistics for 250 stations.
The search tool indexes the Rift guide and answers 48 BM25 queries.
BM25 ranks documents by word frequency and document length. The runner checks
the line numbers, order, text and scores against a separate Python implementation.
Rust and Go use one thread for indexing. Rift can use up to eight.

Each row shows medians for 9 fresh launches after one warmup. Time includes
startup, input, computation, output and exit. Rates include index construction.
The greeting measures startup with one argument and one line of output.
The packaged build removes symbols. The other Rift launches use a local release build.

| Program | Build | Elapsed ms | CPU ms | Rows/s or queries/s | Peak MB | Executable MB | Extra cache MB |
|---|---|---:|---:|---:|---:|---:|---:|
| Greeting | `rift run` | 3.68 | 2.55 | — | 7.80 | 14.479 | 0.000 |
| Greeting | Packaged `rift run` | 3.90 | 2.59 | — | 7.80 | 12.520 | 0.000 |
| Greeting | `--cached-aot` hit | 5.17 | 3.74 | — | 1.74 | 14.479 | 0.052 |
| Station CLI | `rift run` | 8.94 | 7.58 | 11,180,629 | 10.73 | 14.479 | 0.000 |
| Station CLI | `--cached-aot` hit | 8.71 | 6.99 | 11,483,582 | 3.74 | 14.479 | 0.072 |
| Station CLI | Rift AOT | 6.18 | 4.86 | 16,177,958 | 3.74 | 0.072 | 0.000 |
| Station CLI | Rust | 9.00 | 7.62 | 11,111,162 | 3.72 | 0.513 | 0.000 |
| Station CLI | Go | 10.97 | 10.13 | 9,115,112 | 8.91 | 2.475 | 0.000 |
| Guide search | `rift run` | 9.90 | 25.36 | 4,851 | 18.60 | 14.479 | 0.000 |
| Guide search | `--cached-aot` hit | 8.16 | 10.73 | 5,880 | 8.34 | 14.479 | 0.142 |
| Guide search | Rift AOT | 5.32 | 8.32 | 9,026 | 8.31 | 0.142 | 0.000 |
| Guide search | Rust | 6.52 | 5.16 | 7,357 | 4.47 | 0.537 | 0.000 |
| Guide search | Go | 8.52 | 7.81 | 5,635 | 10.44 | 2.832 | 0.000 |

For `rift run`, executable size means the shared CLI. The cache adds one native
program per build. AOT, Rust and Go sizes refer to each standalone executable.
Sizes exclude source files and shared libraries. Peak memory for cached runs
can reflect only the final process image. It excludes the compiler on a miss.

**First launch with an empty cache**

Each first launch below is a single observation. It includes C compilation.
The next launches verify the executable and run it with fresh input.

| Program | First ms | Cache hit ms | Default ms |
|---|---:|---:|---:|
| Greeting | 521.22 | 5.17 | 3.68 |
| Station CLI | 666.55 | 8.71 | 8.94 |
| Guide search | 1194.96 | 8.16 | 9.90 |

See the [method](../bench/lang/README.md#application-benchmarks), [runner](../bench/lang/applications.py) and [samples](../bench/lang/applications.csv).

### HTTP JSON responses

Four loopback servers generated an ID and a Boolean on each request. The client
checked each response. Rift AOT and `rift run` ran the same source. `rift run` used
eight workers. Rift AOT used up to one worker per processor. Go used `GOMAXPROCS=8`.
Rust used one OS thread per connection. The client
kept 64 connections open. Each of 5 rounds had one second of warmup and 15 measured seconds.
The table gives the median of each per-round measurement. CPU time is the server's
processor time per request, over all its threads. A separate server held
256 connections open after one request on each. Memory includes the whole server.
Listen time ends when the server prints its address. The size of `rift run` includes the shared CLI.
Rust formats the two JSON fields directly. Go and Rift use their JSON encoders.
See the [method](../bench/net/README.md) and [samples](../bench/net/results.csv).

| Server | Requests/s | CPU µs/request | p50 µs | p95 µs | p99 µs | p99.9 µs | Idle MB | Listen ms | Executable MB |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Rift AOT | 112,279 | 40.4 | 541.1 | 904.7 | 1,220.1 | 1,850.4 | 6.82 | 10.40 | 0.108 |
| `rift run` | 104,241 | 56.6 | 577.5 | 974.0 | 1,312.1 | 1,948.0 | 15.61 | 13.71 | 14.479 |
| Rust | 105,996 | 22.7 | 583.4 | 767.2 | 988.2 | 1,656.7 | 6.86 | 9.39 | 0.547 |
| Go | 102,540 | 52.0 | 589.0 | 1,009.5 | 1,329.6 | 1,923.7 | 7.60 | 10.48 | 3.588 |

### Worker scaling

The tables show median elapsed milliseconds over 9 runs per configuration.
Lower values are better. Each process starts fresh. `rift run --native typed` includes
compilation. Go and Rust run compiled binaries. The runner warms up each case once,
randomizes the order in each round and checks every answer. The change column
compares the two Rift builds. It marks a result as close when the middle 50%
of elapsed times overlap.

The first test splits 28 million arithmetic steps across the workers. The four
channel tests use four senders and four receivers. Independent pairs each have a
channel. Shared pairs use one channel. Each unbuffered test sends 40,000 integers.
Each buffered test sends 400,000 integers through channels with 64 slots.

Rift sets `--tasks`. Go sets `GOMAXPROCS`. Rust uses the specified number of
native threads for calculations. Its channel tests always use eight native
threads. A dash marks a configuration we did not measure. No test pins threads
to cores. The Rust comparison uses the nightly standard library's multi-consumer
channel. These results describe these implementations on one Apple M3 Ultra.

Both builds let idle workers scan the queues up to 64 times.
The new scheduler uses the channel handle that the waiting task already
holds. It no longer copies that handle for cancellation.
See [101 pairs of runs on independent channels](#independent-channels-over-101-runs)
and [longer transfers](#longer-channel-transfers) for more samples.

**Independent calculations**

| Workers | Rift before | Rift now | Change | Go | Rust |
|---:|---:|---:|---:|---:|---:|
| 1 | 92.00 | 92.66 | +0.7% (close) | 97.62 | 97.41 |
| 2 | 51.52 | 51.57 | +0.1% (close) | 53.82 | 53.39 |
| 4 | 28.46 | 28.52 | +0.2% (close) | 28.97 | 28.49 |
| 8 | 16.77 | 16.88 | +0.7% (close) | 16.25 | 15.77 |
| 16 | 11.37 | 11.46 | +0.8% (close) | 10.26 | 9.33 |
| 28 | 12.16 | 12.44 | +2.3% (close) | 10.79 | 10.11 |

**Independent, unbuffered**

| Workers | Rift before | Rift now | Change | Go | Rust |
|---:|---:|---:|---:|---:|---:|
| 1 | 18.37 | 18.43 | +0.3% (close) | 7.29 | — |
| 2 | 8.56 | 8.77 | +2.4% (close) | 6.78 | — |
| 4 | 7.98 | 7.36 | -7.8% (close) | 5.73 | — |
| 8 | 10.73 | 10.16 | -5.3% (close) | 5.75 | 92.88 |
| 16 | 10.41 | 9.76 | -6.3% (close) | 5.65 | — |
| 28 | 11.34 | 9.73 | -14.2% | 5.40 | — |

**Shared, unbuffered**

| Workers | Rift before | Rift now | Change | Go | Rust |
|---:|---:|---:|---:|---:|---:|
| 1 | 18.22 | 18.25 | +0.1% (close) | 7.16 | — |
| 2 | 12.16 | 12.00 | -1.3% (close) | 8.32 | — |
| 4 | 13.14 | 13.34 | +1.5% (close) | 8.93 | — |
| 8 | 17.93 | 17.50 | -2.4% (close) | 11.44 | 209.45 |
| 16 | 20.23 | 19.75 | -2.4% (close) | 12.02 | — |
| 28 | 20.32 | 19.86 | -2.3% (close) | 11.91 | — |

**Independent, buffered**

| Workers | Rift before | Rift now | Change | Go | Rust |
|---:|---:|---:|---:|---:|---:|
| 1 | 13.52 | 13.58 | +0.4% (close) | 12.10 | — |
| 2 | 9.72 | 9.42 | -3.1% (close) | 8.06 | — |
| 4 | 7.64 | 7.45 | -2.5% | 5.90 | — |
| 8 | 9.55 | 13.73 | +43.9% (close) | 6.59 | 26.08 |
| 16 | 8.89 | 9.93 | +11.7% (close) | 6.56 | — |
| 28 | 10.55 | 8.71 | -17.4% | 6.55 | — |

**Shared, buffered**

| Workers | Rift before | Rift now | Change | Go | Rust |
|---:|---:|---:|---:|---:|---:|
| 1 | 13.76 | 13.62 | -1.0% (close) | 12.02 | — |
| 2 | 18.45 | 18.01 | -2.4% (close) | 15.43 | — |
| 4 | 17.91 | 17.98 | +0.4% (close) | 17.50 | — |
| 8 | 21.13 | 20.99 | -0.7% (close) | 23.51 | 79.80 |
| 16 | 21.70 | 21.72 | +0.1% (close) | 23.79 | — |
| 28 | 21.81 | 21.27 | -2.5% (close) | 23.52 | — |

See [builds and commands](../bench/lang/README.md#worker-scaling),
[runner](../bench/lang/worker_scaling.py) and [samples with CPU time and peak memory](../bench/lang/scaling/results.csv).

### Message latency

Four senders and four receivers used one shared channel on eight workers.
Each round sent 40,000 integers. Each cell shows the median of nine round
percentiles after one warmup. The timer starts before the send and stops
after the receive. It includes queue time, scheduling and two calls to a
shared host clock. A full buffer can hold 64 messages. A zero-slot channel
requires the sender and receiver to meet. These timings describe this load
on one machine. See the [measurement code](../tests/channel_latency.rs)
and [samples](../bench/lang/controls/latency.csv).

| Slots | p50 µs | p95 µs | p99 µs | p99.9 µs |
|---:|---:|---:|---:|---:|
| 0 | 0.583 | 20.875 | 107.584 | 141.958 |
| 64 | 11.000 | 107.291 | 149.625 | 213.042 |

### Counting errors in 1 GiB of logs

We filtered 2,097,152 JSON Lines records by level and counted errors by HTTP status.
Each tool read the same file from standard input and wrote the same three counts in order.
The test checks the output of every process. The table shows medians from five rounds
after one warmup. Elapsed time includes process startup. Throughput uses elapsed time.

| Tool | CPU s | Elapsed s | MiB/s | Peak MB |
|---|---:|---:|---:|---:|
| Rift AOT | 3.266 | 3.268 | 313.4 | 2.05 |
| `rift run` | 3.671 | 3.673 | 278.8 | 9.63 |
| jq | 9.215 | 9.217 | 111.1 | 2.79 |
| Python | 4.355 | 4.357 | 235.0 | 15.53 |

We used an Apple M3 Ultra with macOS, jq 1.7.1 (Apple) and Python 3.13.7.
Rift AOT uses the C backend. `rift run` includes compilation.
The input repeats a synthetic block of 2,048 records. Each record has 512 bytes.
This measures one filter and aggregation with three groups. Different queries, data
and storage can change the result. This test does not affect the language rankings.
See the [commands](../tools/rift-log/README.md#benchmark), [runner](../bench/lang/logs.py)
and [samples](../bench/lang/controls/logs.csv).

### Compiler and static analysis

These medians cover 5 fresh CLI processes after one warmup. Check time includes
JSON output. Build time includes the C compiler and linker. Each compiled executable
printed the expected result. A proved site is a potential runtime error that the
checker ruled out. An open site needs further analysis. See the [raw measurements](../bench/lang/toolchain.csv).

| Program | Check ms | Build ms | Peak build MB | Binary bytes | Proved | Open |
|---|---:|---:|---:|---:|---:|---:|
| fib | 6.337 | 164.406 | 77.96 | 51,392 | 2 | 1 |
| loop | 6.837 | 169.762 | 77.40 | 51,000 | 4 | 1 |
| sieve | 5.844 | 173.028 | 78.86 | 51,880 | 7 | 0 |
| wordfreq | 4.961 | 309.360 | 89.36 | 70,024 | 17 | 2 |
| sort | 5.851 | 211.998 | 83.02 | 52,632 | 12 | 2 |
| json | 5.084 | 420.731 | 95.24 | 88,424 | 5 | 2 |
| strings | 5.837 | 316.030 | 87.80 | 70,120 | 4 | 2 |
| trees | 6.125 | 180.357 | 80.79 | 52,728 | 2 | 5 |
| nbody | 7.254 | 196.719 | 80.79 | 51,528 | 16 | 0 |
| records | 6.658 | 243.312 | 85.69 | 53,352 | 26 | 13 |

### Settlement replay

The [settlement task](../bench/tasks/trace-channel-race/task.md) includes a trace
of an overdraft. Every replay of that trace reproduced the same incorrect balance.
The corrected program processed the hidden test input on four threads. Its output
matched the expected balances during live execution, recording, and replay.
Each replay received no input. Median elapsed time was 64.64 ms live and
67.65 ms with recording. The median trace size was
22,743 bytes.

| Threads | Original fault reproduced | Fixed output matched | Median fixed replay ms |
|---|---:|---:|---:|
| 1 | 5/5 | 5/5 | 9.24 |
| 4 | 5/5 | 5/5 | 7.71 |
| 8 | 5/5 | 5/5 | 7.05 |

### Script startup

Each process read one argument and printed `Hello, Ada!`. The timer includes
startup, compilation, output and shutdown. Rift used the typed JIT.
Both script tests used the [same host and tools](#how-to-read-these-results)
as the core programs. Each test used 31 rounds after one warmup.
The runner changed the order each round and checked every reply.

| Command | Median elapsed ms | Middle 50% ms | Median CPU ms | Median peak MB |
|---|---:|---:|---:|---:|
| `rift run -e` | 3.952 | 3.588–4.138 | 2.714 | 7.75 |
| `rift run examples/greet` | 3.767 | 3.554–4.145 | 2.535 | 7.82 |
| `rift run -` with file input | 3.694 | 3.555–3.971 | 2.468 | 7.80 |
| `rift run` with a module | 3.951 | 3.576–4.254 | 2.667 | 7.78 |
| `node -e` | 20.987 | 20.544–21.271 | 19.176 | 40.30 |
| `python3 -c` | 11.396 | 11.211–11.543 | 9.882 | 14.11 |

The startup test measures a single short command. The [paired Rift runs](#loading-built-in-functions-at-startup)
compare two versions of the compiler in a separate session. See the
[method](../bench/lang/README.md#script-startup),
[runner](../bench/lang/startup.py) and [samples](../bench/lang/controls/startup.csv).

### Repeated script calls

Each call read a different argument. The client checked the greeting before
it sent the next request. Each cell shows a median over 31 rounds.

| Source | 20 launches, ms | One batch of 20, ms | Less elapsed time |
|---|---:|---:|---:|
| Inline code | 68.669 | 4.435 | 93.5% |
| Script file | 69.040 | 4.705 | 93.2% |

The timer includes Python client work, process startup, compilation,
communication, output checks and shutdown. Each batch started a new
process. Later requests reused the workspace and compiled zero new
functions. Rift read the file again for each request in the file test.

Neither script test affects the language rankings. See the
[method](../bench/lang/README.md#repeated-script-calls),
[runner](../bench/lang/batch.py) and [samples](../bench/lang/controls/batch.csv).

### Rift AOT and Metal on ARM64

Each command parses one iteration count and prints one integer.
The table gives median elapsed milliseconds for 32 pairs per row.
Each pair runs both programs. The timer includes launch and exit.
A ratio above 1 means Metal took longer. A win means Rift finished first in a pair.

Both programs ran on one virtual CPU in the same ARM64 Linux VM on an Apple M3 Ultra.
Rift emitted C99 for GCC 12.2 with `-O3`. Metal generated a static ARM64 executable.
Compilation ran before timing. These integer loops do not measure `rift run`,
server workloads or the programs in Metal's Language Index.

| Program | Iterations | Rift ms | Metal ms | Metal / Rift | Rift wins |
|---|---:|---:|---:|---:|---:|
| modulo | 0 | 0.2538 | 0.1700 | 0.67 | 1/32 |
| modulo | 160 | 0.2464 | 0.1619 | 0.66 | 1/32 |
| modulo | 1,280 | 0.2746 | 0.1735 | 0.63 | 0/32 |
| modulo | 25,000 | 0.3203 | 0.2885 | 0.90 | 8/32 |
| modulo | 100,000 | 0.4718 | 0.7158 | 1.52 | 31/32 |
| modulo | 1,000,000 | 2.6731 | 5.4813 | 2.05 | 32/32 |
| modulo | 10,000,000 | 22.7460 | 52.0535 | 2.29 | 32/32 |
| random | 0 | 0.2752 | 0.1627 | 0.59 | 0/32 |
| random | 160 | 0.2708 | 0.1772 | 0.65 | 2/32 |
| random | 1,280 | 0.2577 | 0.1914 | 0.74 | 2/32 |
| random | 25,000 | 0.3652 | 0.3944 | 1.08 | 27/32 |
| random | 100,000 | 0.6944 | 1.0833 | 1.56 | 32/32 |
| random | 1,000,000 | 4.0476 | 8.7820 | 2.17 | 32/32 |
| random | 10,000,000 | 36.6717 | 84.7555 | 2.31 | 32/32 |
| threshold | 0 | 0.2612 | 0.1566 | 0.60 | 0/32 |
| threshold | 160 | 0.2297 | 0.1497 | 0.65 | 1/32 |
| threshold | 1,280 | 0.2528 | 0.1477 | 0.58 | 1/32 |
| threshold | 25,000 | 0.2554 | 0.2260 | 0.88 | 5/32 |
| threshold | 100,000 | 0.3654 | 0.4474 | 1.22 | 28/32 |
| threshold | 1,000,000 | 0.8440 | 2.8254 | 3.35 | 32/32 |
| threshold | 10,000,000 | 5.5094 | 25.5712 | 4.64 | 32/32 |
| bitmix | 0 | 0.2360 | 0.1476 | 0.63 | 0/32 |
| bitmix | 160 | 0.2750 | 0.1911 | 0.69 | 2/32 |
| bitmix | 1,280 | 0.2532 | 0.1658 | 0.65 | 1/32 |
| bitmix | 25,000 | 0.2740 | 0.2434 | 0.89 | 8/32 |
| bitmix | 100,000 | 0.2859 | 0.3937 | 1.38 | 29/32 |
| bitmix | 1,000,000 | 0.5966 | 2.5567 | 4.29 | 32/32 |
| bitmix | 10,000,000 | 3.2904 | 23.1957 | 7.05 | 32/32 |
| branch | 0 | 0.2670 | 0.1843 | 0.69 | 1/32 |
| branch | 160 | 0.2480 | 0.1566 | 0.63 | 2/32 |
| branch | 1,280 | 0.2716 | 0.1865 | 0.69 | 1/32 |
| branch | 25,000 | 0.3089 | 0.2511 | 0.81 | 4/32 |
| branch | 100,000 | 0.3462 | 0.4721 | 1.36 | 29/32 |
| branch | 1,000,000 | 0.9536 | 3.1758 | 3.33 | 32/32 |
| branch | 10,000,000 | 6.1438 | 29.6850 | 4.83 | 32/32 |
| lookup | 0 | 0.2853 | 0.1507 | 0.53 | 0/32 |
| lookup | 160 | 0.2558 | 0.1844 | 0.72 | 0/32 |
| lookup | 1,280 | 0.2508 | 0.1759 | 0.70 | 0/32 |
| lookup | 25,000 | 0.2992 | 0.5541 | 1.85 | 31/32 |
| lookup | 100,000 | 0.5053 | 1.7440 | 3.45 | 32/32 |
| lookup | 1,000,000 | 2.1673 | 15.6174 | 7.21 | 32/32 |
| lookup | 10,000,000 | 17.7801 | 152.9719 | 8.60 | 32/32 |

#### Static linking control

We repeated the test with static linking for Rift. Metal used the same executables.
The two sessions ran separately. Compare programs within each session.

| Program | Iterations | Rift ms | Metal ms | Metal / Rift | Rift wins |
|---|---:|---:|---:|---:|---:|
| modulo | 0 | 0.2122 | 0.1457 | 0.69 | 3/32 |
| modulo | 160 | 0.1898 | 0.1436 | 0.76 | 3/32 |
| modulo | 1,280 | 0.2341 | 0.1724 | 0.74 | 5/32 |
| modulo | 25,000 | 0.2687 | 0.3075 | 1.14 | 24/32 |
| modulo | 100,000 | 0.4675 | 0.7451 | 1.59 | 31/32 |
| modulo | 1,000,000 | 2.6159 | 5.4415 | 2.08 | 32/32 |
| modulo | 10,000,000 | 22.6646 | 52.4132 | 2.31 | 32/32 |
| random | 0 | 0.1907 | 0.1699 | 0.89 | 8/32 |
| random | 160 | 0.1948 | 0.1633 | 0.84 | 8/32 |
| random | 1,280 | 0.1902 | 0.1559 | 0.82 | 4/32 |
| random | 25,000 | 0.2970 | 0.3654 | 1.23 | 30/32 |
| random | 100,000 | 0.6290 | 1.0733 | 1.71 | 32/32 |
| random | 1,000,000 | 4.0178 | 8.7833 | 2.19 | 32/32 |
| random | 10,000,000 | 36.6838 | 84.4727 | 2.30 | 32/32 |
| threshold | 0 | 0.2181 | 0.1782 | 0.82 | 3/32 |
| threshold | 160 | 0.1770 | 0.1634 | 0.92 | 6/32 |
| threshold | 1,280 | 0.1884 | 0.1538 | 0.82 | 8/32 |
| threshold | 25,000 | 0.2099 | 0.2169 | 1.03 | 19/32 |
| threshold | 100,000 | 0.2786 | 0.4668 | 1.68 | 31/32 |
| threshold | 1,000,000 | 0.7777 | 2.7624 | 3.55 | 32/32 |
| threshold | 10,000,000 | 5.3843 | 25.6137 | 4.76 | 32/32 |
| bitmix | 0 | 0.1855 | 0.1651 | 0.89 | 7/32 |
| bitmix | 160 | 0.1960 | 0.1617 | 0.83 | 7/32 |
| bitmix | 1,280 | 0.1952 | 0.1765 | 0.90 | 7/32 |
| bitmix | 25,000 | 0.2135 | 0.2154 | 1.01 | 18/32 |
| bitmix | 100,000 | 0.2221 | 0.3806 | 1.71 | 29/32 |
| bitmix | 1,000,000 | 0.5337 | 2.5032 | 4.69 | 32/32 |
| bitmix | 10,000,000 | 3.1939 | 23.0858 | 7.23 | 32/32 |
| branch | 0 | 0.1996 | 0.1683 | 0.84 | 4/32 |
| branch | 160 | 0.1870 | 0.1578 | 0.84 | 7/32 |
| branch | 1,280 | 0.2021 | 0.1548 | 0.77 | 5/32 |
| branch | 25,000 | 0.2360 | 0.2501 | 1.06 | 18/32 |
| branch | 100,000 | 0.2766 | 0.4659 | 1.68 | 31/32 |
| branch | 1,000,000 | 0.8552 | 3.1267 | 3.66 | 32/32 |
| branch | 10,000,000 | 6.0731 | 29.3756 | 4.84 | 32/32 |
| lookup | 0 | 0.2003 | 0.1563 | 0.78 | 6/32 |
| lookup | 160 | 0.1941 | 0.1838 | 0.95 | 8/32 |
| lookup | 1,280 | 0.2085 | 0.1812 | 0.87 | 11/32 |
| lookup | 25,000 | 0.2511 | 0.5606 | 2.23 | 32/32 |
| lookup | 100,000 | 0.4432 | 1.7421 | 3.93 | 32/32 |
| lookup | 1,000,000 | 2.1556 | 15.6893 | 7.28 | 32/32 |
| lookup | 10,000,000 | 17.6136 | 151.0719 | 8.58 | 32/32 |

#### Rift startup with static linking

This separate run paired two builds of each Rift program on ARM64 Linux.
The default build used dynamic linking. The other used `rift build --aot-c --static`.
Each row includes 32 pairs. Each build ran first in 16 pairs.
The zero-iteration rows measure launch, input parsing, output and exit.
Time saved is the reduction in median elapsed time relative to dynamic linking.
The modulo executable grew from 71,424 bytes to 703,880 bytes.
Compare times within this table. The Metal sessions ran separately.

| Program | Iterations | Dynamic ms | Static ms | Time saved |
|---|---:|---:|---:|---:|
| modulo | 0 | 0.1657 | 0.1144 | 31.0% |
| modulo | 1,280 | 0.1709 | 0.1167 | 31.7% |
| random | 0 | 0.1671 | 0.1168 | 30.1% |
| random | 1,280 | 0.1703 | 0.1304 | 23.4% |
| threshold | 0 | 0.1605 | 0.1128 | 29.7% |
| threshold | 1,280 | 0.1672 | 0.1170 | 30.0% |
| bitmix | 0 | 0.1576 | 0.1136 | 27.9% |
| bitmix | 1,280 | 0.1634 | 0.1186 | 27.4% |
| branch | 0 | 0.1635 | 0.1175 | 28.1% |
| branch | 1,280 | 0.1639 | 0.1205 | 26.5% |
| lookup | 0 | 0.1665 | 0.1194 | 28.3% |
| lookup | 1,280 | 0.1659 | 0.1174 | 29.2% |

See the [paired startup samples](../bench/lang/metal/linking.csv).
Static linking needs a compatible C compiler and static libraries.

See the [programs and method](../bench/lang/metal/README.md),
[default samples](../bench/lang/metal/default.csv) and
[static samples](../bench/lang/metal/static.csv).
These results are separate from the main language rankings.
<!-- end bench/lang/scorecard.py -->

### Native runner comparisons

The tests below measure startup, script calls and changes to the
compiler and runtime. Each section gives the revisions and test method.

- [Native core workloads](#native-core-workloads)
- [Channel scheduling](#channel-scheduling)
- [Independent channels over 101 runs](#independent-channels-over-101-runs)
- [Longer channel transfers](#longer-channel-transfers)
- [Channel storage and transfers](#channel-storage-and-transfers)
- [Worker scans](#worker-scans)
- [Shared channel backoff](#shared-channel-backoff)
- [Channel rechecks](#channel-rechecks)
- [Buffered channels and step counting](#buffered-channels-and-step-counting)
- [Channel contention](#channel-contention)
- [Channel transfers and record updates](#channel-transfers-and-record-updates)
- [Temporary values and channels](#temporary-values-and-channels)
- [JSON containers](#json-containers-in-the-native-runner)
- [TOML scans](#toml-scans-in-the-native-runner)
- [Decimal output](#decimal-output-in-the-native-runner)
- [File reads](#file-reads-in-the-native-runner)
- [Unicode positions](#unicode-positions-in-the-native-runner)
- [Calendar dates](#calendar-dates-in-the-native-runner)
- [Byte searches](#byte-searches-in-the-native-runner)
- [List literals](#list-literals-in-the-native-runner)
- [TOML](#toml-in-the-native-runner)
- [Compilation and short runs](#compilation-and-short-runs)
- [Regular expression searches](#regular-expression-searches-in-the-native-runner)
- [Timestamps](#timestamps-in-the-native-runner)
- [File paths](#file-paths-in-the-native-runner)
- [Reading delimited rows](#reading-delimited-rows-in-the-native-runner)
- [Range loops and list construction](#range-loops-and-list-construction-in-the-native-runner)
- [Direct function calls](#direct-function-calls-in-the-native-runner)
- [JSON lines](#json-lines-in-the-native-runner)
- [Split fields](#split-fields-in-the-native-runner)
- [Script startup](#script-startup) and [repeated calls](#repeated-script-calls)
- [Numbered text joins](#numbered-text-joins) and [repeated joins](#repeated-text-joins)
- [Fixed sums](#fixed-sums-in-the-native-runner) and [modular sums](#modular-sums)

### Native core workloads

We ran the same ten programs with two builds of `rift run --native typed`.
Each row reports medians from 21 pairs of fresh processes after one warmup.
The runner randomized build order and checked the output of each process.
See the [builds and commands](../bench/lang/README.md#native-core-workloads)
and [core samples](../bench/lang/controls/worker_core.csv).

<!-- controls/worker_core.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| fib | 12.092 | 12.152 | +0.5% | 13.391 | 13.552 | 7.82 | 7.80 |
| loop | 4.239 | 4.225 | −0.3% | 5.567 | 5.530 | 8.11 | 8.06 |
| sieve | 14.080 | 14.068 | −0.1% | 15.502 | 15.430 | 13.43 | 13.43 |
| wordfreq | 44.869 | 45.601 | +1.6% | 46.409 | 47.233 | 24.71 | 24.84 |
| sort | 10.944 | 10.933 | −0.1% | 12.430 | 12.478 | 25.43 | 25.44 |
| json | 83.616 | 83.289 | −0.4% | 85.473 | 85.106 | 61.34 | 61.36 |
| strings | 41.801 | 41.780 | −0.1% | 43.475 | 43.504 | 34.19 | 34.14 |
| trees | 64.982 | 64.487 | −0.8% | 66.396 | 65.962 | 8.29 | 8.31 |
| nbody | 17.056 | 17.070 | +0.1% | 18.490 | 18.406 | 8.75 | 8.67 |
| records | 22.797 | 21.296 | −6.6% | 24.405 | 22.964 | 40.14 | 40.29 |
<!-- end controls/worker_core.csv -->

### Tasks and channels in compiled programs

`rift build --aot-c` started one thread for each task until 2026-12-25. Its tasks now
share a few threads, and a task that waits for a channel or another task gives its
thread to the next one. These are median elapsed times in seconds for
[`channels.rift`](../bench/lang/rift/channels.rift), startup included.

| Part | Compiled at `22119e4` | Compiled at `7e8c162` | `rift run` at `7e8c162` |
|---|---:|---:|---:|
| 1 sender, 1 receiver | 1.23 | 0.20 | 0.22 |
| 8 senders, 8 receivers | 8.78 | 0.32 | 0.69 |
| Ring of 100 tasks | over 60 | 1.45 | 2.07 |

Measured on 2026-12-26 on an Apple M3 Ultra, 5 runs each and 3 runs of the first column.
The ring at `22119e4` was stopped after 60 seconds on 2026-12-25. The 8 by 8 part used
about 120 seconds of processor time before and 0.6 seconds now.

### Channel scheduling

The scheduler now reuses the channel handle that the waiting task holds.
The tests below use the builds from [Native core workloads](#native-core-workloads).
The [runtime tests](../bench/lang/controls/worker_controls.csv) use 21 pairs.
They repeat the [storage and transfer tests](#channel-storage-and-transfers)
to check the cost of the changes on small queues and single workers.

<!-- controls/worker_controls.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| signed_division | 31.545 | 31.508 | −0.1% | 34.592 | 34.709 | 168.05 | 168.08 |
| idle_channels | 5.056 | 5.026 | −0.6% | 6.396 | 6.354 | 17.17 | 17.12 |
| mailboxes | 5.939 | 5.960 | +0.4% | 7.269 | 7.384 | 17.30 | 17.27 |
| queued | 20.903 | 20.956 | +0.3% | 22.298 | 22.390 | 18.94 | 18.92 |
| float_queue | 21.341 | 21.473 | +0.6% | 22.741 | 22.933 | 18.94 | 18.89 |
| flags_queue | 20.794 | 20.871 | +0.4% | 22.153 | 22.243 | 9.40 | 9.45 |
| handoff | 4.890 | 4.705 | −3.8% | 6.145 | 6.007 | 8.04 | 8.08 |
| rendezvous1 | 9.666 | 9.585 | −0.8% | 10.984 | 10.890 | 8.39 | 8.39 |
| rendezvous2 | 6.335 | 6.290 | −0.7% | 7.605 | 7.550 | 8.40 | 8.40 |
| single1 | 19.052 | 19.104 | +0.3% | 20.348 | 20.466 | 8.40 | 8.39 |
| single2 | 8.959 | 8.913 | −0.5% | 10.225 | 10.256 | 8.40 | 8.42 |
| buffered1 | 14.262 | 14.190 | −0.5% | 15.642 | 15.531 | 8.40 | 8.39 |
| buffered2 | 13.828 | 13.813 | −0.1% | 15.122 | 15.123 | 8.40 | 8.39 |
<!-- end controls/worker_controls.csv -->

The [contention tests](../bench/lang/controls/worker_contention.csv) use 41 pairs.
Four senders and four receivers share one channel or use four independent
channels. The last number in each name gives the worker limit. Each row
shows medians. “Close” means the middle halves of the two sets of elapsed
times overlap. All channel tables with an elapsed change use this rule.

<!-- controls/worker_contention.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-2 | 12.181 | 11.247 | −7.7% | 9.271 | 8.705 | -6.1% (close) | 8.86 | 8.83 |
| independent-unbuffered-8 | 19.585 | 17.157 | −12.4% | 10.630 | 9.399 | -11.6% (close) | 9.13 | 9.08 |
| independent-buffered-2 | 13.277 | 13.006 | −2.0% | 9.801 | 9.687 | -1.2% (close) | 8.85 | 8.85 |
| independent-buffered-8 | 18.265 | 15.358 | −15.9% | 9.800 | 8.468 | -13.6% (close) | 9.11 | 9.11 |
| shared-unbuffered-2 | 11.183 | 10.948 | −2.1% | 12.097 | 12.029 | -0.6% (close) | 8.86 | 8.78 |
| shared-unbuffered-8 | 22.768 | 20.558 | −9.7% | 17.886 | 17.472 | -2.3% (close) | 9.13 | 9.04 |
| shared-buffered-2 | 21.297 | 19.086 | −10.4% | 18.128 | 16.980 | -6.3% (close) | 8.85 | 8.85 |
| shared-buffered-8 | 24.876 | 25.855 | +3.9% | 20.438 | 20.887 | +2.2% (close) | 9.11 | 9.13 |
| handoff | 4.894 | 4.662 | −4.7% | 6.272 | 6.000 | -4.3% | 8.06 | 8.08 |
| rendezvous1 | 9.541 | 9.481 | −0.6% | 10.894 | 10.840 | -0.5% (close) | 8.37 | 8.37 |
| rendezvous2 | 6.389 | 6.325 | −1.0% | 7.697 | 7.679 | -0.2% (close) | 8.40 | 8.40 |
| single2 | 8.665 | 8.643 | −0.3% | 9.991 | 9.969 | -0.2% (close) | 8.40 | 8.40 |
| buffered2 | 13.634 | 13.683 | +0.4% | 14.945 | 14.984 | +0.3% (close) | 8.42 | 8.40 |
<!-- end controls/worker_contention.csv -->

### Independent channels over 101 runs

The [independent tests](../bench/lang/controls/worker_rechecks.csv) use
101 pairs per worker limit. Each unbuffered test sends 40,000 messages.
Each buffered test sends 400,000 messages with 64 slots per channel.
These tests include startup and compilation.

<!-- controls/worker_rechecks.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-1 | 16.578 | 16.552 | −0.2% | 17.931 | 17.923 | 0.0% (close) | 8.78 | 8.80 |
| independent-unbuffered-2 | 12.229 | 10.352 | −15.3% | 9.238 | 8.476 | -8.2% (close) | 8.86 | 8.81 |
| independent-unbuffered-4 | 12.820 | 11.776 | −8.1% | 7.926 | 7.368 | -7.0% | 8.96 | 8.95 |
| independent-unbuffered-8 | 19.706 | 18.802 | −4.6% | 10.649 | 10.360 | -2.7% (close) | 9.13 | 9.09 |
| independent-unbuffered-16 | 23.731 | 19.692 | −17.0% | 11.333 | 10.270 | -9.4% (close) | 9.36 | 9.31 |
| independent-unbuffered-28 | 25.600 | 24.129 | −5.7% | 10.732 | 9.949 | -7.3% (close) | 9.72 | 9.67 |
| independent-buffered-1 | 12.373 | 12.290 | −0.7% | 13.699 | 13.657 | -0.3% (close) | 8.78 | 8.78 |
| independent-buffered-2 | 13.209 | 12.937 | −2.1% | 9.858 | 9.596 | -2.7% (close) | 8.85 | 8.85 |
| independent-buffered-4 | 13.727 | 13.352 | −2.7% | 7.779 | 7.574 | -2.6% (close) | 8.96 | 8.96 |
| independent-buffered-8 | 18.045 | 17.277 | −4.3% | 9.673 | 9.281 | -4.1% (close) | 9.13 | 9.09 |
| independent-buffered-16 | 21.352 | 19.837 | −7.1% | 10.227 | 9.727 | -4.9% (close) | 9.34 | 9.32 |
| independent-buffered-28 | 26.644 | 24.695 | −7.3% | 10.343 | 9.600 | -7.2% (close) | 9.72 | 9.67 |
<!-- end controls/worker_rechecks.csv -->

### Longer channel transfers

These [21 pairs per workload](../bench/lang/controls/worker_sustained.csv)
repeat the same work with ten times as many messages. Each unbuffered
test sends 400,000 messages. Each buffered test sends 4 million.
A longer test reduces the share of time spent on startup and compilation.
It still includes both costs.

<!-- controls/worker_sustained.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-4 | 95.012 | 92.804 | −2.3% | 34.194 | 27.912 | -18.4% | 8.96 | 8.95 |
| independent-unbuffered-8 | 108.221 | 94.306 | −12.9% | 38.178 | 31.035 | -18.7% | 9.13 | 9.08 |
| independent-unbuffered-28 | 102.772 | 101.847 | −0.9% | 34.641 | 30.598 | -11.7% (close) | 9.72 | 9.58 |
| independent-buffered-4 | 101.212 | 98.519 | −2.7% | 32.414 | 30.966 | -4.5% (close) | 8.96 | 8.96 |
| independent-buffered-8 | 119.250 | 109.166 | −8.5% | 39.566 | 34.765 | -12.1% (close) | 9.11 | 9.09 |
| independent-buffered-28 | 115.001 | 112.124 | −2.5% | 34.829 | 33.020 | -5.2% (close) | 9.70 | 9.68 |
| shared-unbuffered-4 | 98.535 | 92.020 | −6.6% | 85.118 | 82.015 | -3.6% | 8.96 | 8.96 |
| shared-unbuffered-8 | 205.740 | 180.857 | −12.1% | 138.194 | 133.440 | -3.4% | 9.14 | 9.11 |
| shared-unbuffered-28 | 417.441 | 354.758 | −15.0% | 159.272 | 156.057 | -2.0% (close) | 9.76 | 9.65 |
| shared-buffered-4 | 191.929 | 192.680 | +0.4% | 123.578 | 124.477 | +0.7% (close) | 8.98 | 8.96 |
| shared-buffered-8 | 226.500 | 234.344 | +3.5% | 163.362 | 164.855 | +0.9% (close) | 9.13 | 9.13 |
| shared-buffered-28 | 256.164 | 270.320 | +5.5% | 168.151 | 170.901 | +1.6% (close) | 9.73 | 9.73 |
<!-- end controls/worker_sustained.csv -->

### Combined channel changes

These [101 pairs per worker limit](../bench/lang/controls/worker_combined.csv)
compare the current scheduler with the build from before the channel
storage changes. They measure the two changes together. Each pair ran
on the same host. See the [earlier baseline](../bench/lang/README.md#channel-storage).

<!-- controls/worker_combined.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-1 | 15.908 | 16.509 | +3.8% | 17.336 | 17.962 | +3.6% | 8.60 | 8.78 |
| independent-unbuffered-2 | 10.793 | 11.305 | +4.7% | 8.774 | 8.880 | +1.2% (close) | 8.72 | 8.83 |
| independent-unbuffered-4 | 13.881 | 11.842 | −14.7% | 8.272 | 7.553 | -8.7% | 8.81 | 8.96 |
| independent-unbuffered-8 | 20.995 | 17.599 | −16.2% | 11.012 | 9.767 | -11.3% (close) | 8.98 | 9.09 |
| independent-unbuffered-16 | 22.735 | 19.604 | −13.8% | 10.911 | 10.251 | -6.0% (close) | 9.21 | 9.31 |
| independent-unbuffered-28 | 28.436 | 25.352 | −10.8% | 11.324 | 10.313 | -8.9% (close) | 9.54 | 9.67 |
| independent-buffered-1 | 13.992 | 12.476 | −10.8% | 15.446 | 13.942 | -9.7% | 8.60 | 8.80 |
| independent-buffered-2 | 14.441 | 13.150 | −8.9% | 10.751 | 9.970 | -7.3% | 8.73 | 8.85 |
| independent-buffered-4 | 16.188 | 13.752 | −15.0% | 8.722 | 8.043 | -7.8% (close) | 8.83 | 8.96 |
| independent-buffered-8 | 19.970 | 17.277 | −13.5% | 9.916 | 9.400 | -5.2% (close) | 8.98 | 9.11 |
| independent-buffered-16 | 23.098 | 19.396 | −16.0% | 10.618 | 9.452 | -11.0% (close) | 9.19 | 9.34 |
| independent-buffered-28 | 30.300 | 24.215 | −20.1% | 11.684 | 9.483 | -18.8% (close) | 9.58 | 9.68 |
<!-- end controls/worker_combined.csv -->

### Shorter idle scans

We also tested [a build with fewer scans](../bench/lang/README.md#shorter-idle-scans).
It used the same baseline and the same 21 pairs per test. The new scheduler
keeps the original limit of 64 scans. With 28 workers sharing one unbuffered
channel, the shorter limit increased elapsed time in every pair.
See the [samples](../bench/lang/controls/reduced_scans.csv).

<!-- controls/reduced_scans.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-4 | 105.670 | 94.188 | −10.9% | 34.511 | 28.303 | -18.0% (close) | 8.96 | 8.91 |
| independent-unbuffered-8 | 115.055 | 116.469 | +1.2% | 40.436 | 34.206 | -15.4% (close) | 9.13 | 9.08 |
| independent-unbuffered-28 | 114.666 | 100.634 | −12.2% | 36.719 | 30.937 | -15.7% | 9.75 | 9.67 |
| independent-buffered-4 | 126.724 | 126.314 | −0.3% | 41.126 | 41.061 | -0.2% (close) | 8.96 | 8.95 |
| independent-buffered-8 | 126.693 | 114.875 | −9.3% | 41.677 | 36.951 | -11.3% | 9.14 | 9.09 |
| independent-buffered-28 | 136.984 | 135.221 | −1.3% | 42.835 | 40.829 | -4.7% (close) | 9.70 | 9.65 |
| shared-unbuffered-4 | 98.892 | 93.520 | −5.4% | 84.638 | 81.653 | -3.5% | 8.96 | 8.93 |
| shared-unbuffered-8 | 217.495 | 212.710 | −2.2% | 140.362 | 138.566 | -1.3% (close) | 9.11 | 9.08 |
| shared-unbuffered-28 | 422.627 | 602.376 | +42.5% | 163.473 | 186.611 | +14.2% | 9.72 | 9.67 |
| shared-buffered-4 | 170.078 | 141.804 | −16.6% | 118.818 | 112.177 | -5.6% | 8.98 | 8.95 |
| shared-buffered-8 | 231.585 | 230.093 | −0.6% | 163.272 | 161.428 | -1.1% (close) | 9.13 | 9.09 |
| shared-buffered-28 | 263.979 | 265.354 | +0.5% | 169.519 | 166.437 | -1.8% (close) | 9.76 | 9.70 |
<!-- end controls/reduced_scans.csv -->

### Core tests for channel storage

The [earlier builds](../bench/lang/README.md#channel-storage) both used
a limit of 64 scans. The [core tests](../bench/lang/controls/buffer_core.csv)
used 21 pairs of fresh processes.

<!-- controls/buffer_core.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| fib | 13.282 | 13.277 | 0.0% | 14.957 | 14.873 | 7.83 | 7.86 |
| loop | 4.989 | 4.980 | −0.2% | 6.403 | 6.425 | 8.06 | 8.11 |
| sieve | 15.050 | 15.004 | −0.3% | 16.596 | 16.663 | 13.35 | 13.47 |
| wordfreq | 45.634 | 45.991 | +0.8% | 47.615 | 48.069 | 24.64 | 24.82 |
| sort | 11.974 | 11.921 | −0.4% | 13.693 | 13.680 | 25.40 | 25.43 |
| json | 86.042 | 86.051 | 0.0% | 88.190 | 88.223 | 61.47 | 61.42 |
| strings | 43.802 | 44.187 | +0.9% | 45.801 | 46.298 | 34.55 | 34.65 |
| trees | 67.912 | 68.534 | +0.9% | 69.682 | 70.336 | 8.27 | 8.32 |
| nbody | 18.134 | 18.252 | +0.7% | 19.760 | 19.927 | 8.70 | 8.75 |
| records | 23.105 | 22.976 | −0.6% | 25.001 | 24.973 | 41.01 | 41.30 |
<!-- end controls/buffer_core.csv -->

### Channel storage and transfers

These tests use the builds from [Core tests for channel storage](#core-tests-for-channel-storage).
The first pending message fits in the channel. Once a second message arrives,
the channel allocates a queue. Each integer and float uses eight bytes.
Each Boolean uses one byte. The memory columns include the whole process.

The [runtime tests](../bench/lang/controls/runtime_controls.csv) use 21 pairs.
`idle_channels` opens 50,000 channels and uses one. `mailboxes` sends one
message to each of 50,000 channels. The next three tests fill a queue with
1,048,576 integers, floats or Booleans. They check the order on receipt.
The integer test closes the channel before it reads the messages.
`signed_division` tests division and remainder on positive and negative
integers with constant divisors of 8 and 64.

<!-- controls/runtime_controls.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| signed_division | 49.447 | 33.837 | −31.6% | 52.140 | 36.839 | 168.05 | 168.10 |
| idle_channels | 5.912 | 5.862 | −0.8% | 7.546 | 7.497 | 17.07 | 17.17 |
| mailboxes | 8.368 | 6.933 | −17.1% | 10.075 | 8.589 | 20.45 | 17.37 |
| queued | 27.000 | 22.324 | −17.3% | 28.963 | 24.120 | 27.23 | 18.94 |
| float_queue | 27.827 | 22.669 | −18.5% | 29.737 | 24.569 | 27.23 | 18.94 |
| flags_queue | 28.013 | 21.870 | −21.9% | 30.019 | 23.539 | 27.23 | 9.45 |
| handoff | 6.022 | 5.578 | −7.4% | 7.494 | 7.068 | 8.03 | 8.08 |
| rendezvous1 | 10.490 | 10.571 | +0.8% | 11.855 | 12.144 | 8.32 | 8.42 |
| rendezvous2 | 7.137 | 7.200 | +0.9% | 8.594 | 8.687 | 8.39 | 8.44 |
| single1 | 19.902 | 20.677 | +3.9% | 21.551 | 22.332 | 8.31 | 8.40 |
| single2 | 9.733 | 9.801 | +0.7% | 11.296 | 11.400 | 8.37 | 8.44 |
| buffered1 | 16.935 | 15.230 | −10.1% | 18.560 | 16.813 | 8.31 | 8.42 |
| buffered2 | 16.911 | 14.938 | −11.7% | 18.408 | 16.532 | 8.37 | 8.47 |
<!-- end controls/runtime_controls.csv -->

The [contention tests](../bench/lang/controls/buffer_contention.csv)
use 41 pairs. Four senders and four receivers use four independent channels
or one shared channel. They send 40,000 messages without a buffer or
400,000 with a buffer of 64 slots. The last number gives the worker limit.
In this table and the next, “close” means the middle halves of the two sets
of elapsed times overlap.

<!-- controls/buffer_contention.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-2 | 15.471 | 15.297 | −1.1% | 11.643 | 11.811 | +1.4% (close) | 8.68 | 8.83 |
| independent-unbuffered-8 | 21.181 | 20.765 | −2.0% | 11.120 | 11.463 | +3.1% (close) | 8.99 | 9.13 |
| independent-buffered-2 | 16.412 | 16.704 | +1.8% | 12.120 | 12.458 | +2.8% (close) | 8.72 | 8.86 |
| independent-buffered-8 | 19.643 | 19.845 | +1.0% | 10.431 | 10.667 | +2.3% (close) | 8.98 | 9.13 |
| shared-unbuffered-2 | 12.228 | 12.485 | +2.1% | 13.126 | 13.370 | +1.9% (close) | 8.72 | 8.85 |
| shared-unbuffered-8 | 35.105 | 33.015 | −6.0% | 21.279 | 20.840 | -2.1% (close) | 8.93 | 9.13 |
| shared-buffered-2 | 21.831 | 18.144 | −16.9% | 20.251 | 17.424 | -14.0% | 8.73 | 8.85 |
| shared-buffered-8 | 35.142 | 31.789 | −9.5% | 26.088 | 22.905 | -12.2% | 8.98 | 9.13 |
| handoff | 6.099 | 5.633 | −7.6% | 7.595 | 7.160 | -5.7% | 8.03 | 8.09 |
| rendezvous1 | 10.629 | 10.976 | +3.3% | 12.343 | 12.660 | +2.6% (close) | 8.32 | 8.40 |
| rendezvous2 | 7.528 | 7.641 | +1.5% | 9.155 | 9.182 | +0.3% (close) | 8.37 | 8.45 |
| single2 | 10.131 | 10.130 | 0.0% | 11.806 | 11.854 | +0.4% (close) | 8.39 | 8.44 |
| buffered2 | 17.311 | 15.484 | −10.6% | 18.957 | 17.198 | -9.3% | 8.37 | 8.45 |
<!-- end controls/buffer_contention.csv -->

### Channel storage over 101 runs

The [longer runs](../bench/lang/controls/buffer_rechecks.csv) use 101 pairs.
They repeat the independent tests at all six worker limits. The scheduler
now separates the data for each stack slot on Apple silicon. This limits
cache sharing between workers when they switch tasks. The limit of 256
stack slots per run bounds the extra memory.

<!-- controls/buffer_rechecks.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-1 | 17.357 | 18.027 | +3.9% | 19.000 | 19.786 | +4.1% | 8.60 | 8.77 |
| independent-unbuffered-2 | 14.810 | 14.050 | −5.1% | 11.423 | 11.011 | -3.6% (close) | 8.70 | 8.83 |
| independent-unbuffered-4 | 19.992 | 21.146 | +5.8% | 10.985 | 11.585 | +5.5% (close) | 8.81 | 8.98 |
| independent-unbuffered-8 | 20.465 | 21.685 | +6.0% | 11.030 | 11.530 | +4.5% (close) | 8.98 | 9.13 |
| independent-unbuffered-16 | 23.475 | 25.053 | +6.7% | 11.757 | 12.252 | +4.2% (close) | 9.22 | 9.34 |
| independent-unbuffered-28 | 27.878 | 28.724 | +3.0% | 11.711 | 12.158 | +3.8% (close) | 9.55 | 9.70 |
| independent-buffered-1 | 14.851 | 13.384 | −9.9% | 16.468 | 15.018 | -8.8% | 8.63 | 8.77 |
| independent-buffered-2 | 16.766 | 14.723 | −12.2% | 12.103 | 11.132 | -8.0% (close) | 8.75 | 8.83 |
| independent-buffered-4 | 19.851 | 19.671 | −0.9% | 10.450 | 10.857 | +3.9% (close) | 8.85 | 8.98 |
| independent-buffered-8 | 19.360 | 19.454 | +0.5% | 10.191 | 10.751 | +5.5% (close) | 9.01 | 9.13 |
| independent-buffered-16 | 22.376 | 22.657 | +1.3% | 10.652 | 11.130 | +4.5% (close) | 9.27 | 9.34 |
| independent-buffered-28 | 29.223 | 30.459 | +4.2% | 11.003 | 11.781 | +7.1% (close) | 9.60 | 9.70 |
<!-- end controls/buffer_rechecks.csv -->

### Worker scans

The earlier core tests used 21 pairs of fresh processes.
The baseline already has [channel backoff](#shared-channel-backoff).
The newer ARM64 runner can return constants before it builds a stack frame.
It uses multiplication and shifts for signed remainders with suitable
constant divisors. Large JSON inputs can share repeated short decimals.
The [earlier builds](../bench/lang/README.md#worker-scans)
and [raw samples](../bench/lang/controls/native_core.csv) are separate
from the cross-language comparison.

<!-- controls/native_core.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| fib | 13.502 | 13.369 | −1.0% | 14.995 | 15.064 | 8.04 | 7.83 |
| loop | 5.102 | 5.056 | −0.9% | 6.547 | 6.765 | 8.31 | 8.08 |
| sieve | 15.253 | 15.281 | +0.2% | 17.025 | 17.016 | 13.65 | 13.34 |
| wordfreq | 46.035 | 46.229 | +0.4% | 48.044 | 48.270 | 24.94 | 24.64 |
| sort | 13.159 | 12.279 | −6.7% | 15.004 | 14.170 | 25.64 | 25.40 |
| json | 89.082 | 86.281 | −3.1% | 91.494 | 88.790 | 64.13 | 61.44 |
| strings | 44.600 | 44.458 | −0.3% | 46.585 | 46.796 | 34.39 | 34.55 |
| trees | 73.254 | 68.699 | −6.2% | 75.191 | 70.792 | 8.54 | 8.27 |
| nbody | 18.469 | 18.518 | +0.3% | 20.385 | 20.306 | 8.93 | 8.72 |
| records | 23.695 | 23.665 | −0.1% | 25.709 | 25.743 | 40.32 | 41.01 |
<!-- end controls/native_core.csv -->

### Channel rechecks

An [intermediate build](../bench/lang/controls/before_short_spin.csv)
took 9.4% longer on 16 workers and 11.5% longer on 28 workers.
Each idle worker could scan every queue 1,024 times before sleeping.
We reduced this limit to 64 and repeated the three tests.
The table compares the same two builds as the
[worker scan tests](#worker-scans). Each row uses 101 pairs of
fresh processes. The last number in each name is the worker limit.
Each test uses four channels. The unbuffered test sends 40,000 messages.
The buffered tests send 400,000 messages with 64 slots per channel.
See the [samples](../bench/lang/controls/channel_rechecks.csv).

<!-- controls/channel_rechecks.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-16 | 26.980 | 23.572 | −12.6% | 12.937 | 12.096 | 9.47 | 9.19 |
| independent-buffered-1 | 14.883 | 14.851 | −0.2% | 16.525 | 16.564 | 8.90 | 8.60 |
| independent-buffered-28 | 31.022 | 28.347 | −8.6% | 12.349 | 11.633 | 9.88 | 9.58 |
<!-- end controls/channel_rechecks.csv -->

### Shared channel backoff

Four senders and four receivers share a channel with 64 slots. The last
digit gives the worker limit. We repeated these two tests because the
[previous build](#buffered-channels-and-step-counting) had higher median
times on both. The table shows medians from 41 pairs of fresh processes.

<!-- controls/backoff_shared.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| shared-buffered-2 | 59.367 | 27.875 | −53.0% | 37.444 | 23.055 | 8.86 | 8.99 |
| shared-buffered-4 | 112.320 | 27.720 | −75.3% | 44.493 | 21.664 | 9.01 | 9.09 |
<!-- end controls/backoff_shared.csv -->

When two senders or two receivers have queued together, a worker that
finds the channel lock busy can give the current worker time to finish
more transfers. On Unix the worker requests one pause of 64 microseconds
before it tries again. The OS can take longer to resume the worker.
This can delay an individual transfer. A free lock needs no pause.
The hint expires after 32 consecutive waits without another waiter on
the same side. Timed receives, select arms, close, recording and replay
skip the pause.

The next table uses 21 pairs for each of the [channel contention](#channel-contention)
workloads. Each pair includes compilation. The runner randomizes the order
and checks every result. Both tables use the builds in the
[earlier scaling run](../bench/lang/scaling/backoff.csv).

<!-- controls/backoff.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-2 | 15.487 | 15.109 | −2.4% | 12.425 | 12.322 | 8.85 | 8.96 |
| independent-unbuffered-8 | 23.056 | 25.241 | +9.5% | 12.291 | 13.816 | 9.14 | 9.24 |
| independent-buffered-2 | 17.720 | 17.421 | −1.7% | 13.192 | 12.947 | 8.85 | 8.96 |
| independent-buffered-8 | 23.615 | 23.236 | −1.6% | 12.222 | 12.945 | 9.16 | 9.29 |
| shared-unbuffered-2 | 31.041 | 13.752 | −55.7% | 22.254 | 14.516 | 8.88 | 8.98 |
| shared-unbuffered-8 | 280.380 | 42.842 | −84.7% | 52.157 | 23.691 | 9.14 | 9.29 |
| shared-buffered-2 | 37.920 | 26.816 | −29.3% | 36.310 | 22.567 | 8.90 | 8.99 |
| shared-buffered-8 | 231.884 | 43.919 | −81.1% | 55.084 | 28.635 | 9.14 | 9.27 |
| handoff | 6.682 | 6.655 | −0.4% | 8.374 | 8.459 | 8.18 | 8.27 |
| rendezvous1 | 11.007 | 11.117 | +1.0% | 12.775 | 12.964 | 8.44 | 8.57 |
| rendezvous2 | 7.824 | 7.796 | −0.4% | 9.742 | 9.638 | 8.47 | 8.59 |
| single2 | 10.471 | 10.434 | −0.4% | 12.289 | 12.552 | 8.50 | 8.62 |
| buffered2 | 17.662 | 17.950 | +1.6% | 19.547 | 19.805 | 8.50 | 8.63 |
<!-- end controls/backoff.csv -->

At eight workers, the shared channel took 54.6% less elapsed time without
a buffer and 48.0% less with a buffer. The independent pairs took 12.4%
and 5.9% more time respectively. The middle 50% of the elapsed times
overlap for each independent test. They do not overlap for the shared
tests at two or eight workers.

See the [commands](../bench/lang/README.md#shared-channel-backoff),
[shared channel samples](../bench/lang/controls/backoff_shared.csv)
and [all workloads](../bench/lang/controls/backoff.csv).

### Buffered channels and step counting

These tests use the two builds in the [earlier scaling run](../bench/lang/scaling/buffered.csv).
Each row shows the median of 21 pairs of fresh processes after one warmup
pair. The runner randomizes the order and checks every answer. Both builds
include compilation in the elapsed time.

The last digit gives the worker limit. `rendezvous` sends 20,000 messages
without a buffer. `single` sends 50,000 messages through one slot.
`buffered` sends 500,000 messages through 64 slots. Compare the builds
within each row. The message counts differ across tests.

<!-- controls/refills.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| handoff | 6.492 | 6.336 | −2.4% | 7.997 | 7.984 | 8.27 | 8.18 |
| rendezvous1 | 11.024 | 10.931 | −0.8% | 12.915 | 12.733 | 8.59 | 8.44 |
| rendezvous2 | 7.644 | 7.693 | +0.6% | 9.547 | 9.470 | 8.65 | 8.47 |
| single1 | 20.118 | 20.082 | −0.2% | 22.037 | 22.125 | 8.59 | 8.40 |
| single2 | 18.148 | 10.105 | −44.3% | 20.053 | 11.940 | 8.63 | 8.49 |
| buffered1 | 16.913 | 17.052 | +0.8% | 18.663 | 18.804 | 8.59 | 8.44 |
| buffered2 | 16.852 | 16.953 | +0.6% | 18.767 | 18.677 | 8.65 | 8.50 |
| records | 23.766 | 24.009 | +1.0% | 26.358 | 26.580 | 41.29 | 41.30 |
| trees | 73.101 | 73.737 | +0.9% | 74.962 | 75.737 | 8.50 | 8.40 |
<!-- end controls/refills.csv -->

With two workers, the one-slot test took 40.5% less elapsed time. The
same test on one worker changed by less than 1%.

We repeated the two shared buffered cases that took longer in the nine
rounds of that earlier run. Four senders and four receivers
share one channel with 64 slots. The last digit gives the worker limit.
The table shows medians for 41 more pairs. Both medians increased again.
The middle 50% of elapsed times for the two builds overlap in each case.

<!-- controls/shared.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| shared-buffered-2 | 37.561 | 40.237 | +7.1% | 26.629 | 28.765 | 9.01 | 8.86 |
| shared-buffered-4 | 98.582 | 103.764 | +5.3% | 39.837 | 42.417 | 9.14 | 9.01 |
<!-- end controls/shared.csv -->

See the [builds and command](../bench/lang/README.md#buffered-channels-and-step-counting),
[transfer samples](../bench/lang/controls/refills.csv) and [shared channel samples](../bench/lang/controls/shared.csv).

### Channel contention

Four producers send integers to four consumers. In the independent tests,
each pair has its own channel. In the shared tests, all eight tasks use one
channel. The last number is the worker limit. The unbuffered tests send
40,000 messages in total. The buffered tests send 400,000 messages through
channels with 64 slots. The last five rows repeat the smaller tests from
[Channel transfers and record updates](#channel-transfers-and-record-updates).

The baseline is the second build in that comparison. The new build tracks
waiting tasks separately for each worker. A worker can now register a wait
while another worker registers a different wait. Cancellation checks all
workers before it wakes the tasks in the cancelled group. If a channel
becomes ready while a task suspends, a worker can retry the operation
directly. The scheduler limits direct retries and handoffs to 32 per turn.

Both builds ran on the same Apple M3 Ultra with macOS. Each row shows the
median of 21 pairs of fresh processes after one warmup pair. The runner
randomizes the order within each pair. Each process compiles the program
and runs it with `rift run --native typed`. The runner checks each sum.

<!-- controls/contention.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| independent-unbuffered-2 | 39.510 | 26.059 | −34.0% | 27.511 | 16.841 | 8.86 | 8.77 |
| independent-unbuffered-8 | 166.059 | 150.799 | −9.2% | 52.435 | 33.604 | 9.14 | 9.04 |
| independent-buffered-2 | 17.116 | 17.254 | +0.8% | 12.584 | 12.341 | 8.81 | 8.77 |
| independent-buffered-8 | 34.211 | 25.354 | −25.9% | 14.848 | 12.436 | 9.16 | 9.06 |
| shared-unbuffered-2 | 54.076 | 61.493 | +13.7% | 36.675 | 39.790 | 8.90 | 8.83 |
| shared-unbuffered-8 | 751.465 | 458.229 | −39.0% | 144.991 | 96.061 | 9.13 | 9.04 |
| shared-buffered-2 | 95.221 | 91.314 | −4.1% | 53.163 | 51.585 | 8.86 | 8.77 |
| shared-buffered-8 | 356.910 | 266.919 | −25.2% | 74.806 | 59.171 | 9.16 | 9.08 |
| handoff | 5.925 | 5.979 | +0.9% | 7.367 | 7.475 | 8.21 | 8.16 |
| rendezvous1 | 10.611 | 10.045 | −5.3% | 12.111 | 11.558 | 8.50 | 8.42 |
| rendezvous2 | 16.282 | 16.102 | −1.1% | 12.522 | 12.479 | 8.55 | 8.45 |
| single2 | 19.229 | 17.771 | −7.6% | 20.846 | 19.415 | 8.54 | 8.49 |
| buffered2 | 16.928 | 16.799 | −0.8% | 18.600 | 18.422 | 8.59 | 8.50 |
<!-- end controls/contention.csv -->

The shared unbuffered test took less time with two workers than with
eight in both builds. The change reduced elapsed time with eight workers
and increased it with two. More workers can spend more time waiting for
access to the same channel.

See the [instructions](../bench/lang/README.md#channel-contention),
[runner](../bench/lang/contention.py) and [samples](../bench/lang/controls/contention.csv).

### Channel transfers and record updates

We compared two local release builds of `rift run --native typed` on the same
Apple M3 Ultra with macOS. The baseline includes the storage changes in
[Temporary values and channels](#temporary-values-and-channels). The new
build also schedules a waiting sender on the current worker when possible.
It skips an integer remainder when a record field stays below its divisor
throughout a counted loop. Both builds use the same Rift programs.

The table shows medians from 21 pairs of fresh processes after one warmup
pair. Each process compiles and runs its program. The runner randomizes the
order within each pair. It checks the sum of the received integers in each run.

<!-- controls/transfers.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| handoff | 5.928 | 5.860 | −1.1% | 7.246 | 7.300 | 8.08 | 8.22 |
| rendezvous1 | 10.609 | 10.502 | −1.0% | 12.014 | 12.011 | 8.31 | 8.49 |
| rendezvous2 | 20.878 | 15.342 | −26.5% | 14.294 | 12.271 | 8.37 | 8.57 |
| single1 | 21.156 | 20.569 | −2.8% | 22.536 | 22.091 | 8.29 | 8.52 |
| single2 | 19.970 | 19.369 | −3.0% | 21.694 | 21.041 | 8.39 | 8.52 |
| buffered1 | 18.231 | 16.810 | −7.8% | 19.713 | 18.364 | 8.29 | 8.49 |
| buffered2 | 18.283 | 16.821 | −8.0% | 19.754 | 18.426 | 8.37 | 8.57 |
| records | 24.017 | 22.788 | −5.1% | 26.116 | 24.763 | 40.17 | 40.39 |
| trees | 72.029 | 72.614 | +0.8% | 73.711 | 74.301 | 8.31 | 8.42 |
<!-- end controls/transfers.csv -->

The number at the end of each test name is the worker limit. Each test runs
one producer and one consumer. `rendezvous` sends 20,000 integers without a
buffer. `single` sends 50,000 through a channel with one slot. `buffered`
sends 500,000 through a channel with 64 slots. Compare each row with its
own baseline. The number of messages varies between tests.

`handoff` sends and receives 100,000 messages in one task. The `records`
and `trees` programs come from the core suite. The record loop starts at zero.
Each of its one million updates adds at most 999. The total cannot reach
the divisor of 1,000,000,007. The compiler keeps the original addition and
its overflow check. The [benchmark instructions](../bench/lang/README.md#channel-transfers-and-record-updates)
include the [runner](../bench/lang/transfers.py) and [samples](../bench/lang/controls/transfers.csv).

### Temporary values and channels

We compared `rift run --native typed` at `80185ab` with the build that adds
these controls. The machine was an Apple M3 Ultra with macOS. The table shows
medians from 21 pairs of fresh processes after one warmup pair. The runner
randomizes the order within each pair. It checks every answer.

<!-- controls/allocations.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| access | 8.646 | 8.332 | −3.6% | 8.111 | 7.972 | 13.11 | 13.17 |
| transient | 32.230 | 15.339 | −52.4% | 33.397 | 16.590 | 8.14 | 8.08 |
| wrapped | 27.113 | 13.001 | −52.0% | 28.241 | 14.210 | 8.14 | 8.03 |
| idle_channels | 10.530 | 4.866 | −53.8% | 11.991 | 6.099 | 68.70 | 17.10 |
| handoff | 5.081 | 5.060 | −0.4% | 6.197 | 6.188 | 8.11 | 8.03 |
| spawns | 20.040 | 19.379 | −3.3% | 13.450 | 13.289 | 8.98 | 8.88 |
| trees | 74.899 | 66.285 | −11.5% | 76.173 | 67.513 | 8.29 | 8.26 |
| records | 22.177 | 21.993 | −0.8% | 23.766 | 23.407 | 40.08 | 40.09 |
| json | 79.627 | 78.939 | −0.9% | 81.235 | 80.579 | 63.83 | 63.85 |
<!-- end controls/allocations.csv -->

`access` compiles 256 small functions and calls each once. The compiler
skips loop analysis on list operations in functions without loops.
`transient` builds one million temporary records. `wrapped` returns one
million optional integers. The runtime can reuse the storage of a discarded
value after it releases the fields. These tests measure CPU time and peak
memory. They do not count allocations.

`idle_channels` creates 50,000 channels with capacity 64 and uses one.
`handoff` sends and receives 100,000 messages on one thread through one
channel with capacity 1. `spawns` starts and waits for 50,000 small tasks.
The last three programs come from the core suite. The tree workload builds
many identical leaves. The records workload mostly updates existing values.

See the [runner](../bench/lang/allocations.py) and
[samples](../bench/lang/controls/allocations.csv). Run the comparison with
`python3 -B bench/lang/allocations.py --baseline PATH_TO_OLD_RIFT --output /tmp/allocations.csv`.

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

### JSON containers in the native runner

We compared `rift run` at `281bd28` and `b4bdde5` on an Apple M3 Ultra
with macOS 26.4.1. Median CPU time fell 47.8% for repeated arrays and
57.5% for repeated objects. The event stream used 26.6% less CPU time.
The core JSON program used 8.9% less. Distinct numeric arrays took
1.7% more CPU time and long lines took 1.6% more. The middle 50% of
the samples overlapped in both cases.

<!-- controls/containers.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| labels | 13.999 | 7.311 | −47.8% | 16.075 | 9.221 | 20.30 | 12.29 |
| status | 24.830 | 10.546 | −57.5% | 27.176 | 12.579 | 30.82 | 13.09 |
| numbers | 16.571 | 16.855 | +1.7% | 18.840 | 19.255 | 23.17 | 23.28 |
| objects | 19.970 | 19.823 | −0.7% | 22.128 | 22.325 | 31.59 | 31.65 |
| strings | 24.338 | 24.333 | 0.0% | 26.764 | 26.843 | 40.14 | 40.22 |
| events | 28.122 | 20.634 | −26.6% | 30.446 | 22.891 | 12.85 | 12.81 |
| tiny | 15.268 | 15.341 | +0.5% | 17.318 | 17.574 | 9.29 | 9.27 |
| unique | 23.943 | 23.935 | 0.0% | 26.144 | 26.214 | 11.81 | 11.81 |
| escaped | 29.623 | 28.913 | −2.4% | 32.041 | 31.483 | 15.16 | 15.19 |
| long | 51.527 | 52.348 | +1.6% | 54.486 | 55.104 | 29.36 | 29.39 |
| many | 57.057 | 56.939 | −0.2% | 59.655 | 59.548 | 16.78 | 16.79 |
| nested | 33.023 | 17.490 | −47.0% | 35.501 | 19.896 | 12.65 | 12.62 |
| json | 98.303 | 89.598 | −8.9% | 101.527 | 92.519 | 73.48 | 63.85 |
<!-- end controls/containers.csv -->

Rift can reuse a complete nested array or object after a byte-for-byte
match at the same depth. It stores at most 16 values, each from at most
64 input bytes. It stops searching a group after 256 consecutive misses.
A document of at least 4 KiB gets its own table. The native runner can
share one table across documents of up to 256 bytes in a run. The reader
also uses the first marked byte of an eight-byte block to find quotes,
backslashes and control characters.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#json-containers-in-the-native-runner),
[runner](../bench/lang/containers.py) and [samples](../bench/lang/controls/containers.csv).

### TOML scans in the native runner

We compared `rift run` at `78a3a6e` and `8e6af65` on an Apple M3 Ultra
with macOS 26.4.1. Parsing and printing 32,768 integers used 17.9%
less CPU time. An array of values at the signed limits used 18.0% less.
Reading 32,768 comment lines used 9.9% less. The middle 50% of the CPU
samples overlapped for quoted strings, multiline text, the small file
and nested tables.

<!-- controls/toml_scans.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| comment | 15.787 | 14.585 | −7.6% | 17.728 | 16.628 | 22.04 | 22.04 |
| space | 15.822 | 14.804 | −6.4% | 17.853 | 16.844 | 22.10 | 22.09 |
| lines | 14.754 | 13.292 | −9.9% | 16.560 | 15.200 | 17.86 | 18.09 |
| strings | 16.130 | 15.565 | −3.5% | 18.083 | 17.668 | 16.29 | 16.17 |
| literal | 15.288 | 14.706 | −3.8% | 17.281 | 16.648 | 20.07 | 20.09 |
| multiline | 15.335 | 15.252 | −0.5% | 17.314 | 17.275 | 19.33 | 19.33 |
| numbers | 34.561 | 28.361 | −17.9% | 36.627 | 30.439 | 17.83 | 17.51 |
| limits | 21.470 | 17.614 | −18.0% | 23.348 | 19.518 | 15.17 | 15.14 |
| tiny | 12.377 | 12.094 | −2.3% | 14.228 | 13.907 | 13.29 | 13.29 |
| flat4096 | 18.226 | 17.246 | −5.4% | 20.295 | 19.156 | 14.19 | 14.22 |
| inline | 16.646 | 16.043 | −3.6% | 18.535 | 17.932 | 14.37 | 14.47 |
| nested | 23.269 | 23.008 | −1.1% | 25.246 | 25.037 | 14.96 | 15.02 |
<!-- end controls/toml_scans.csv -->

Rift scans characters with a local position and updates the parser
when the scan ends. It reads decimal integers directly from the input
and checks both signed limits. It rejects bare carriage returns and
forbidden control characters in comments.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#toml-scans-in-the-native-runner),
[runner](../bench/lang/toml.py) and [samples](../bench/lang/controls/toml_scans.csv).

### Decimal output in the native runner

We compared `rift run` at `eab972e` and `b036c85` on an Apple M3 Ultra
with macOS 26.4.1. Printing 200,000 prices in cents used 40.6% less
CPU time. Printing eighths to two decimal places used 65.8% less.
Writing cents as a JSON array used 30.0% less. The changes were smaller
for sevenths and the core JSON program. The middle 50% of the CPU
samples overlapped for n-body and strings.

<!-- controls/decimals.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| whole | 20.039 | 13.505 | −32.6% | 22.230 | 15.714 | 20.86 | 19.79 |
| cents | 23.130 | 13.741 | −40.6% | 25.464 | 16.022 | 20.63 | 19.56 |
| four | 22.844 | 13.551 | −40.7% | 25.122 | 15.797 | 19.66 | 19.60 |
| sevenths | 24.369 | 23.631 | −3.0% | 26.520 | 25.896 | 25.43 | 25.41 |
| fixed | 39.933 | 13.669 | −65.8% | 42.330 | 15.931 | 19.87 | 19.84 |
| round | 24.466 | 14.203 | −41.9% | 26.862 | 16.504 | 19.43 | 19.37 |
| array | 21.166 | 14.810 | −30.0% | 23.607 | 17.089 | 11.35 | 11.34 |
| precise | 23.278 | 22.396 | −3.8% | 25.710 | 24.897 | 16.65 | 16.63 |
| json | 100.366 | 97.744 | −2.6% | 103.480 | 100.975 | 73.47 | 73.52 |
| nbody | 18.902 | 18.728 | −0.9% | 20.923 | 20.874 | 8.65 | 8.57 |
| strings | 44.878 | 44.713 | −0.4% | 47.670 | 47.444 | 34.57 | 34.05 |
<!-- end controls/decimals.csv -->

Rift writes a short decimal directly when it can use up to four
decimal places and read back the same value. It keeps the sign of
`-0.0`. For fixed output, Rift rounds exact ties to the even digit
and removes the sign of a rounded zero. Other cases use the standard
formatter. JSON still writes non-finite values as `null`.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#decimal-output-in-the-native-runner),
[runner](../bench/lang/decimals.py) and [samples](../bench/lang/controls/decimals.csv).

### File reads in the native runner

We compared `rift run` at `0ed3f1e` and `cc14fba` on an Apple M3 Ultra
with macOS 26.4.1. A 32 MiB binary read used 25.4% less CPU time.
Peak memory fell from 74.84 MB to 41.40 MB. The middle 50% of
the CPU samples overlapped for the 4 KiB file, the station data,
the image and the run-length encoding.

<!-- controls/file_reads.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| small | 3.641 | 3.633 | −0.2% | 5.001 | 5.040 | 7.68 | 7.78 |
| ascii | 12.652 | 9.552 | −24.5% | 15.319 | 11.674 | 74.86 | 41.40 |
| unicode | 31.037 | 29.060 | −6.4% | 33.389 | 31.169 | 74.87 | 41.40 |
| binary | 10.480 | 7.814 | −25.4% | 12.230 | 9.757 | 74.84 | 41.40 |
| events | 29.100 | 28.441 | −2.3% | 30.936 | 30.257 | 17.10 | 12.93 |
| stationsWide | 151.005 | 152.061 | +0.7% | 152.648 | 153.850 | 16.35 | 13.21 |
| image | 9.276 | 9.166 | −1.2% | 10.822 | 10.739 | 10.45 | 9.47 |
| rle | 16.253 | 15.933 | −2.0% | 18.160 | 17.834 | 21.81 | 17.73 |
<!-- end controls/file_reads.csv -->

Rift now reads into the memory that holds the final text or byte
sequence. It uses the reported file size as a hint. It handles
short reads and checks for more data before it returns. The text
reader checks the complete input for valid UTF-8. The operating
system can cache the files between runs.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#file-reads-in-the-native-runner),
[runner](../bench/lang/file_reads.py) and [samples](../bench/lang/controls/file_reads.csv).

### Unicode positions in the native runner

We compared `rift run` at `cc14fba` and `ecb0e46` on an Apple M3 Ultra
with macOS 26.4.1. A forward walk through 16,384 mixed Unicode
characters took 4.906 ms of CPU time, down from 317.892 ms.
The middle 50% of the CPU samples overlapped for the smallest
input and the 32,768-character ASCII input.

<!-- controls/indices.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| small | 3.845 | 3.857 | +0.3% | 5.187 | 5.248 | 8.60 | 8.62 |
| ascii | 4.716 | 4.653 | −1.3% | 6.227 | 6.078 | 8.60 | 8.57 |
| asciiLarge | 28.062 | 26.374 | −6.0% | 30.003 | 28.267 | 9.70 | 9.63 |
| asciiBack | 28.867 | 27.637 | −4.3% | 30.609 | 29.357 | 9.70 | 9.63 |
| forward | 317.892 | 4.906 | −98.5% | 320.175 | 6.529 | 8.60 | 8.63 |
| reverse | 340.260 | 4.931 | −98.6% | 342.163 | 6.523 | 8.60 | 8.63 |
| random | 294.401 | 6.037 | −97.9% | 296.341 | 7.676 | 8.62 | 8.62 |
| find | 82.743 | 4.583 | −94.5% | 84.632 | 6.205 | 8.63 | 8.67 |
| sparse | 104.956 | 4.771 | −95.5% | 106.818 | 6.323 | 8.63 | 8.67 |
<!-- end controls/indices.csv -->

The runner remembers the last character and byte positions in
frequently used text. It can walk in either direction. Repeated
long jumps can build an index with one byte offset for every 128
characters. The runner skips ASCII text. Each native context can
retain two texts of 128 bytes to 8 MiB each and up to 513 KiB of
index entries. Texts outside this range still use the original scan.

The test includes repeated length checks and one-character slices.
It does not measure a single slice of a new string.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#unicode-positions-in-the-native-runner),
[runner](../bench/lang/indices.py) and [samples](../bench/lang/controls/indices.csv).

### Calendar dates in the native runner

We compared `rift run` at `ecb0e46` and `10a267f` on an Apple M3 Ultra
with macOS 26.4.1. The middle 50% of the CPU samples overlapped
for all five programs. The change corrects calendar conversions at
the limits of a signed 64-bit day count.

<!-- controls/calendar.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| utc | 35.071 | 35.376 | +0.9% | 37.170 | 37.146 | 22.09 | 22.05 |
| offsets | 38.114 | 38.105 | 0.0% | 39.971 | 40.055 | 22.82 | 22.79 |
| reject | 23.584 | 23.847 | +1.1% | 25.606 | 25.673 | 22.77 | 22.76 |
| dates | 28.644 | 28.397 | −0.9% | 30.596 | 30.313 | 19.78 | 19.74 |
| strings | 44.855 | 44.863 | 0.0% | 47.020 | 47.022 | 34.62 | 34.67 |
<!-- end controls/calendar.csv -->

The previous calculation could overflow before it subtracted the
offset to 1970. The new calculation shifts the starting year before
multiplication. It counts from the nearest limit in the first and
last partial 400-year periods. The checker proved all 237 stop sites
in `std_time`. All 54 examples passed.

A separate check covered 159,625 dates, including every day in a
400-year cycle. The three Rift modes, a C executable and WebAssembly
agreed with the reference calculations.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#calendar-dates-in-the-native-runner),
[runner](../bench/lang/timestamps.py) and [samples](../bench/lang/controls/calendar.csv).

### Byte searches in the native runner

We compared `rift run` at `10a267f` and `93d2600` on an Apple M3 Ultra
with macOS 26.4.1. Finding CRLF line endings used 70.8% less
CPU time. Grouping a million temperatures by station used 19.0% less.
Word counting used 14.0% less. The repeated input that required the
full prefix search took 1.6% more. Its middle 50% ranges overlapped.

<!-- controls/delimiters.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| byte | 13.518 | 8.796 | −34.9% | 15.316 | 10.541 | 25.31 | 25.30 |
| pair | 33.319 | 9.730 | −70.8% | 35.179 | 11.685 | 25.33 | 25.33 |
| short | 18.379 | 14.724 | −19.9% | 20.059 | 16.493 | 10.26 | 10.24 |
| absent | 23.425 | 7.186 | −69.3% | 25.606 | 9.140 | 42.16 | 25.31 |
| fields | 12.418 | 10.528 | −15.2% | 14.351 | 12.040 | 20.43 | 20.37 |
| partial | 14.340 | 11.140 | −22.3% | 16.220 | 13.024 | 20.84 | 20.81 |
| fallback | 9.269 | 9.421 | +1.6% | 11.034 | 11.185 | 16.97 | 12.70 |
| repeat | 9.250 | 4.960 | −46.4% | 10.984 | 6.716 | 16.99 | 12.73 |
| stationsWide | 155.564 | 126.066 | −19.0% | 157.776 | 128.309 | 14.78 | 14.73 |
| wordfreq | 53.978 | 46.431 | −14.0% | 56.280 | 48.554 | 24.77 | 24.71 |
| rows | 8.881 | 7.052 | −20.6% | 10.638 | 8.926 | 10.01 | 9.95 |
| longRows | 30.574 | 28.073 | −8.2% | 32.562 | 30.454 | 38.94 | 38.88 |
<!-- end controls/delimiters.csv -->

The byte search checks eight bytes at a time. For a longer pattern
it looks for a possible last byte first. A partial match can use
the Knuth-Morris-Pratt algorithm to continue the search. A split
builds at most one prefix table. If there is no match, the part
shares the original input until a write. Text loops can use the
same byte scan for an ASCII separator.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#byte-searches-in-the-native-runner),
[runner](../bench/lang/delimiters.py) and [samples](../bench/lang/controls/delimiters.csv).

### List literals in the native runner

We compared `rift run` at `93d2600` and `9436409` on an Apple M3 Ultra
with macOS 26.4.1. Creating one million short lists used 26.3%
to 36.7% less CPU time. The middle 50% ranges overlapped on JSON,
n-body and records.

<!-- controls/literals.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| numbers | 52.883 | 33.477 | −36.7% | 54.725 | 35.471 | 8.57 | 8.44 |
| flags | 57.322 | 38.908 | −32.1% | 59.193 | 40.673 | 8.52 | 8.42 |
| floats | 55.361 | 38.689 | −30.1% | 57.199 | 40.321 | 8.52 | 8.45 |
| texts | 68.202 | 50.259 | −26.3% | 69.886 | 52.127 | 8.54 | 8.44 |
| json | 100.970 | 100.245 | −0.7% | 103.454 | 102.828 | 73.60 | 73.48 |
| nbody | 18.377 | 18.604 | +1.2% | 20.108 | 20.233 | 8.65 | 8.67 |
| records | 24.411 | 24.314 | −0.4% | 26.731 | 26.572 | 41.09 | 41.16 |
<!-- end controls/literals.csv -->

The native runner and typed interpreter now move the elements
directly into the list. The bytecode interpreter already did this.
The allocation test counted one allocation per list for integers
and text in all three modes.

Each cell shows a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked each output.
See the [method](../bench/lang/README.md#list-literals-in-the-native-runner),
[runner](../bench/lang/lists.py) and [samples](../bench/lang/controls/literals.csv).

### TOML in the native runner

We compared `rift run` at `05850b2` and `c124de1` on an Apple M3 Ultra
with macOS 26.4.1. A document with 4,096 keys at the root used 80.2%
less CPU time. Peak memory fell from 15.55 MB to 14.01 MB. A single
setting used 1.6% more CPU time. The middle 50% of CPU samples
overlapped for the two smallest inputs.

<!-- controls/toml.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| tiny | 11.938 | 12.130 | +1.6% | 13.466 | 13.704 | 13.24 | 13.14 |
| flat256 | 12.777 | 12.579 | −1.5% | 14.351 | 14.302 | 13.29 | 13.14 |
| flat1024 | 18.710 | 13.763 | −26.4% | 20.371 | 15.412 | 13.71 | 13.27 |
| flat4096 | 90.931 | 18.019 | −80.2% | 92.879 | 19.777 | 15.55 | 14.01 |
| section | 19.155 | 14.252 | −25.6% | 20.854 | 15.849 | 13.86 | 13.30 |
| dotted | 19.899 | 14.700 | −26.1% | 21.504 | 16.390 | 13.89 | 13.34 |
| headers | 25.012 | 15.544 | −37.9% | 26.601 | 17.173 | 14.52 | 13.93 |
| array | 20.512 | 15.720 | −23.4% | 22.051 | 17.400 | 14.25 | 13.86 |
| inline | 22.303 | 16.112 | −27.8% | 23.938 | 17.763 | 14.68 | 14.20 |
| nested | 32.842 | 22.912 | −30.2% | 34.571 | 24.737 | 15.37 | 14.84 |
<!-- end controls/toml.csv -->

The parser kept a reference to the old table during each update.
That forced a copy of every previous key. Each step now takes
ownership of the document and returns the new state. A nested
update releases the parent table's reference to the child before
editing it. The key keeps its original position.

Each value is a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair. Each run includes
startup, compilation, file input, parsing and JSON output.
The runner checked the full output against Python's TOML parser.
These samples do not affect the language rankings. See the
[method](../bench/lang/README.md#toml-in-the-native-runner),
[runner](../bench/lang/toml.py) and [samples](../bench/lang/controls/toml.csv).

### Loading built-in functions at startup

A standalone `rift run` can load a subset of the prelude, the definitions
that Rift makes available without an import. We compared two local release
builds on an Apple M3 Ultra with macOS 26.4.1. Both used the typed JIT.
The first build loaded the complete prelude. The second selected functions
from the program and its dependencies.

<!-- controls/run_prelude.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| greet | 3.897 | 3.355 | −13.9% | 5.468 | 4.892 | -10.5% | 8.01 | 6.68 |
| paths | 4.752 | 4.383 | −7.8% | 6.457 | 6.019 | -6.8% (close) | 9.42 | 8.49 |
| timestamps | 6.304 | 5.998 | −4.9% | 8.038 | 7.752 | -3.6% (close) | 10.73 | 10.01 |
| short | 9.847 | 9.500 | −3.5% | 11.721 | 11.295 | -3.6% (close) | 12.37 | 11.50 |
| toml | 11.903 | 11.517 | −3.2% | 13.849 | 13.429 | -3.0% (close) | 13.39 | 12.57 |
| nbody | 18.683 | 18.165 | −2.8% | 20.552 | 20.126 | -2.1% (close) | 8.83 | 7.78 |
| records | 23.484 | 22.888 | −2.5% | 25.793 | 25.215 | -2.2% (close) | 41.34 | 40.26 |
<!-- end controls/run_prelude.csv -->

The greeting took 10.5% less elapsed time and used 1.33 MB less peak memory.
For the other six programs, the middle 50% of elapsed times overlapped.
The path, time, regular expression and TOML programs import standard modules.
Each row uses 61 pairs after one warmup per build. The runner randomized
the order in each pair and checked every answer.
See the [method](../bench/lang/README.md#loading-built-in-functions-at-startup),
[runner](../bench/lang/compiler.py) and [samples](../bench/lang/controls/run_prelude.csv).

### Startup of the source runner

We compared two local release builds on the same Apple M3 Ultra with macOS.
The second build skips body checks on external declarations with no expressions
or handlers. For small inputs it splits and parses each file in a single pass.
Both builds check the signatures and compile the program on each run.

<!-- controls/short_startup.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Elapsed change | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| greet | 3.574 | 3.655 | +2.3% | 5.073 | 5.268 | +3.8% (close) | 8.06 | 8.01 |
| paths | 4.292 | 4.322 | +0.7% | 5.796 | 5.848 | +0.9% (close) | 9.40 | 9.42 |
| timestamps | 6.146 | 6.172 | +0.4% | 7.819 | 7.940 | +1.6% (close) | 10.72 | 10.73 |
| short | 9.803 | 9.632 | −1.7% | 11.487 | 11.456 | -0.3% (close) | 12.32 | 12.21 |
| toml | 11.543 | 11.473 | −0.6% | 13.223 | 13.159 | -0.5% (close) | 13.22 | 13.32 |
| nbody | 18.111 | 18.217 | +0.6% | 19.851 | 20.010 | +0.8% (close) | 8.81 | 8.81 |
| records | 23.340 | 23.252 | −0.4% | 25.445 | 25.466 | +0.1% (close) | 40.35 | 40.35 |
<!-- end controls/short_startup.csv -->

The [runner](../bench/lang/compiler.py) checked the output of each program.
It used 21 pairs per program. The middle 50% of elapsed times overlapped
on every row. These [samples](../bench/lang/controls/short_startup.csv)
show no clear improvement in total command time.
The [static linking test](#rift-startup-with-static-linking) measures
prebuilt Linux executables separately.

### Compilation and short runs

We compared `rift run` at `c33ecc4` and `05850b2` on an Apple M3 Ultra
with macOS 26.4.1. The six-character regex search used 9.8% less CPU
time. A single TOML setting used 9.5% less. The middle 50% of CPU
samples overlapped for all five other programs. The greeting took
0.24 ms longer on the elapsed clock.

<!-- controls/compiler.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| greet | 3.451 | 3.495 | +1.3% | 4.761 | 5.001 | 7.80 | 7.95 |
| paths | 4.406 | 4.401 | −0.1% | 5.700 | 5.874 | 9.24 | 9.27 |
| timestamps | 6.133 | 5.895 | −3.9% | 7.599 | 7.621 | 10.58 | 10.50 |
| short | 10.463 | 9.439 | −9.8% | 11.711 | 11.011 | 12.12 | 12.11 |
| toml | 13.033 | 11.801 | −9.5% | 14.549 | 13.439 | 13.04 | 13.01 |
| nbody | 18.413 | 18.255 | −0.9% | 19.892 | 19.914 | 8.60 | 8.72 |
| records | 24.619 | 23.985 | −2.6% | 26.551 | 26.065 | 40.12 | 40.17 |
<!-- end controls/compiler.csv -->

The proof engine skips bounds that cannot improve an existing result.
Branches share unchanged facts. The compiler now starts its analysis
of live values with the reads in each block. It needs only one pass
when every jump goes forward. The typed instructions and machine
code matched the previous build across the compiler test corpus.

Each value is a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked every answer.
Each new process loaded the source, checked it, compiled it and ran it.
The last two rows use the full benchmark inputs. See the
[method](../bench/lang/README.md#compilation-and-short-runs),
[runner](../bench/lang/compiler.py) and [samples](../bench/lang/controls/compiler.csv).

### Regular expression searches in the native runner

We compared `rift run` at `a53e280` and `c814956` on an Apple M3 Ultra
with macOS 26.4.1. Searching 110,000 characters for absent digits used
94.2% less CPU time. A six-character input used 8.7% more CPU time,
an increase of 0.838 ms.

<!-- controls/regex_search.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| short | 9.657 | 10.495 | +8.7% | 11.173 | 11.947 | 11.86 | 12.04 |
| tail | 164.576 | 10.995 | −93.3% | 166.525 | 12.671 | 13.14 | 13.11 |
| absent | 188.904 | 11.010 | −94.2% | 190.760 | 12.702 | 12.76 | 12.68 |
| anchored | 129.335 | 10.640 | −91.8% | 131.102 | 12.459 | 12.89 | 12.88 |
| greedy | 253.427 | 39.928 | −84.2% | 255.683 | 41.649 | 13.76 | 13.78 |
| fields | 127.958 | 20.955 | −83.6% | 130.138 | 22.692 | 12.73 | 12.86 |
| empty | 69.365 | 20.001 | −71.2% | 71.205 | 21.684 | 13.43 | 13.65 |
| split | 91.211 | 18.795 | −79.4% | 93.263 | 20.491 | 12.57 | 12.80 |
| capture | 79.500 | 17.661 | −77.8% | 81.374 | 19.547 | 12.47 | 12.60 |
| regex | 14.357 | 14.633 | +1.9% | 16.089 | 16.321 | 11.96 | 12.09 |
<!-- end controls/regex_search.csv -->

A helper with nine arguments exceeded the native compiler's register
limit. The search now shares the program, input length and capture
count in one record. The helper and its callers can run as machine
code. The matcher saves an alternative only when a pattern branches.
It can skip input when no match is in progress and the next character
cannot start a match.

The `tail` input puts the match after 120,000 Unicode characters.
The `anchored` search fails at the start. The `greedy` pattern
consumes 110,000 characters. The other inputs cover repeated matches,
empty matches, splitting and replacement with groups. The `regex`
control uses the existing true or false test on log lines. Its CPU
samples overlap in the middle 50%.

Each value is a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked every answer.
The timings include startup, compilation and file processing. These
tests do not affect the language rankings. See the
[method](../bench/lang/README.md#regular-expression-searches-in-the-native-runner),
[runner](../bench/lang/regex_search.py) and [samples](../bench/lang/controls/regex_search.csv).

### Timestamps in the native runner

We compared `rift run` at `a098acc` and `2ffa846` on an Apple M3 Ultra
with macOS 26.4.1. Parsing 100,000 timestamps with milliseconds and
time zone offsets used 36.7% less CPU time. Peak memory increased
from 23.67 MB to 23.90 MB.

<!-- controls/timestamps.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| utc | 54.375 | 36.129 | −33.6% | 56.515 | 38.435 | 22.25 | 22.50 |
| offsets | 61.778 | 39.120 | −36.7% | 63.942 | 41.418 | 23.67 | 23.90 |
| reject | 33.340 | 23.812 | −28.6% | 35.554 | 25.778 | 23.66 | 23.84 |
| dates | 31.022 | 29.551 | −4.7% | 33.104 | 31.702 | 20.32 | 20.79 |
| strings | 45.506 | 45.189 | −0.7% | 47.858 | 47.624 | 34.65 | 34.23 |
<!-- end controls/timestamps.csv -->

The RFC 3339 parser reads two digits at a time for fields of fixed
width. It checks every digit in a fraction and keeps millisecond
precision. The `utc` input has whole seconds. The `offsets` input
uses UTC and four other offsets. The `reject` input replaces one
digit in each timestamp. The program checks the error for each row.

The `dates` test converts 100,000 Unix millisecond values to calendar
dates and back. It checks each conversion and sums the results and
weekdays. A separate regression test covers both limits of signed
64-bit time. The calendar conversion now handles the first partial
day by counting back from the next midnight.

Peak memory rose by 0.18 to 0.47 MB on the four timestamp inputs.
The middle halves of the CPU samples overlap for the `strings` control.
Each value is a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair and checked every output.
The timings include startup, compilation and file processing. These
tests do not affect the language rankings. See the
[method](../bench/lang/README.md#timestamps-in-the-native-runner),
[runner](../bench/lang/timestamps.py) and [samples](../bench/lang/controls/timestamps.csv).

### File paths in the native runner

We compared `rift run` at `9ef1da9` and `7e798b8` on an Apple M3 Ultra
with macOS 26.4.1. Reading 50,000 paths under `src/lib/` used 44.5%
less CPU time. The largest change was for 3,000 paths with 96 Unicode
directory names. CPU time fell from 338.798 ms to 17.243 ms.

<!-- controls/paths.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| files | 37.684 | 26.943 | −28.5% | 39.922 | 29.326 | 14.45 | 14.34 |
| short | 62.115 | 34.473 | −44.5% | 64.333 | 36.889 | 15.24 | 15.11 |
| deep | 62.436 | 9.159 | −85.3% | 64.559 | 11.333 | 13.25 | 13.09 |
| unicode | 338.798 | 17.243 | −94.9% | 342.275 | 19.734 | 15.79 | 15.60 |
| strings | 45.469 | 45.572 | +0.2% | 48.229 | 48.416 | 34.54 | 34.60 |
<!-- end controls/paths.csv -->

Each row of input gives a file path. The program prints its parent,
file name and extension. The runner checks all rows against Python's
`posixpath` functions. The `files` test uses 50,000 names without a
directory. The `deep` and `unicode` tests each use 3,000 paths with
96 directories. The `deep` test uses ASCII names.

Previously, the path functions searched forward for each separator.
For Unicode paths, each search counted characters from the start.
`text_find_last` searches from the end and converts the final match
to a character position once. Paths without a trailing slash also
avoid a copy. The separate `strings` control changed by 0.2%.
The middle halves of its CPU samples overlap.

Each value is a median over 21 pairs after one warmup per build.
The runner randomized the order in each pair. Timings include startup,
compilation and file processing. These tests do not affect the language
rankings. See the [method](../bench/lang/README.md#file-paths-in-the-native-runner),
[runner](../bench/lang/paths.py) and [samples](../bench/lang/controls/paths.csv).

### Reading delimited rows in the native runner

We compared `rift run` at `bfb5e96` and `6ce7853` on an Apple M3 Ultra
with macOS 26.4.1. Grouping one million temperatures by station used
16.7% less CPU time. Peak memory fell from 19.91 MB to 16.68 MB.

<!-- controls/rows.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| stations | 21.471 | 17.558 | −18.2% | 23.150 | 19.354 | 12.09 | 11.96 |
| stationsWide | 187.880 | 156.556 | −16.7% | 190.307 | 158.710 | 19.91 | 16.68 |
| events | 29.320 | 28.794 | −1.8% | 31.357 | 30.841 | 17.12 | 17.06 |
| wordfreq | 56.003 | 54.331 | −3.0% | 58.184 | 56.599 | 24.63 | 24.71 |
| json | 102.328 | 100.085 | −2.2% | 105.091 | 102.911 | 73.63 | 73.63 |
| records | 24.386 | 23.848 | −2.2% | 26.454 | 26.301 | 41.21 | 41.12 |
| strings | 45.077 | 45.128 | +0.1% | 47.435 | 47.521 | 34.57 | 34.55 |
| rows | 12.937 | 9.384 | −27.5% | 14.679 | 11.257 | 11.44 | 11.47 |
| longRows | 38.459 | 32.800 | −14.7% | 41.081 | 35.192 | 69.30 | 69.30 |
<!-- end controls/rows.csv -->

The native runner can keep the start and end of each row as byte
offsets into the file. It can read a map key and parse a number
without copying the row. If the program requests a missing second
field, the read fails at the original source location. A separator
in the next row cannot satisfy the read.

The `rows` and `longRows` programs sum the same 100,000 integers.
Each long row has an extra 288 bytes of text. The program reads the
whole file in both tests. The runner checks the sum against a formula.
For the station tests it checks a digest of every output row.
The other five programs do not use this optimization.

Each value is a median over 21 paired rounds after one warmup per build.
The runner randomized the order in each pair and checked every answer.
Each sample includes startup and compilation. These comparisons do not
affect the language rankings. See the
[method](../bench/lang/README.md#split-fields-in-the-native-runner),
[runner](../bench/lang/fields.py) and [samples](../bench/lang/controls/rows.csv).

### Range loops and list construction in the native runner

We compared `rift run` at `f879478` and `bfb5e96` on an Apple M3 Ultra
with macOS 26.4.1. A scan of four million integers used 34.3% less CPU
time. Peak memory fell from 40.53 MB to 8.54 MB. The prime sieve used
19.6% less CPU time.

<!-- controls/lists.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| scan | 10.544 | 6.923 | −34.3% | 12.189 | 8.902 | 40.53 | 8.54 |
| first | 7.160 | 4.802 | −32.9% | 9.335 | 6.697 | 40.50 | 8.54 |
| shared | 10.576 | 10.168 | −3.9% | 12.293 | 12.067 | 40.58 | 40.58 |
| flags | 11.317 | 8.469 | −25.2% | 13.212 | 10.411 | 13.70 | 12.78 |
| numbers | 8.859 | 7.393 | −16.5% | 10.992 | 9.373 | 25.69 | 24.74 |
| varying | 9.509 | 9.317 | −2.0% | 11.588 | 11.426 | 25.69 | 25.89 |
| sieve | 19.554 | 15.713 | −19.6% | 21.597 | 17.858 | 14.29 | 13.34 |
| records | 24.710 | 24.526 | −0.7% | 27.341 | 26.729 | 41.11 | 41.21 |
| loop | 5.515 | 5.497 | −0.3% | 7.215 | 7.270 | 8.03 | 8.00 |
<!-- end controls/lists.csv -->

The first three programs read the range bounds from the command line.
`scan` sums every integer. `first` returns at the first multiple of
1,024. Both can compute each integer from its index. The `shared`
control reads the first item again after the loop. It still needs the
list and uses the same peak memory in both builds.

The runner can fill a list with a repeated scalar in one allocation.
`flags` counts four million true values. `numbers` sums two million
copies of 7. The prime sieve initializes 5,000,001 flags. The `varying`
control appends a different value each time. The middle 50% CPU ranges
overlap for `shared`, `varying`, `records` and `loop`.

Each value is a median over 21 paired rounds after one warmup per build.
The runner randomized the order in each pair and checked every answer.
Each sample includes startup and compilation. These comparisons do not
affect the language rankings. See the
[method](../bench/lang/README.md#range-loops-and-list-construction-in-the-native-runner),
[runner](../bench/lang/lists.py) and [samples](../bench/lang/controls/lists.csv).

### Direct function calls in the native runner

We compared `rift run` at `5b17c27` and `f879478` on an Apple M3 Ultra
with macOS 26.4.1. The core `records` program used 27.4% less CPU time.
Its lookup function reads a table one million times. The compiler can
now call that function directly and pass a reference to the table.

<!-- controls/calls.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| local | 15.964 | 6.330 | −60.3% | 17.765 | 8.010 | 7.98 | 8.22 |
| captured | 34.523 | 8.277 | −76.0% | 36.585 | 10.265 | 20.68 | 20.04 |
| searches | 28.143 | 10.144 | −64.0% | 30.104 | 11.881 | 12.40 | 12.83 |
| escape | 14.985 | 15.004 | +0.1% | 16.774 | 16.843 | 8.01 | 8.16 |
| records | 33.529 | 24.354 | −27.4% | 35.984 | 26.781 | 40.99 | 41.06 |
<!-- end controls/calls.csv -->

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

<!-- controls/json-lines.csv -->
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
<!-- end controls/json-lines.csv -->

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

<!-- controls/fields.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| stations | 34.811 | 22.146 | −36.4% | 36.406 | 23.720 | 17.32 | 11.93 |
| stationsWide | 320.391 | 181.751 | −43.3% | 322.201 | 183.659 | 18.58 | 13.25 |
| events | 35.575 | 35.049 | −1.5% | 37.492 | 36.946 | 22.22 | 17.04 |
| wordfreq | 63.095 | 54.401 | −13.8% | 65.251 | 56.483 | 40.63 | 24.69 |
| json | 106.524 | 106.131 | −0.4% | 108.819 | 108.438 | 73.45 | 73.50 |
| records | 34.439 | 34.323 | −0.3% | 36.523 | 36.337 | 39.96 | 39.94 |
| strings | 45.137 | 46.240 | +2.4% | 47.310 | 48.271 | 34.00 | 34.00 |
<!-- end controls/fields.csv -->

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

<!-- controls/series.csv -->
| Program | CPU ms before | CPU ms after | CPU change | Elapsed ms before | Elapsed ms after | Peak MB before | Peak MB after |
|---|---:|---:|---:|---:|---:|---:|---:|
| loop | 39.187 | 5.933 | −84.9% | 41.916 | 7.919 | 7.73 | 7.95 |
| linear | 25.666 | 5.054 | −80.3% | 27.919 | 6.919 | 7.72 | 7.86 |
| weighted | 11.296 | 11.470 | +1.5% | 13.603 | 13.697 | 24.87 | 24.95 |
<!-- end controls/series.csv -->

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
  a read and a half close exist since plan 094. A collector frees values
  that refer to each other in a cycle through a channel or a task.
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
same machine is probably the limit). In the original 2026-11 measurement, 10,000
idle connections took 526 MB in Rift and 45 MB in Go (about 50 KB per waiting
task); after shared extern tables, pooled scratch buffers, and direct typed-task
dispatch (PR #65, measured 2026-12-20 at `aeb3e95`), 10,000 kept-alive
connections after one verified JSON request each hold **78.4 MB** (`7.16 KB/conn`)
in Rift vs **101.1 MB** (`9.88 KB/conn`) in Go (`78.1 MB` vs `68.1 MB` before the
first request; see [HTTP JSON responses](#http-json-responses)). The Linux form
compiles and passes CI.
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

## Mutable data, cycle collection, systems programming

Plain Rift data values are copy-on-write and acyclic; cycles through `Channel`
and `Task` handles are reclaimed automatically by the handle-scoped cycle
collector (`src/cycle.rs`, PR #75) both mid-run (keeping long-lived `app`
services in O(1) bounded memory) and at run end (`0` leaked allocations across
all 10,000-round cyclic tests in `tests/cycle_memory.rs`, verified under Miri
with zero overhead on acyclic hot paths). General mutable heap values with a
tracing collector in the `app` profile remain phase 2 in `docs/plan.md`. The
`system` profile (phase 7) is shipped: `profile system`, `repr(C)` records,
static `linear` resources, second-class exclusive `inout` references, and the
zero-libc `--freestanding` C11 AOT backend (`examples/system/`,
`tests/system.rs`).

## Libraries and packages

Behind mature ecosystems. Content-addressed signed packages (`rift pkg` with
SHA-256 lockfiles, Ed25519 signatures, and authority-diff gating) and
first-party packages (`packages/rift-web`, `packages/rift-react`,
`packages/rift-3d`, `packages/rift-vision`) are shipped, alongside TCP, UDP,
TLS, and `extern "C"` C FFI.

## Machine learning

[Rift ML](../packages/rift-ml/README.md) computes first derivatives for small
models on the CPU. The optional Metal backend trains on Apple GPUs.
The [bank shot experiment](../packages/rift-ml-metal/README.md#bank-shot)
predicts where a ball will stop. It uses perfect reflections and ignores spin.

We trained on 2,048 simulated shots. We tested 64 new starting positions
with eight targets each. Each planner chose from the same 1,408 shots.
A hit requires the ball to stop within 5% of the table width from the target.

| Planner | Hits out of 512 |
| --- | ---: |
| Random choice | 6 |
| Untrained network | 11 |
| Trained network | 510 |
| Exact physics | 512 |

On an Apple M3 Ultra, the WebAssembly model predicted 1,408 stops in
5.74 ms per start. The previous module took 30.73 ms. Both modules returned
identical bits for all 64 starts with trained and untrained weights.
These are [Node 22.19.0 medians after five warmups](../packages/rift-ml-metal/README.md#measure-webassembly-inference).

We timed 24,000 updates on an Apple M3 Ultra. Each update used all 2,048
examples. Both backends used float32 data and the same initial weights.

| Backend | First call | Median of seven warm calls |
| --- | ---: | ---: |
| Rift Metal | 4,339 ms | 4,265 ms |
| PyTorch 2.15.0 eager MPS | 7,547 ms | 7,725.2 ms |

Each call includes model setup, data transfers, updates and final gradients.
Rift can reuse the graph on warm calls. The root mean squared difference
between final predictions was 1.62e-7 at a learning rate of 0.05.
See the [method and limits](../packages/rift-ml-metal/README.md#compare-training-times)
for the other batch sizes and the failed comparison at a higher learning rate.

## Model familiarity

Behind, and not fixable by language design alone. Models have no training data
for Rift. The guide (`docs/guide.md`, about 8,000 tokens) is sent to every
session as the substitute. The measure is the first-attempt check-clean rate
for a model that has only the guide, against the same model in TypeScript. Not
measured.
