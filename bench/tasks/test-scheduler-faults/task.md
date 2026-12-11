# Localize the Scheduler Fault and Author Contract Tests

`scheduler` implements a deterministic minute-granularity recurring job
scheduler, and `tests` contains a minimal test suite that currently passes even
though `scheduler` violates parts of its contract.

Your job is twofold:
1. **Locate and fix the defect** in `scheduler` so it satisfies every rule of
   the contract below.
2. **Author thorough contract tests** in `tests` (`run_tests` / `runTests`).
   Grading runs your `tests` against both an independent reference
   implementation (where your tests must pass with zero false failures) and a
   suite of hidden faulty variants (mutants) that violate individual contract
   rules (where your tests must fail and catch every fault).

## Public Contract

A `Job` has `{ id, interval_min, offset_min, duration_min, priority }`
(TypeScript camelCase: `{ id, intervalMin, offsetMin, durationMin, priority }`).
All integer time and priority arguments are bounded to `0 .. 1_000_000_000`
(`1 <= interval <= 1_000_000_000`).
A valid job fires at every minute `t >= offset` where `(t - offset) % interval == 0`,
and occupies the half-open interval `[t, t + duration)`.

### 1. `validateJob(j)` / `validate_job(j)`
Rejects a job unless:
- `id` is non-empty
- `interval >= 1`
- `0 <= offset < interval`
- `1 <= duration <= interval`
- `priority >= 0`

### 2. `nextRun(j, fromMin)` / `next_run(j, from_min)`
- Validates `j` and requires `from >= 0` (else error).
- Returns the smallest fire minute `t >= from` (inclusive! If `from` is itself a
  fire minute of `j`, return `from`).

### 3. `scheduleWindow(jobs, startMin, endMin)` / `schedule_window(jobs, start_min, end_min)`
- Requires `start >= 0`, `end >= start`, every job valid, and **all job IDs unique**
  (duplicate job IDs must return an error).
- Returns every run slot `RunSlot { minute, job_id, priority }` whose fire minute
  satisfies the half-open window `start <= t < end` (strictly `< end`).
- Sorted by: `minute` ascending, then `priority` **descending** (higher priority
  first), then `job_id` ascending.

### 4. `detectConflicts(jobs, startMin, endMin)` / `detect_conflicts(jobs, start_min, end_min)`
- Same validation as `scheduleWindow` (including unique job IDs and `0 <= start <= end`).
- Two distinct jobs conflict in `[start, end)` if there is a minute `m` with
  `start <= m < end` that lies inside `[t_a, t_a + duration_a)` for some firing
  `t_a` of job A (with `t_a >= offset_a`) AND inside `[t_b, t_b + duration_b)`
  for some firing `t_b` of job B (with `t_b >= offset_b`).
  - Adjacent intervals `[10, 15)` and `[15, 20)` do **NOT** overlap.
- For each conflicting unordered pair of jobs, emit **one** `Conflict` with
  `job_a < job_b` at their **earliest** overlapping minute `m` in `[start, end)`.
- Sorted by `(minute ASC, job_a ASC, job_b ASC)`.

## TypeScript files & names
- Files: `scheduler.ts`, `tests.ts`, `main.ts`
- `scheduler.ts` exports: `Job`, `RunSlot`, `Conflict`, `validateJob`, `nextRun`, `scheduleWindow`, `detectConflicts`
- `tests.ts` exports: `runTests(): void` (must throw an `Error` if any contract check fails, and ONLY import from `./scheduler.ts`)

## Rift files & names
- Files: `scheduler.rift`, `tests.rift`, `main.rift`
- `scheduler` defines: `Job`, `RunSlot`, `Conflict`, `validate_job`, `next_run`, `schedule_window`, `detect_conflicts`
- `tests` defines: `function run_tests() -> Result<Unit, Text>` (returns `Err(reason)` on failure, and ONLY imports `scheduler`)
