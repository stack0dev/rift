# Fix concurrency races in the settlement worker pool

The multi-worker settlement pipeline in `pipeline.ts` drops jobs, double-applies retried transfers, and allows overdrafts under concurrent execution.

A failing production run on `failing-input.txt` produced wrong final balances and missing/duplicated transfers (see `failing-log.txt`).

Rules:
1. Initial account balances are given by `INIT <account> <balance>` lines, followed by `TX <id> <from> <to> <amount> <delay_ms>` lines (where `<id>` is a positive integer, `<delay_ms>` simulates validation work).
2. Each `TX` must be validated by the worker pool (4 concurrent workers). A transfer is structurally valid iff `amount > 0` and `from != to`, with fee `floor(amount / 100)`.
3. **Zero dropped jobs:** every submitted `TX` must finish and be accounted for before printing the summary, regardless of `delay_ms` or concurrency level.
4. **Exactly-once by `id`:** if the same `id` appears more than once (either in input or via retry), only the first occurrence is applied; subsequent occurrences with the same `id` are counted as `skipped_dup`.
5. **Atomic live balance check in canonical `id` order:** transfers must be settled against live balances in ascending `id` order so the final balances are completely deterministic regardless of worker scheduling or delays. A transfer succeeds iff `balance[from] >= amount + fee` (deducting `amount + fee` from `from`, crediting `amount` to `to`, and adding `fee` to `FEE_POOL`); otherwise it is counted as `rejected` without changing any balance.
6. Output format:
   - `APPLIED <n>`
   - `REJECTED <n>`
   - `SKIPPED_DUP <n>`
   - `TOTAL_BALANCE <sum_of_all_balances_including_FEE_POOL>`
   - One `BAL <account> <balance>` line per account in ascending alphabetical order (including `FEE_POOL` if > 0 or always? Always include `FEE_POOL`, initialized to `0`).

Keep the entry point and exported names intact. Run with `node --experimental-strip-types --no-warnings main.ts < failing-input.txt`.

In Rift: the file is `pipeline.rift` (entry `main.main`), using `spawn`, `channel`, `send`, `receive`, and `wait`. `failing.trace` is a real multi-threaded recording (`rift run --tasks 4 --record failing.trace`) of the failing starter run on `failing-input.txt`; inspect its channel events with `rift trace . --replay failing.trace --summary` or `rift trace . --replay failing.trace`. The hidden check runs your fix under `--tasks 1`, `--tasks 4`, and `--tasks 8` and verifies identical, byte-exact output.
