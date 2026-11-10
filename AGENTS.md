# Agent notes

## What this is

Rift is a programming language for AI agents. It has a checker, a bytecode interpreter with record and replay, a per-project daemon, and an MCP server. `README.md` has the layout, `docs/plan.md` has the roadmap, and `docs/guide.md` is the language reference and is compiled into the binary.

## Verify a change

`sh scripts/verify.sh` must pass before a change is done. It runs:

- `cargo fmt --check`
- `cargo clippy --release --all-targets -- -D warnings`
- `cargo test --release`
- `sh tests/fault/run.sh` (fault-injection tests, macOS only)
- `cargo +nightly miri test --lib -- thin:: value::` (Miri on the unsafe code)

The script skips the fault-injection tests and Miri with a message when the platform or the tools are missing.

## Rules

- One dependency: `libc`. Do not add a crate. The hand-written JSON (`src/json.rs`), write-ahead log (`src/wal.rs`), and MCP server (`src/mcp.rs`) exist because of this rule.
- `docs/guide.md` is shipped to agents as the truth about the language. A change to `src/prelude.rift`, a diagnostic code, a tool in `src/tools.rs`, or a CLI flag in `src/main.rs` changes the guide in the same commit.
- The daemon recovers from a panic inside a request with `catch_unwind` (`src/daemon.rs`). Do not set `panic = "abort"`.
- Every `unsafe` block has a `// SAFETY:` comment that states the invariant. New unsafe code in `src/thin.rs` gets a unit test that Miri can run.
- Native code (`src/native/`) has `unsafe` only in `src/native/mem.rs` (executable memory) and at the one call of a native loop in `src/native/loops.rs`. Miri cannot run generated machine code, so the guard is `tests/review_native.rs`, which runs every program in the interpreter and as native code and compares the results. Memory is never writable and executable at the same time.
- File access for a project goes through `src/fsafe.rs` (directory handles, no symbolic links). Do not use `std::fs` with a path built from tool input.

## Tests

Integration tests are in `tests/`, one file per area (`tests/lists.rs`, `tests/project.rs`). Each review round adds a file named `tests/review_<area>.rs` with a regression test per finding. Add to the existing file for the area when one exists. Shared helpers are in `tests/common/mod.rs`. Test names are sentences, for example `a_panicking_iterator_drops_the_items_already_written`.

- Tests create directories with `TestDir` from `tests/common/mod.rs`, which removes them when the test ends. Do not call `std::env::temp_dir()` for a project directory.

## Commits

A plain imperative sentence, no prefix, no trailers. Examples from `git log`:

- `Add match expressions`
- `Update a record in place when nothing else refers to it`
