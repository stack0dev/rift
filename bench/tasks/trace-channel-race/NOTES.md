# trace-channel-race notes

Genuine multi-thread concurrency & deterministic replay task:
- Rift starter uses `spawn`, `channel`, `send`, `receive`, `select`, `sleep_ms` and ships with a REAL multi-threaded `failing.trace` recorded under `--tasks 4`.
- 3 real concurrency bugs in starter: (1) workers check stale initial balances instead of single-owner live balances in canonical `id` order, (2) `select` timeout drops slow in-flight jobs and prematurely exits, (3) retry path re-sends slow jobs without `id` deduplication, double-charging accounts.
- Oracle tests multiple thread counts (`--tasks 1`, `4`, `8` in Rift; multiple jitter schedules in TS) on hidden multi-account stress inputs with slow jobs, duplicates, and tight overdraft races.
