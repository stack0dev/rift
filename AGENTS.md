# Agent notes

## What this is

Rift is a programming language for AI agents. It has a checker, a bytecode interpreter with record and replay, a per-project daemon, and an MCP server. `README.md` has the layout, `docs/plan.md` has the roadmap, and `docs/guide.md` is the language reference and is compiled into the binary.

## Verify a change

`sh scripts/verify.sh` must pass before a change is done. It runs:

- `cargo fmt --check`
- `cargo clippy --release --all-targets -- -D warnings`
- `cargo test --release`
- `RIFT_NATIVE=functions cargo test --release` (the whole suite with every function as machine code)
- `RIFT_NATIVE=tir cargo test --release` (the whole suite with number functions in the typed interpreter)
- `RIFT_NATIVE=typed cargo test --release` (the whole suite with number functions as machine code built from the typed form)
- `sh tests/fault/run.sh` (fault-injection tests, macOS only)
- `cargo +nightly miri test --lib -- thin:: value::` (Miri on the unsafe code)

The script skips the fault-injection tests and Miri with a message when the platform or the tools are missing.

## Rules

- One dependency: `libc`. Do not add a crate. The hand-written JSON (`src/json.rs`), write-ahead log (`src/wal.rs`), and MCP server (`src/mcp.rs`) exist because of this rule.
- `docs/guide.md` is shipped to agents as the truth about the language. A change to `src/prelude.rift`, a diagnostic code, a tool in `src/tools.rs`, or a CLI flag in `src/main.rs` changes the guide in the same commit.
- The daemon recovers from a panic inside a request with `catch_unwind` (`src/daemon.rs`). Do not set `panic = "abort"`.
- Every `unsafe` block has a `// SAFETY:` comment that states the invariant. New unsafe code in `src/thin.rs` gets a unit test that Miri can run.
- Native code (`src/native/`) has `unsafe` only in `src/native/mem.rs` (executable memory, the stack of typed code, and the entry pointer types), at the one call of a native loop in `src/native/loops.rs`, in `src/native/rt.rs`: the one call into function code (`run_functions`) and the runtime functions that turn the machine pointer back into `&mut Machine`, and in `src/native/typed_rt.rs`: the one call of the entry stub of typed code, the runtime functions that turn the context pointer back into `&mut Context`, and `SlotPtr`, the address of a slot that holds a `Value`, through which those functions read, take, and write owned values. Memory is never writable and executable at the same time, and the stack of typed code is never executable.
- Typed code (`src/native/typed.rs`, `regs.rs`, `typed_rt.rs`) is machine code built from the typed form for a call graph whose values are `I64`, `F64`, `Bool`, `Unit`, or owned values, in the `typed` mode. A graph with another integer kind, or a function with more than eight integer, `Bool`, and owned parameters or more than eight `F64` parameters, runs in the typed interpreter. Numbers live in registers; an owned value lives in a 16-byte slot of its frame. The prologue writes `Unit` to every such slot, an instruction that takes a value writes `Unit` where it was, and a stop calls `rt_drop_slots` on the frame's slots as it returns, so a stop drops exactly what each frame owns. Values without a pointer are copied and dropped inline at the offsets in `value::layout`; `TagIs` compares the tag byte and the case tag (`layout::VARIANT_TAG`) inline, and a case with no values is written inline. Everything else on owned values calls a runtime function that calls the same function the typed interpreter calls (`vm::call_extern` for built-ins, `vm::make_record`, `vm::take_field`, `vm::err_made`, and the rest, with the run's workspace, host, and `Err` path in the context); `End::Stop` stops at its site as a failed `Check` does. `tests/review_owned_code.rs` compares the `tir` and `typed` modes on owned values and counts live allocations to find leaks. It runs on its own stack (`mem::Stack`, with a guard page), sized for the nested-call limit, and keeps `x19` (the context), `x20` (steps left), `x21` (calls left), and `x22` (the stop flag) for the whole run. A stop calls `rt_stop`, then each caller calls `rt_frame` as it returns, so no Rust code reads the machine stack. The typed interpreter is the reference: a new instruction in the form needs its case there first. The workspace keeps each graph's code (`Workspace::typed_code`), keyed by the text of its definitions. `tests/review_typed_code.rs` compares the `tir` and `typed` modes, and `tests/review_shapes.rs` compares them on records, unions, `match`, and `?`.
- The invariant for `rt.rs`: function code runs only inside `run_functions`, which holds `&mut Machine` for the whole call and does not use it until the code returns. The pointer the code gets is made from that `&mut Machine`. Only the runtime functions use it while the code runs, one at a time, and none keeps a reference past its own return. A runtime function catches every panic, so no panic unwinds through machine code; `run_functions` raises it again after the code returns.
- Function code reads and writes the number values in the current frame's slots directly, at the offsets in `value::layout`, so a change to that layout changes the generated code.
- Miri cannot run generated machine code. The guards are `tests/review_native.rs` and `tests/review_functions.rs`, which run programs in the interpreter and as native code and compare the results, and the whole suite run with `RIFT_NATIVE=functions`.
- `src/tir/` is the typed form of a function, the start of the compiler that replaces bytecode: basic blocks whose values are each defined once and have a machine-level kind (`mod.rs`), built from the checked source (`lower.rs`), checked by `verify` (`verify.rs`), printed for tests (`print.rs`), and run by a reference interpreter (`run.rs`) in the `tir` and `typed` modes. It covers functions whose values are numbers, `Bool`, `Unit`, `Text`, lists and maps of those, records, unions, `Option`, `Result`, and nominal types, with `match`, `?`, field reads, record updates, and constructors, and any effects, but not function values or type parameters; `qualify.rs` decides per run which functions qualify. When the entry qualifies, the whole run is in the typed form. The order of operations, errors, and step counts follows `src/compile.rs`, and arithmetic, comparisons, built-ins (`vm::call_extern`), effects, and error messages come from the functions in `src/vm.rs`, so a program's results, effects, and traces are the same in every mode. `tests/review_tir.rs` and `tests/review_owned.rs` compare the `off` and `tir` modes. A new language feature needs lowering here as well as bytecode. No `unsafe` in `src/tir/`.
- Text, lists, maps, records, and cases are owned values (`Kind::Value`) in the typed form; a number read from a record or a case is unboxed. `TakeField` borrows its record but moves the field out when the record has one reference, as the bytecode's `TakeField` does; lowering puts it only where the bytecode does and when no other variable holds the same record. The ownership rule: each owned value is owned by one place and given up exactly once on every path from its definition. `Op::operands` and `End::operands` in `src/tir/mod.rs` are the one table of which operands take a value and which borrow it; `own.rs` inserts `Dup` and `Drop` from it after lowering (the last use takes without a `Dup`, so a list passed on at its last use changes in place), `verify` checks it on every lowered function, and the interpreter moves a taken value out of its slot. Machine code trusts the rule: a mistake is a leak or a use after free. In a debug build, the runtime functions check the tag of every slot they read and that a slot they write holds `Unit`.
- File access for a project goes through `src/fsafe.rs` (directory handles, no symbolic links). Do not use `std::fs` with a path built from tool input.

## Tests

Integration tests are in `tests/`, one file per area (`tests/lists.rs`, `tests/project.rs`). Each review round adds a file named `tests/review_<area>.rs` with a regression test per finding. Add to the existing file for the area when one exists. Shared helpers are in `tests/common/mod.rs`. Test names are sentences, for example `a_panicking_iterator_drops_the_items_already_written`.

- Tests create directories with `TestDir` from `tests/common/mod.rs`, which removes them when the test ends. Do not call `std::env::temp_dir()` for a project directory.

## Commits

A plain imperative sentence, no prefix, no trailers. Examples from `git log`:

- `Add match expressions`
- `Update a record in place when nothing else refers to it`
