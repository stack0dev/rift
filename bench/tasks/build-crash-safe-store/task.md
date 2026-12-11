# Build a Crash-Safe Versioned Document Store

Fix and complete the CLI document store (`store`) so it survives process crashes,
recovers from truncated WAL tails, replays idempotently after interrupted
compactions or migrations, and upgrades legacy v1 snapshots to v2.

## CLI Interface

Every invocation runs sequentially (one process at a time; concurrent writers
are out of scope) as a fresh process against a data directory:
- TypeScript: `node --experimental-strip-types main.ts --dir <DIR> <command> [args...]`
- Rift: `rift run . -- --dir <DIR> <command> [args...]`

### Commands
1. `put <id> <title> <tags_csv>`
   - Rejects empty `<id>` with `ERR invalid_id` and exit status 1.
   - Splits `tags_csv` on `,`, trims whitespace on each tag, drops empty tags,
     deduplicates, and sorts tags lexicographically by Unicode code point (ASCII
     strings sort identically under code-point and UTF-16 order).
   - Appends a v2 WAL record with `seq = max_seen_seq + 1` and `archived: false`
     (overwriting any existing record with the same `id`).
   - Prints `OK seq=<N>`.
2. `archive <id>`
   - If `id` does not currently exist, prints `ERR not_found` and exits with status 1.
   - Otherwise appends a WAL archive op (`seq = max_seen_seq + 1`) setting
     `archived: true` and prints `OK seq=<N>`.
3. `delete <id>`
   - Appends a WAL delete tombstone (`seq = max_seen_seq + 1`) and prints `OK seq=<N>`.
4. `get <id>`
   - If `id` exists, prints canonical single-line JSON with sorted keys:
     `{"archived":<bool>,"id":<json_str>,"tags":[...],"title":<json_str>,"v":2}`
   - If `id` does not exist, prints `NOT_FOUND` (exit status 0).
5. `list`
   - Prints one line per live document sorted by `id` ascending:
     `<id>|<title>|<comma_joined_tags>|archived=<true|false>|v=2`
   - If empty, prints `EMPTY`.
6. `migrate`
   - Recovers state (converting any v1 records to v2), safely persists a
     `schema_version: 2` `snapshot.json` at `seq = max_seen_seq` (using a
     temporary staging file `snapshot.json.tmp` before updating `snapshot.json`
     so an interrupted snapshot write remains recoverable), truncates `wal.log`
     to empty, and prints:
     `MIGRATED <count> seq=<max_seen_seq>`.
   - Must be idempotent when re-run after an interrupted migration.
7. `compact`
   - Same crash-safe snapshot + WAL reset, printing:
     `COMPACTED <count> seq=<max_seen_seq>`.

## On-Disk Formats & Crash Recovery Rules

The directory `<DIR>` may contain `snapshot.json` and/or `wal.log`.
**Recovery runs automatically on every command:**

1. **Snapshot loading (`snapshot.json`)**:
   - Legacy **v1** format: `{"schema_version":1,"seq":N,"records":[{"id":...,"title":...,"tags":"a, b, a"}, ...]}`
     (`tags` may be a comma-separated string OR an array of strings; `archived` may be
     absent and defaults to `false`). Normalize all loaded records to v2 (`v: 2`,
     trimmed/deduped/sorted `tags`, `archived: false` if omitted).
   - Current **v2** format: `{"schema_version":2,"seq":N,"records":[{"archived":...,"id":...,"tags":[...],"title":...,"v":2}, ...]}`.
2. **WAL replay (`wal.log`)**:
   - Newline-delimited JSON objects. Ignore blank lines.
   - Supported ops:
     - `{"seq":N,"op":"put","id":...,"title":...,"tags":...}` (`tags` may be string or array; `archived` optional boolean defaulting to `false`)
     - `{"seq":N,"op":"archive","id":...}`
     - `{"seq":N,"op":"delete","id":...}`
   - **Idempotency**: skip any valid WAL entry whose `seq <= snapshot.seq`.
   - **Torn tail recovery**: if the **last non-empty line** of `wal.log` is truncated
     or invalid JSON (or missing required fields `seq`/`op`/`id`), ignore that final
     corrupt tail line and recover all preceding entries.
   - **Mid-log corruption**: if any **non-final** non-empty line is invalid JSON or
     malformed, print `ERR corrupt_wal` and exit with status 1.
3. **Sequence monotonicity**: `max_seen_seq` is the maximum of `snapshot.seq` and
   every valid replayed WAL entry's `seq` (or `0` when the store is brand new).
   Compaction and migration must preserve `max_seen_seq` in `snapshot.json` so
   subsequent writes always receive `seq = max_seen_seq + 1`.

## TypeScript files & names
- Files: `store.ts`, `main.ts`

## Rift files & names
- Files: `store.rift`, `main.rift`
- Entry: `main.main`
