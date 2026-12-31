# Rift agent guide (v0.0.1)

Rift is a programming language for AI agents. This guide covers everything v0 accepts.
Print it with `rift guide`. It always matches the installed compiler.

## Commands

- `rift new DIR [--template basic|web|fullstack|worker|ui] [--name PKG] [--json]` scaffolds a new
  Rift project in a new or empty directory (refusing an existing non-empty directory).
  `basic` (the default) creates `rift.json`, `.rift/policy.json`, and `main.rift` with a
  typed record, `example`s, a `law`, and `main()`. `web` creates a `rift-web` HTTP/SQLite
  starter (`rift.json`, `.rift/policy.json`, `app.rift`, `README.md`). `fullstack` creates
  a `server/` (`rift-web` HTTP + WebSocket + migrations + proved `validate.rift`) and
  `web/` (`@rift/react` + TypeScript + WASM validator) workspace. `worker` creates a
  concurrent channel worker pool with a proved retry-backoff law. `ui` creates a pure-Rift
  model-update-view state machine with proved bounds and HTML escaping. Pass `--name PKG`
  to set the package name in `rift.json`, or `--json` for structured JSON output.

- `rift lsp [DIR]` starts a Language Server Protocol server on standard input and output.
  Set the editor command to `rift` with `lsp` as its first argument.
  The directory defaults to the current directory.
  The server checks full document text after each edit and reports diagnostics.
  It supports hover, go to definition, quick fixes, formatting, and document symbols.
  Unsaved text stays in memory. Closing a document restores its disk contents.

- `rift check [PATH...]` checks every `.rift` file under the paths and runs the examples
  and laws.
- `rift check --json` prints diagnostics as JSON. Use this form.
- `rift check --deny-open` reports each site that is not proved as `STP001` (see
  "Proved sites").
- `rift check --policy` loads `.rift/policy.json` from the nearest enclosing `.rift`
  project root (failing closed if it is missing or malformed) and enforces `lock_laws`
  (against `.rift/laws.json`), `block_failed_laws`,
  `block_unproved_laws` (including laws left undecided by errors), and
  `block_open_stops` for CI. Like `rift verify`, paths passed to `rift check --policy`
  must belong to a single project root.
- `rift challenge [PATH...] --fn MODULE.FUNCTION` tests whether the contracts,
  examples, and laws detect changes to a function. Use a pure user function with
  integer or Bool parameters and result. The function cannot have type parameters,
  spread parameters, or `inout` parameters. Rift first checks the original program.
  It then tries constants, parameters, and changes to individual operators.
  Each trial starts from the original source in memory. Rift never writes the edits.
  Use `--limit N` to set the trial limit (default 32), `--threads N` for checking,
  and `--json` for locations, replacements, outcomes, and counts.
  Rift uses up to 64 deterministic sample calls in the bytecode interpreter.
  It tries small inputs, integer literals and their neighbors, and generated values.
  Each call has a limit of 100,000 steps. Rift keeps calls that return a value.
  A `missed` change passes the checks and returns on all retained calls.
  At least one answer differs. The JSON `witness` gives `args`, `original`, and
  `changed` as Rift source strings. This preserves all 64 bits of an integer.
  `caught` means a check found the change. `stopped` means a sample call stopped.
  `invalid` means the edit failed to compile. An `inconclusive` trial gives no
  evidence of a missed answer. Exit 1 means Rift found a missed change.
  Exit 2 means Rift could not run the test. Exit 0 means no trial found a missed
  change. This result does not prove that the specification is complete.
- `rift challenge [PATH...] --fn MODULE.FUNCTION --unique` checks whether two
  different results can satisfy the same contract for one input. The function
  restrictions above apply. Rift checks the original program first. Only
  `requires` and `ensures` restrict the allowed answers. Examples and laws
  can reject a change that the contract alone permits.
  Rift tests alternative answers against the original conditions in memory.
  `--limit N` bounds the alternatives per successful input (default 32).
  If the search finds no pair, Rift checks for a direct equation or tries to
  prove that two results satisfying the postconditions must agree. It supports
  scalar expressions over parameters, literals, operators, and simple conditions.
  A call in the contract can prevent a proof.
  `--json` reports `status`, `probes`, `attempts`, and `witness`.
  Exit 0 (`unique`) means that at most one result is possible for each input.
  This does not prove that a result exists for every input or that the specified
  answer is correct. Exit 1 (`ambiguous`) gives an input and two allowed
  `answers` as source strings. Exit 2 indicates an unresolved proof
  (`inconclusive`), no successful input, or a command error.
- `rift verify [PATH...]` runs a single read-only verification gate combining static
  checks, examples, laws, stop proofs, `.rift/policy.json` gates, unambiguous repair
  counts, optional formatting check (`--check-fmt`), read-only `rift.json`/`rift.lock`
  integrity & authority audit (`--audit-deps`, automatic when a manifest or lockfile is
  present), and optional `.rift/traces` behavior replay (`--behavior`, `--include-stale`).
  Pass `--strict` to enforce all proof gates (no failed/unproved laws, no open stops) and
  `--json` for a structured verdict with `ok` and `next_actions`.
- `rift stops [PATH...]` prints each place where a run-time error can start and whether
  it is proved that the error cannot happen (see "Proved sites").
- `rift run [PATH...]` checks, then runs `main`. `main` takes no parameters and returns
  `Unit` or `Result<Unit, Text>`. When it returns `Err(text)`, the run writes the text
  and a newline to stderr and the exit status is 1.
- `rift run --entry module.function` runs another function with no parameters. It
  returns `Unit` or `Result<Unit, Text>`, like `main`.
- `rift run --batch` keeps one process open for multiple requests. See "Batch runs".
- `rift run --cached-aot examples/greet -- Ada` compiles a native executable on
  the first launch on Unix. It requires a C compiler. Use this for repeated
  launches of trusted programs that support `rift build --aot-c`. The first
  launch can take much longer than a normal run. Each launch reads the sources
  and checks the executable checksum. Arguments, input and effects are fresh.
  You can use `--entry`, `--threads`, `-e` or `--script`. Other run options,
  proof auditing and external link libraries are unavailable. The C backend
  replaces the VM, so `RIFT_NATIVE` has no effect. No VM sandbox applies.
  Rift stores native code in `~/.rift-run-cache` (mode 0700). Source, entry,
  Rift binary or compiler changes can create new entries. Entries persist
  until you delete them. Clear the directory after SDK or system header changes.
- `rift run --record FILE` writes every effect to a trace file.
- `rift run --replay FILE` runs again with the recorded effect results.
- `rift run --max-steps N` stops a program after N loop passes and calls.
- `rift run --timeout-ms N` applies a cooperative wall-clock deadline of N milliseconds (stopping the VM, cancelling in-flight waits/sleeps, and killing the processes the program started, also those in a process group or session of their own; applies to both live runs and `--replay`). A built-in that runs when the time ends, such as a concatenation of very long texts, finishes first. A process that left both its parent and its process group (a daemon that forks twice) is not found. Pair with an OS process/cgroup boundary for hard kernel-level reclamation.
- `rift run --fs-root DIR` confines `fs`, TLS PEM, Unix socket, and `process_run_in` path arguments inside `DIR` (blocking `..` and symlink escapes assuming a stable workspace namespace; pair with an OS mount namespace or container if concurrent external actors can mutate directory entries).
- `rift run --net-allow RULE` restricts outbound `net`/`tls`/`udp` connections to matching rules (`host`, `*.domain`, IP, or CIDR with optional `:port`; repeatable or comma-separated).
- `rift run --net-deny-private` blocks outbound connections/sends to private, loopback, link-local, cloud metadata (`169.254.169.254`), and IPv4-mapped IPv6 private IPs after DNS resolution. It also blocks `unix_connect`.
- `rift run --deny-listen` blocks `net_listen`, `udp_bind`, and `unix_listen`.
- `rift run --env-allow VAR` hides every environment variable except those named from `env_get` (repeatable or comma-separated).
- `rift run --deny-effect EFFECT` denies an effect category at run time (`io`, `net`, `fs`, `clock`, `random`, `env`, `process`, or `ffi`; repeatable or comma-separated).
- `rift run --allow-effect EFFECT` allows `process` or `ffi` together with a limit on files, the network, or the environment. A child process and a C function are not held to `--fs-root`, `--net-allow`, `--net-deny-private`, `--deny-listen`, `--env-allow`, or `--deny-effect fs`, `net` or `env`, so a run with one of these refuses `process` and `ffi` unless you allow them.
- `rift run --sandbox-json FILE` loads runtime sandbox settings from a JSON file (CLI flags layer on top).
- `rift run --tasks N` runs tasks on up to N threads, the main thread included. The
  default is the number of cores. With 1, the tasks run in one order that the program
  fixes (see "Tasks"). A replay uses 1 unless `--tasks` is given.
- `rift run --native off|tir|typed` picks the code that runs the program. `typed` is
  the default: every function runs as machine code (on arm64 and x86_64 macOS and Linux; elsewhere in the
  typed interpreter). `tir` runs every function in the
  typed interpreter. `off` runs the program in the bytecode interpreter. The results
  are the same. The environment variable `RIFT_NATIVE` sets the default.
  Without the variable, a check runs each example and law as bytecode first, and
  runs one again in the `typed` mode when it fails or takes many steps.
- `rift run --audit-proofs` runs with every check kept and reports a check that fails
  at a proved site (see "Proved sites").
- `rift run PATH -- ARG...` passes the ARGs to the program; `program_args()` returns
  them. The exit status is the one set with `set_exit_status`, 0 by default. It is 1
  after a run-time error, and when the entry returns `Err` and the program set no
  status other than 0.
- `rift ts-types DIR [-o FILE] [--json]` checks the project and its locked packages.
  It writes TypeScript declarations for records, unions, and nominal types.
  Output goes to stdout unless you give `-o FILE`. The default types match the WASM
  JavaScript bindings. Use `--json` for HTTP/JSON data. In this mode, 64-bit integers
  use `number`, bytes use `string`, and maps with text keys use `Record<string, V>`.
  Other maps use arrays of key-value pairs. A generic map key adds an optional
  boolean type parameter. Use `true` for a text key and `false` for a byte key
  when you supply `string` as the key type. A union has a `tag` field. A variant
  with one payload has a `value` field. A variant with more payloads has a `values`
  tuple. Functions and runtime handles use `unknown`. When modules declare types
  with the same name, each exported name starts with the module name and an underscore.
- `rift build [PATH...] -o FILE [--entry module.function] [--deny-open] [--aot-c] [--static] [--emit-c FILE] [--freestanding] [--wasm] [--js]`
  checks the program and builds a standalone executable or WebAssembly module. Default mode
  embeds the checked program into a self-contained binary supporting every Rift feature
  (`program_args()`, tasks, channels, networking, `extern "C"`, and `RIFT_RECORD` /
  `RIFT_REPLAY`). `--aot-c` (or `--emit-c FILE`) compiles the reachable typed IR directly
  to standalone C99 via `cc -O3` with proved checks eliminated and direct `extern "C"`
  calls. Use `rift build app.rift --aot-c --static -o app` to pass `-static` to
  the C compiler. Static linking can reduce startup time and increase executable
  size. It requires a compiler and libraries that support static linking.
  The default macOS system libraries do not support this mode. You can set
  `CC` to a cross-compiler. Rift reports linker errors without a dynamic fallback.
  The option requires an executable output and cannot be used with a bundle,
  WebAssembly or a freestanding object.
  To limit the threads of a built program, set the environment variable `RIFT_TASKS` to a
  number from 1 to 1024 when you start it. Its tasks then run on up to that many threads, as
  with `rift run --tasks`. The default is the number of processors that the program may use,
  and 1 for a replay. A program built with `--aot-c` reads the variable only when it has
  tasks. It can start more threads while a C function, a file, or `read_line` blocks one, and
  with `RIFT_TASKS=1` it does not promise the task order of `rift run --tasks 1`. While
  every thread computes, the other tasks wait. Without the variable, such a program starts
  more threads for them.
  Adding `--freestanding` compiles `profile system` modules into zero-libc,
  zero-heap freestanding C11 (`.c` via `--emit-c` and/or `.o` via `cc -std=c11 -O3 -ffreestanding -c`),
  including only `<stdint.h>`, `<stdbool.h>`, and `<stddef.h>`, with exact `repr(C)` struct
  layouts verified by `_Static_assert`. `--wasm` compiles the reachable typed IR directly in pure Rust (zero external
  toolchain) to a WebAssembly 1.0 `.wasm` binary with direct function exports and WASI
  preview1 support (`_start`, `fd_write`, `clock_time_get` for `now_ms`, `random_get` for
  `random_below` and for the secret key of the hash of map keys, `args_sizes_get`/`args_get` for `program_args`, and `proc_exit` for
  `set_exit_status`), deterministic single-threaded `spawn`/`wait` lowering, and an
  RC-driven power-of-2 free-list allocator (`__rift_drop`) so persistent browser and WASI
  instances run in bounded constant memory; adding `--js` also writes a zero-dependency ES module (`.mjs`) and
  TypeScript declarations (`.d.ts`) that marshal strings, bytes, lists, maps, options,
  results, records, and tagged unions automatically across browsers, Node.js, Deno, and Bun.
  Run `rift build examples/config --wasm --js -o service.wasm` from the repository root.
  Import `instantiate` from `./service.mjs`. Call `const service = await instantiate()`,
  then `service.validate(input)` with TOML text. The result has `ok: true` and a
  `value` record, or `ok: false` and an `error` string. The module keeps the imported
  `std_toml` and `std_regex` functions private.
  With `--wasm`, `--entry` can name a module: the build exports the functions of that module
  and no others. An `extern "C"` function is an import of the wasm module, and
  `instantiate(source, { libraries: { NAME: { function } } })` gives the JavaScript function
  for each, by the name of the library and of the C function. A `Text` argument arrives as a
  string, a `Bytes` argument as a `Uint8Array` that is valid only during the call, and an
  `I64` as a `bigint`.
  A value that JavaScript cannot hold as data, such as a record with type parameters or a
  function value, is a handle, which is a number. A call leaves its handles as they were, so
  the program must give each one up once: `service.$release(handle)` frees it, and
  `service.next(service.$give(handle))` passes it for good, so that `next` can change the
  value in place.
- `rift trace PATH --replay FILE` replays a trace and prints what each task did, one
  event per line (see "Read a trace").
- `rift fix [DIR]` applies every unambiguous compiler repair in `DIR` (default: `.`).
  Pass `--dry-run` to preview without changing files, or `--json` for JSON output.
- `rift skill` prints a version-matched `SKILL.md` for coding agents; `rift skill --install [DIR]`
  writes it to `DIR/.agents/skills/rift/SKILL.md`.
- `rift pkg <init|add|remove|list|sync|audit|upgrade|update|gc|keygen|sign|verify>` manages content-addressed packages pinned in
  `rift.json` and `rift.lock` under `.rift/store/<sha256>/` (with a shared offline cache in
  `~/.rift/store/`, overridable via `RIFT_STORE_DIR`). `rift pkg add <name> <source> [dir] [--rev REF] [--key PUB_OR_FILE]`
  accepts local directories, Git repositories (`git+<url>[#<ref>]` or `--rev`), and direct
  `.rift` / `.tar.gz` URLs (`https://...`), recursively resolving transitive `rift.json`
  dependencies, pinning exact Git commit SHAs (`rev`), canonical SHA-256 content hashes, and
  optional Ed25519 signer public keys (`--key`). `rift pkg keygen [dir]`, `rift pkg sign <dir> --key <key_file>`,
  and `rift pkg verify <dir> [--key <pub_or_file>]` generate keys, write `rift.sig`, and
  verify signed package revisions. `rift pkg list [dir] [--json]` lists declared and locked
  packages (including transitive and signed status) with their hashes, store presence, and authority;
  `rift pkg remove <name> [dir] [--gc]` removes a dependency and any orphaned transitive deps
  (pruning `.rift/store/` with `--gc`); `rift pkg gc [dir] [--global]` prunes unreferenced local
  entries or corrupt global cache entries.
  Zero code runs at install time (`core.hooksPath=/dev/null`, symlinks/traversal rejected). A URL or
  revision that starts with `-` is refused. Git can use only `https`, `http`, `ssh`, `git` and `file`. A
  package from a remote source cannot depend on a local path or a `file://` URL. Every
  package's authority (effects and `extern "C"` bindings) is derived directly from its signatures,
  and `rift pkg upgrade` (or `update`, supporting `--dry-run` and `--json`) refuses authority
  escalation unless `--allow-new-authority` is passed. The project daemon (`rift mcp`)
  automatically loads locked packages read-only, reloads when `rift.lock` changes, refuses
  `rift_edit` changes to locked packages, and reports them under `packages` in `rift_status`.
- `rift policy <init|lock|show> [DIR]` creates or inspects `.rift/policy.json` commit gates.
  `rift policy init [DIR]` writes a starter policy (`lock_laws` + `block_failed_laws` by
  default, or `--strict` for all four gates, or explicit `--lock-laws` /
  `--block-failed-laws` / `--block-unproved-laws` / `--block-open-stops`; pass `--force`
  to overwrite). `--allow-run-process` and `--allow-run-ffi` set what `rift_run` may do
  (see "Commit gates"). With `lock_laws`, `init` also records the laws in
  `.rift/laws.json`. `rift policy lock [DIR]` records them again after the owner changes a
  law or accepts a new one. `rift policy show [DIR] [--json]` prints the active gates.
- `rift guide` prints this guide. Pass `--brief` for a brief quick-reference (~5k tokens),
  `--mini` for an ultra-compact cheat sheet (~1.2k tokens, ideal for local/small-context models),
  or `--section NAME` to print matching section(s) from the full guide (case-insensitive) or the
  API signatures of any built-in standard module (`web_http`, `web_webhook`, `std_time`, etc.).

## Agent tools

`rift mcp [--compact] [DIR]` serves these MCP tools for the project in DIR. All sessions on one
project share one daemon, so they see the same state. Pass `--compact` to send the ~1.2k-token
mini cheat sheet in MCP `initialize` instructions and compact tool schemas in `tools/list` (>50%
smaller per turn, ideal for local/small-context models; agents can still query full sections on
demand via `rift_guide`).

The daemon socket is in `$XDG_RUNTIME_DIR/rift-<uid>` when that variable names a
directory, and otherwise in `rift-<uid>` in the temporary directory. That directory must
belong to the user and be closed to others (mode 0700). Rift creates it when it is
missing and refuses to use one that is not safe. Rift does not connect to a daemon that
another user runs. A session finds the daemon through `.rift/daemon.json` in the
project, so sessions with different `TMPDIR` values share one daemon.

| Tool | Use |
|---|---|
| `rift_guide` | Read the brief language guide, or pass `section` for one full section or built-in module API (`web_http`, `std_time`, etc.). |
| `rift_status` | Get the snapshot number and the error count. |
| `rift_diagnostics` | Get errors with ids and repairs. |
| `rift_fix` | Apply one repair by error id, or pass `all: true` (optional `file`) to apply all unambiguous repairs. |
| `rift_read` | Get definitions, one file, or multiple `files` in one call, with revisions. |
| `rift_context` | Get a definition, the signatures it uses, and its users. |
| `rift_search` | Find workspace, prelude, and built-in standard module definitions by name, type, or effect. |
| `rift_references` | Get every place that names a definition. |
| `rift_impact` | Get everything that depends on a definition, directly or through other definitions: functions, types, laws, examples, and entry points. |
| `rift_edit` | Apply changes as one transaction. |
| `rift_run` | Run a function and get its output or run-time error. |
| `rift_trace_events` | Replay a trace and get what each task did, with filters. |
| `rift_stops` | Get each place where a run-time error can start, and whether it is proved. |
| `rift_verify` | Run the complete verification gate (checks, proofs, policy, fmt, read-only dep audit, traces) in one call. |
| `rift_migrations` | List old versions and callers. Use `plan` to preview caller edits. |

How to edit:

1. Read the definitions with `rift_read` or `rift_context`. Note each revision.
2. Send the changes to `rift_edit` with `expected_revision` set to those revisions.
   Use `dry_run: true` to see the errors a change causes first.
3. If the result has `conflicts`, another session changed the code. Each conflict has
   the current text. Read it, adapt your change, and send it again.

Before you change code that other code uses, call `rift_impact`. It returns the definitions
that depend on `symbol` (`affected`, each with its `depth`), and the `laws`, the
`example_functions`, and the `entries` that a change to it can reach, each with a `path`
from it to `symbol`. A function that is only passed as a value counts, and so does a type
that a body uses without its name. A definition that can be reached can still behave as
before. Each list has at most `limit` items (50 by default), and the counts are complete.
`definitions_that_do_not_parse`, when present, is how many definitions Rift cannot follow.

The result of `rift_edit`, also with `dry_run: true`, has `impact`: the same counts for all
changed definitions together, and the first 10 names of `affected` and `entries`. It
describes the program after the change, so it does not follow a removed definition. It is
`null` when there are conflicts.

To see how a change affects the program, record runs with `rift_run` and `record: true`, then
send the change with `dry_run: true` and `behavior: true`. `behavior` needs `dry_run`. Rift
replays the recorded runs in `.rift/traces` against the changed code, newest first, in a
separate process. The result has `behavior.runs`. Each run is one of:

- `same`.
- `different`. It has `at`, `recorded`, and `called`: the first effect call that differs.
  Each of the two texts is cut to 200 characters. A run whose effect calls all match is
  also `different` when the entry returns another result than the recording. It then
  has `recorded_returned` and `returned`, each `{"ok":true}` or `{"error":"text"}`.
- `error`. The changed program stops with a run-time error.
- `not_runnable`. It has `reason`.

A run reports only its first difference. A run that is `same` can still compute different
values that never reach an effect call such as `print` or `file_write`.

Rift replays only current traces. A trace is stale when the committed program differs from the
program it was recorded on. Rift skips stale traces and counts them in `stale_traces`. Set
`include_stale: true` to replay them too; their runs have `stale: true`.

Rift replays at most 20 traces and at most 50 MiB of trace text. It counts the others in
`skipped_traces`. The replays have 60 seconds in total. If they run out of time, `behavior` has
`timed_out: true` and only the runs that finished. If the changed code has errors, `behavior` is
`{"runnable": false, "errors": N}`. If the dry run has conflicts, `behavior` is `null`.

Changes are `replace`, `add`, `remove`, `rename`, `change_signature`, and `write_file`.
A `rename` changes every reference in every module. Use `write_file` to create a file or to change
`module` and `import` lines; it is slower than the other changes. One transaction
cannot contain `write_file` together with `rename` or `change_signature`.

### Changing a function's signature

Use `change_signature` to change a function's parameters, return type, or effects.
When the function has callers, Rift does this in one transaction:

1. It keeps the current definition as `name_v1` (the first free `_vN`), marked
   `replaced_by name`.
2. It points every existing caller at `name_v1`, so they keep the old signature and
   behavior.
3. It gives `name` the new text.

Move callers individually with `replace` or ask `rift_migrations` for an edit.
For example, pass `{"plan":"util.double_v1","append":1}` to add a final
argument of `1` to each direct call of the old function. Omit `append` to
keep the arguments. The extra value can be an integer, Boolean or text.
The tool checks all caller changes in one dry run. It leaves the old function
in place. Inspect `preview`. If `edit` is present and non-null, review its
replacement text and pass the object to `rift_edit` to apply it. Each caller
has a revision check. Repeat the plan after a conflict. The tool refuses to
append arguments to function references or to create a direct recursive call.
A successful check does not prove that behavior stays the same.
 A change may
not add a call to an old version unless it sets `allow_old_versions: true`.
`rift_migrations` lists each old version and its remaining callers. When an old version
has no callers, remove it.

Only functions have versions. Change a type with `replace`.

Every committed change is first saved in `.rift/wal.log`, then written to the files
and recorded in `.rift/journal.jsonl`. A transaction is committed when the disk has
stored its log record. A transaction that fails before that changes nothing. After a
crash or a power loss, the next start writes every committed file again, so the files
are all old or all new. If the log is damaged before a complete commit, Rift does not
open the project and changes nothing; the message says where. If a file had text that
Rift did not write, Rift keeps a copy in `.rift/recovered/<commit>/` before it replaces
the file, and the journal lists it.
A `rift_edit` result can have `warnings`: the change is committed, but something after
the commit point failed. Read each warning.
Rift picks up changes that people or git make to the files, and keeps revisions across
restarts in `.rift/state.json`. A definition changed while Rift was not running gets a
new revision.

Each `replace` or `add` holds one or more definitions (with no `module` or `import` header). Paths must stay inside the project;
Rift does not follow symbolic links, including for `.rift`. The prelude cannot be edited.
A `write_file` without a revision creates a file; Rift rejects it when the disk
already has a file at that path, also under another spelling such as `MAIN.rift`
for `main.rift`.

### Commit gates and locked laws (`.rift/policy.json`)

A project can place a `.rift/policy.json` file on disk to turn laws and proved sites into
hard commit gates for `rift_edit`. Neither `rift_edit` nor a program that `rift_run` runs
can change `.rift/`. The policy holds for an agent that has only these tools. An agent
with a shell or another way to write files can change it, so run `rift check --policy` in
CI and review changes to `.rift/policy.json` and `.rift/laws.json`:

```json
{
  "lock_laws": true,
  "block_failed_laws": true,
  "block_unproved_laws": false,
  "block_open_stops": false
}
```

- `lock_laws`: rolls back any transaction that modifies, renames, or removes an existing
  `law` definition (including through `write_file` or a sibling `rename`). Adding a new
  law and editing non-law definitions stay allowed. `.rift/laws.json` records the laws, and
  `rift_edit`, `rift check --policy`, and `rift verify` also refuse a law that differs from
  the record, such as one changed on disk. `rift policy lock` writes the record.
  Only the text of the law is locked: an edit of a function that the law calls, also in
  its `requires`, can make the law say less. Write the condition in the law itself.
- `block_failed_laws`: rolls back any transaction while any law fails (`LAW001`, `LAW002`,
  `LAW006`). Also available per transaction as `reject_failed_laws: true` on `rift_edit`.
- `block_unproved_laws`: rolls back any transaction while any law is not statically
  `proved`. Also available per transaction as `reject_unproved_laws: true`.
- `block_open_stops`: rolls back any transaction while any stop site in the project is
  `open` or `fails` (or while errors prevent deciding stops). Also available per
  transaction as `reject_open_stops: true`.
- `allow_run_process` and `allow_run_ffi`: let a program that `rift_run` runs start
  processes or call C. Both are off without a policy. A program with either can change
  every file of the project, the policy included.

`rift_status` reports the active `policy` and locked `packages` (name, hash, file count,
effects, and `extern "C"` bindings from `rift.lock`). An invalid `.rift/policy.json` fails
closed, and so does a missing one while `.rift/laws.json` exists.

Rift formats every text it commits, so you do not need to format code. The format:

- Two spaces of indent for each line of open brackets above.
- One space around operators and after `,` and `:`.
- One blank line between definitions.
- Line breaks stay where you put them, because a line break ends a statement.

`rift fmt` formats files that people edit. One Rift process opens a project at a time;
the daemon holds `.rift/lock`. A daemon that starts while another process holds the
lock waits up to 30 seconds for it, so a session can start a new daemon while the old
one stops. `rift daemon` exits with status 3 when another daemon serves the project.

`rift_run` runs the program in its own process. The program cannot write, create, or
remove the project's `.rift` directory, `.rift` files, `rift.json`, or `rift.lock`; use
`rift_edit`. It cannot start processes or call C unless `.rift/policy.json` sets
`allow_run_process` or `allow_run_ffi`. `sandbox` adds more limits to one run. With a
limit on files, the network, or the environment, name `process` and `ffi` in
`sandbox.allow_effects` too. The program can still write other files, in the project and
outside it, unless `sandbox.fs_root` names the one directory it may use or
`sandbox.deny_effects` names `fs`. `rift_run` reports a nonzero
`exit_status` even if the program made no `Err`. The working directory is the
project root, so a relative path in `file_read` or `process_run_in` starts
there. `timeout_ms` (default 60000, at most 600000) stops the program and every
process it started, except one that left both its parent and its process group; the result then has `timed_out: true` and the output up to
that point. `output` holds at most 64 KiB of what the program printed, and
`stderr` holds what it wrote with `eprint`. `record: true` writes a trace and
returns its path as `trace_file`; pass that path as `replay` to run it again.
`stdin` is the text the program reads with `read_line`; without it the program sees
the end of input at once. `args` is a list of strings passed to `program_args()`; the
default is an empty list. `tasks` is the most threads the program's tasks run on, as
`rift run --tasks`; the default is the number of cores, and a replay uses 1.
Other sessions can read and edit while a program runs; the program runs the
code as it was when the call arrived.

## Standalone scripts

Run a short program without a project. Use `-e CODE` or `--eval CODE` for
inline source. Use `-` to read source from standard input until EOF.
If the program needs to read standard input, give the source with `-e` or a file.

```sh
rift run -e 'print("hello")'
printf '%s\n' 'print("hello")' | rift run -
rift run examples/greet -- Ada Lin
rift check -e 'print("hello")' --json
```

`run`, `check`, `stops`, and `trace` accept one file, inline source, or standard
input as a script. A script can start with built-in module imports.
Put each import on its own line before the statements. Rift checks the
statements as the body of `script.main() -> Unit`. Use `print` for output.
Use `match` to handle a `Result`. For `?` on a `Result`, write a module with
an explicit `main` that returns `Result<Unit, Text>`.

Scripts can use all application effects except `ffi`. The usual run limits,
sandbox options, recording, and replay apply. For example,
`rift run --deny-effect process -e 'print("hello")'` blocks child processes.

On systems with `env -S`, start an executable file with this line.

```text
#!/usr/bin/env -S rift run --script
```

Put `rift` on your executable search path. Use `chmod +x examples/greet` if needed.
Then run `./examples/greet Ada Lin`. Put CLI options before `--script FILE`.
Rift passes every argument after the file to `program_args()`, including
`--help` and `--`. With a plain file path or `-e`, use `--` before arguments.

Source that starts with `module` keeps the normal module rules.
Directories and multiple files require modules. Use project files for
`check --policy`. Use modules for `build`, `fmt`, and project tools.

## Batch runs

Use `rift run --batch` to call the same program with different inputs.
Give a file, a project directory, or inline source with `-e`. Send one JSON
object per line on standard input. Rift writes one JSON reply per line.
It flushes each reply before it reads the next request.

```sh
printf '%s\n' '{"args":["Ada"]}' '{"args":["Lin"]}' | rift run --batch examples/greet
```

The first reply contains `"output":"Hello, Ada!\n"`. The second contains
`"output":"Hello, Lin!\n"`. All request fields are optional.

| Field | Value |
|---|---|
| `args` | Array of strings for `program_args()`. The default is an empty array. |
| `stdin` | Text for the program to read. The default is empty input. |
| `record` | Set to `true` to get the trace text in `recorded`. |
| `replay` | Trace text from a previous run. Send this field alone. |

Use these fields in place of `-- ARG...`, `--record FILE`, or `--replay FILE`.
The CLI reserves standard input for requests. Each run gets a fresh step
budget, timeout, and output buffer. Sandbox options apply to every live run.
External changes such as file writes persist.

Rift reads the source files and locked packages again for each request.
It reuses the last checked workspace only when all paths and contents match.
An invalid edit returns diagnostics. It cannot run stale code.
`reused` tells you if Rift reused the workspace. `compiled_functions` counts
the functions that the JIT compiled during this request. The cache ends when
the process exits. Rift writes no compiled code to disk.

`ok` means the program returned normally. Check `exit_status` for a nonzero
status and `returned_error` for an entry that returned `Err`. The reply keeps
up to 64 KiB of program output. Check `output_truncated` for omitted bytes.
`eprint` writes to standard error. A bad request or program error gives
`"ok":false`. The next request can still run. Close standard input to finish.
The batch exits with status 1 if any request failed or returned a nonzero status.

## Files and modules

A module file starts with `module <name>`, then `import` lines, then definitions.

```rift
module inventory
import pricing
```

- Module names use lower_snake_case.
- A line `proved` after the module name asks for proof in this file: each site in it
  that is not proved is `STP001` (see "Proved sites"). `proved` is a word only there.
- A line `profile system` (or `profile app`, the default) after the module name selects the
  module's execution profile (`profile` and `proved` may appear in either order). A
  `profile system` module has no GC or runtime-managed heap: `Text`, `List`, `Map`,
  `Task`, `Channel`, sockets, and function values are forbidden (`SYS001`); only
  `profile system` functions and zero-allocation numeric / `Bytes` read / `c_*` prelude
  functions may be called (`SYS002`, while `app` modules may freely call `profile system`
  functions); only `effects { ffi }` is allowed and `spawn` / `select` are forbidden
  (`SYS003`).
- A record declared with `repr(C) record { ... }` has standard C99/LP64 struct layout
  (no type parameters, at least one field, and every field must be `Bool`, `U8`, `I32`,
  `U32`, `I64`, `U64`, `F64`, a nominal wrapper over one, or another `repr(C)` record;
  `SYS004`).
- A type declared with `linear` (`type Handle = linear nominal U64`, `type Buf = linear repr(C) record { ... }`)
  is a linear resource: every value of that type (or any type containing it) must be used
  exactly once — passed to a consuming function, returned, or discharged with `consume name`
  inside the type's defining module (`SYS005`). Reading a non-linear field (`h.value`,
  `b.ptr`) borrows the value without consuming it.
- A function parameter declared with `inout` (`function bump(inout x: I64) -> Unit`) is a
  second-class exclusive mutable reference passed as `bump(inout v)` (`SYS006`): `v` must be
  a mutable `var` or `inout` parameter, cannot alias another `inout` argument in the same
  call, and a later argument of that call cannot change it (`put(inout r, next(inout r))`
  is an error: write `const n = next(inout r)` before the call). Functions with `inout`
  parameters cannot be used as function values or passed to `spawn`. Passing a `linear` value as `inout` mutably borrows it without consuming it, and
  `--freestanding` compiles `inout` parameters to zero-copy C pointers (`T *`).
- Several files can declare the same module.
- Use an item from another module as `pricing.total(...)` or `pricing.Price`.
  You must import the module first.
- Items in the `prelude` module are visible everywhere without an import.

Every top-level definition starts at column 0 with `type`, `function`, `law`, or
`extern "C"`. Nothing else starts at column 0. Indent everything inside a definition.
The prelude also uses bare `extern function`; a bare `extern` without `"C"` is an error
anywhere else (`EXT001`).

## Types

Built-in types: `Unit`, `Bool`, `Text`, `Bytes` (see "Bytes"), `F64`, `I32`, `I64`, `U8`,
`U32`, `U64`, `Option<T>`, `Result<T, E>`, `List<T>`, `Map<K, V>`, `Task<T>` (see "Tasks").

A map key type is `Bool`, `Text`, `Bytes`, an integer type, or a nominal type over one of
those. A type parameter can be a key type in a signature, but `map_empty` needs a
concrete key type. A nominal key type is checked where a map is created, at
`map_empty`, not in signatures or type declarations.

There are no implicit conversions. `I64` and `U32` do not mix.

### Records

```rift
type Item = record {
  id: ItemId
  name: Text
  stock: U32
}
```

Build a record with every field: `Item { id: i, name: "Desk", stock: 3 }`.
Read a field with `item.stock`. Records cannot change; build a new one instead.
`Item { ..item, stock: 0 }` copies `item` and changes the fields written after it.
The record to copy comes first and is evaluated first.

### Unions

```rift
type ReadError = union {
  Missing
  Unavailable(Text)
}
```

Build a value with the union name: `ReadError.Missing`, `ReadError.Unavailable("busy")`.

### Nominal types

```rift
type ItemId = nominal I64
```

A nominal type is a distinct type over another type. Build it with `ItemId(42)`.
Read the inner value with `id.value`.

### Refined integers

A refined type names an inclusive range of `I64`, `I32`, `U32` or `U8` values.
Both bounds must fit the base type. For example, `type Percent = refined U8(0, 100)`
accepts a `U8` and exposes a `U8` through `.value`.
The bounds must be integer literals. The lower bound can equal the upper bound.

```rift
type Port = refined I64(1, 65535)

function port_number(n: I64) -> I64 {
  match Port(n) {
    Some(p) => return p.value
    None => return 0
  }
}
```

`Port(n)` evaluates `n` once and returns an `Option<Port>`.
It returns `Some` for 1 and 65535. It returns `None` for 0 and 65536.
The type checker keeps `Port` distinct from `I64` and other named types.
Use `.value` to get the integer. Arithmetic on this integer returns an ordinary integer.
Call `Port` again to check a result.

After a successful constructor match, `rift stops` can use the bounds of the value.
For example, it can prove that `100 / p.value` has a nonzero divisor in the `Some` arm.
The prover can also follow one direct call to a small, pure helper.
It checks the possible return values of the helper. The helper can return the refined
integer directly, in `Some`, or in `Ok`. For example, the check in `parse_port` proves
the precondition of `divide` below.

```rift
function parse_port(raw: Text) -> Option<Port> {
  return Port(int_of_text(raw)?)
}

function divide(p: Port) -> I64
requires p.value > 0
{
  return 100 / p.value
}

function calculate(raw: Text) -> Option<I64> {
  const p = parse_port(raw)?
  return Some(divide(p))
}
```

The prover does not assume that an external caller checked the range.
In `divide`, the `requires` clause proves the divisor is positive.
An early return for invalid inputs also works. The proof applies to the value
that passed the check. Replacing a variable or record field can change its bounds.

A generic helper can also compare an index with the length of a list.
The lower bound comes from `Index`. The guard proves the upper bound for `xs`.

```rift
type Index = refined I64(0, 9223372036854775807)

function index_for<T>(xs: List<T>, n: I64) -> Option<Index> {
  if n >= list_length<T>(xs) { return None }
  return Index(n)
}

function read(xs: List<I64>, n: I64) -> Option<I64> {
  const i = index_for<I64>(xs, n)?
  return Some(xs[i.value])
}
```

The proof applies to the list that the helper checked. Access to another list
still needs a check.

Generated JavaScript bindings check inputs and throw `RangeError` outside the range.
Raw C and WebAssembly callers must check values before passing them as refined types.
Range declarations do not support type parameters or `linear`.

### Generic types

```rift
type Pair<A, B> = record {
  first: A
  second: B
}
```

Write the type arguments when you build one: `Pair<I64, Text> { first: 1, second: "a" }`.

## Functions

A single expression can follow `=>` in a named function or a function value.
Rift checks it as a return statement. Use braces for a body with statements.

```rift
function double(n: I64) -> I64 => n * 2
function doubles(xs: List<I64>) -> List<I64> =>
  list_map(xs, fn(n: I64) -> I64 => n * 2)
```

```rift
/// Removes one unit from stock.
function remove_one(item: Item) -> Result<Item, ReadError>
requires item.stock > 0
ensures true
{
  if item.stock == 0 {
    return Err(ReadError.Missing)
  }
  return Ok(Item { id: item.id, name: item.name, stock: item.stock - 1 })
}
```

- Every parameter has a type. The return type is required; use `-> Unit` for none.
- The signature order is return type, `effects`, `handle`, `requires`, `ensures`, `example`,
  `replaced_by`, body.
- `replaced_by name` marks an old version of the function `name` in the same module.
  `change_signature` writes it for you.
- `requires` and `ensures` take `Bool` expressions. `ensures` can use `result`.
  They are checked on every call. A false condition stops the program.
- A named function that is not generic is also a value; see "Function values".
- There are no methods. Write `total(order)`, not `order.total()`.
- There is no overloading. Each name means one function.
- `///` lines above a definition are its documentation.

### Examples

```rift
function clamp(value: I64, low: I64, high: I64) -> I64
requires low <= high
example clamp(5, 0, 10) == 5
example clamp(-3, 0, 10) == 0
example clamp(99, 0, 10) == 10
{
  if value < low {
    return low
  }
  if value > high {
    return high
  }
  return value
}
```

An `example` line is a `Bool` expression that must be true. `rift check` and `rift_edit`
run the examples.

- An example cannot read the parameters or `result`. It can use the functions and types
  that the module can see.
- An example cannot use effects (`EXA003`). A function with effects can have no example
  that calls it.
- An example must call its function (`EXA004`).
- An example cannot use `?`, except inside a function value written there.
- An `extern` function cannot have examples.

Rift runs the examples of a function when the function and every definition it uses have
no errors. Each example can take 1,000,000 steps. The result of an example is one of:

- True: no diagnostic.
- False: `EXA001`. When the example compares two numbers, `Bool`s, or `Text` values,
  the notes give each value, such as `left: 4` and `right: 5`. Each value is cut to 200
  characters.
- Stopped by a run-time error or the step limit: `EXA002`. The notes give the call
  stack, innermost call first, at most eight calls.

Rift keeps the results. It runs the examples of a function again only when the text of
the function, or of a definition the function uses, changes.

### Generic functions

```rift
function identity<T>(value: T) -> T
{
  return value
}
```

Calls may omit type arguments when every type parameter can be inferred from the
arguments or the expected return type: `identity(5)`, `list_push(items, x)`,
`map_get(m, key)`, `const m: Map<Text, I64> = map_empty()`. Explicit type arguments
(`identity<I64>(5)`) are always accepted and are required when a type parameter cannot
be determined from context (`TYP003`).

### Function values

```rift
function adder(n: I64) -> fn(I64) -> I64
{
  return fn(x: I64) -> I64 {
    return x + n
  }
}

  // The lines below are from inside a function body.
  const add2 = adder(2)
  const five = add2(3)
  const shown = list_map<I64, Text>([1, 2], text_of_int)
  const big = list_filter<I64>(items, fn(x: I64) -> Bool { return x > 10 })
  const log = fn(line: Text) -> Unit effects { io } {
    print(line)
  }
```

- A function type is `fn(I64, Text) -> Bool`. A function with effects has them on
  the same line: `fn(Text) -> Unit effects { io }`. An `effects` clause on the next
  line belongs to the enclosing function's signature.
- A function value is `fn(name: Type, ...) -> Type { ... }`, with the same body
  rules as a function: it returns on every path, and its calls need its effects.
- A function value can read the constants, parameters, and pattern bindings of the
  code around it. It copies them when it is created. It cannot read or change a
  `var` (`CLO001`); copy the value to a `const` first.
- Call a function value in a variable or parameter: `f(x)`. Calling it needs its
  effects.
- A named function that is not generic is a value: `text_of_int`, `util.triple`. To
  pass a generic function, wrap a call: `fn(x: I64) -> I64 { return identity<I64>(x) }`.
- A function value with fewer effects fits where more are allowed.
- Function values cannot be compared with `==`.
- `break` and `continue` inside a function value affect only loops inside it.

### Effects

A function that does I/O lists its effects. The effects are
`io`, `net`, `fs`, `clock`, `random`, `env`, `process`, and `ffi`.

```rift
function report(item: Item) -> Unit
effects { io }
{
  print(item.name)
}
```

A function without `effects` is pure. A function can only call functions whose
effects it also lists. Error `EFF001` includes a repair that adds the effect.

A function that takes a function can have the effects of that function. Write
`..name` in its `effects` clause, where `name` is a parameter with a function type:

```rift
function each<T>(items: List<T>, f: fn(T) -> Unit) -> Unit
effects { ..f }
{
  for item in items {
    f(item)
  }
}
```

A caller needs the effects of the function it passes. `each<I64>(xs, quiet)` needs no
effects when `quiet` has none, and `each<I64>(xs, say)` needs `io` when `say` has `io`.
The clause can mix names and spreads: `effects { io, ..f, ..g }`. Inside the function,
`f` can be called, also through a `const`, and passed as the argument for another
spread parameter. It cannot be returned, stored, or passed where a function type
without `..` is expected (`TYP001`), and a function value written inside the function
cannot call it (`EFF001`). A function with a spread parameter is not a function value
(`TYP004`). `rift_search` with an `effect` matches the listed effects only, so it does
not find a function whose clause is just `..f`. A spread is not allowed in a function type or on a function value.

### Static effect handlers

Use `handle` to replace a prelude effect operation or a Rift function with effects.
You can qualify either name, as in `handle db.read = fixtures.read`.
The checker resolves the replacement at compile time.

```rift
function fixed_time() -> I64 { return 1700 }

function timestamp() -> I64
handle now_ms = fixed_time
example timestamp() == 1700
{
  return now_ms()
}
```

Here `timestamp` calls `fixed_time`. It needs no clock access.
The replacement can use effects if the calling function declares them.
Record and replay see only the effects that run.

Write one clause per operation after `effects` and before `requires`.
Use a local function name or a qualified name such as `fixtures.fixed_time`.
The replacement must be a different Rift function with the same parameter and return types.
Both signatures must have fixed effects, no type parameters, and no `inout` parameters.
The clause applies to direct calls and function values in this definition.
Pass the operation as a function value to use the replacement in another function.

```rift
function service(clock: fn() -> I64) -> I64
effects { ..clock }
{ return clock() }

function test_service() -> I64
handle now_ms = fixed_time
example test_service() == 1700
{ return service(now_ms) }
```

Here `service` receives `fixed_time`. It can pass that function to other helpers.
A direct call to `now_ms()` inside `service` would still use the real clock.
Each function uses its own handler clauses.

## Tasks

```rift
function total(left: List<I64>, right: List<I64>) -> I64 {
  const a = spawn sum(left)
  const b = spawn sum(right)
  return wait<I64>(a) + wait<I64>(b)
}

function fetch_all(paths: List<Text>) -> List<Text>
effects { fs }
{
  var tasks: List<Task<Text>> = []
  for p in paths {
    tasks = list_push<Task<Text>>(tasks, spawn read(p))
  }
  var out: List<Text> = []
  for t in tasks {
    out = list_push<Text>(out, wait<Text>(t))
  }
  return out
}
```

```rift
extern function wait<T>(task: Task<T>) -> T
extern function cancel<T>(task: Task<T>) -> Option<T>
```

- `spawn f(args)` makes a task that runs the call `f(args)`. Its type is `Task<T>`, where
  `T` is the result type of `f`. The arguments are evaluated where `spawn` is written, in
  order. The `spawn` does not run the call: it puts the task on the run's queue, and the
  code after it goes on.
- `f` is a named function with a body, generic or not. A function value or a constructor
  is `TSK002`, a prelude function of the runtime is `TSK003`, and a function with
  `..name` in its effects is `TSK004`. Write a function that makes the call, and spawn
  that function.
- `wait<T>(task)` returns the result of the task's function. When the task has not
  started, the `wait` runs it first, on the waiting thread. When the task runs on another
  thread, the `wait` waits until it finishes. Waiting for a task again returns the same
  value. Waiting for a task that was stopped by `cancel` stops with
  `waited for a task that was cancelled`.
- `cancel<T>(task)` stops `task` and every descendant task spawned under it at any depth,
  and waits until `task` and every descendant have ended and dropped their values,
  sockets, timers, and child processes. A cancelled task stops before starting if pending,
  at any wait (`receive`, `send`, `receive_within`, `wait`, `cancel`, `select`,
  `sleep_ms`, `net_*`, `udp_*`, `tls_*`, `process_run`, slow `fs`), or at its next
  step-chunk check; it unwinds cleanly with no error printed. `cancel` returns `Some(v)`
  if `task` finished before cancellation reached it, `None` if `task` was cancelled, or
  propagates `task`'s run-time error if `task` failed first. Calling `cancel` twice on
  the same task returns the same answer twice. Cancelling the current task or an ancestor
  ends the caller immediately at `cancel`. Combine `select`, `after`, and `cancel` for
  task timeouts:

  ```rift
  select {
    wait<T>(job) as r => { return Some(r) }
    after 100 => { return cancel<T>(job) }
  }
  ```

  Traces record cancelled tasks (and the exact step count they reached), so recordings
  with `cancel` replay identically on 1, 2, or more threads.
- `spawn f(args)` needs the effects of `f`, as a call does. A function that spawns only
  pure functions is pure.
- A task is a value like any other: a local, a parameter, a function's result, a record
  field, a case's value, a list element, a map value, a type argument, a message on a
  channel, and a value that a function value captures. Copying it gives the same task,
  and every copy can be waited or cancelled, as many times as you like, from any task.
- Tasks cannot be compared, ordered, or used as map keys, and a law cannot take one.
- A task that is never waited or cancelled is `LNT006`. The repair adds the `wait`. A
  `spawn` that stands alone as a statement is `TYP011`, with the same repair.
- A type named `Task` in a module hides the built-in type in that module.

A task that no `wait` runs is run by a thread that has no other work. Every task runs to
its end before the program ends, also the tasks that are never waited for.

A task that computes for a long time does not stop the others. With more than one thread,
`rift run` takes a task off its thread after 10 ms when another task is ready there or a
spawned task has not started. With `--tasks 1`, and in a program whose `main` has the `ffi`
effect, a task leaves its thread only when it waits. There, `sleep_ms(0)` in a long loop lets the
tasks that are ready go on.

With `--tasks 1` the tasks run in one order. A task runs at the first `wait` for it, and
when `main` returns, the tasks that nobody waited for run in the order of their
`spawn`s, each followed in the queue by the tasks it spawns. A task that must wait in a
channel operation leaves the thread (see "Channels" for the full order), and so does a
task in a waiting effect while other tasks wait to run (see below). So two runs of
a program whose effects give the same results print the same output, record the same
trace, and count the same steps.

```rift
function say(text: Text) -> I64
effects { io }
{
  print(text)
  return 1
}

function main() -> Unit
effects { io }
{
  const a = spawn say("A")
  const b = spawn say("B")
  const c = spawn say("C")
  print("main")
  print(text_of_int(wait<I64>(b) + wait<I64>(a)))
}
```

On one thread this prints `main`, `B`, `A`, and `2`, then `C` after `main` returns
(`LNT006` warns that `c` is never waited).

With more threads (the default), tasks run on up to that many threads at once. A task
that waits leaves its thread, which runs other tasks meanwhile. When the tasks do not
use channels, each task makes the same effects in the same order, gets the same results,
and ends with the same value or the same error as on one thread, and the program counts
the same steps. Only the order of effects between tasks can differ: the output of tasks
that print can come in another order. With channels, which task gets a value can also
depend on how the threads ran. A trace records the order of the run, and a replay of it
writes the output in that order.

Slow effects overlap. While one waits for the world, its task leaves its thread, and the
other tasks run and make effects, slow ones too. There are two kinds:

- Waiting effects: `read_line` and `read_stdin_within` (of real input, not the `stdin`
  text of `rift_run`), `process_run`, and `process_run_in`. Their task leaves its thread
  whenever other work exists, on every thread count, `main` included: with `--tasks 1`, a
  task that was spawned and has not started runs while `main` waits for a line, raw input,
  or a process. A server whose `main` waits for input and spawns a task per request
  therefore serves on one thread too.
- The `fs` effects, `file_read_bytes`, `file_write_bytes`, and `file_append_bytes`
  among them. Their task leaves its thread with more than one thread from the
  first `spawn`, and with `--tasks 1` from the first time a task waits (in a channel
  operation, for a task that waits, or in a waiting effect).

When nothing else could run, as in a program that never spawns, each effect runs on the
task's own thread. Output is not kept back while the program waits for the world: what
was printed goes out before a waiting effect starts, and before the run sleeps until a
slow effect ends. The other effects (`print`, `print_raw`, `eprint`, `set_exit_status`, `term_size`,
`term_raw_enter`, `term_raw_exit`, `program_args`, `env_get`) never wait, and run one at a
time. The order in which slow
effects end is the world's. What stays fixed: each task makes its own effects in its
order, and a task whose effect ended goes to the end of the queue of ready tasks. With
`--tasks 1` and no slow effect in flight, the run keeps the one order above.

A task that waits on the network (`net_accept`, `net_connect`, `net_read`, or
`net_write` that cannot go on yet) leaves its thread whenever other work exists, as a
waiting effect does, and costs no thread while it waits: one thread of the process waits
for every socket (`kqueue` on macOS, `epoll` on Linux) and makes the task ready when its
socket can go on. So a server holds thousands of idle connections on `--tasks` threads.
In a program in which nothing else could run, the task waits on its own thread, and
Ctrl-C still ends the program. A task that waits on the network does not wait in the
sense of every task waiting: the run goes on. Output is written before the run sleeps
while tasks wait on the network, as for slow effects.

When `main` returns while tasks wait on the network and nothing else can go on, the run
does not wait for them: it stops with the run-time error `the entry returned while tasks
waited on the network`, which lists each waiting task as `every task is waiting` does
(`task 1 waits on the network in `net_accept``), by task id. A server's `main` waits for
its accept task, or accepts in `main` itself. When `main` stopped with a run-time error
or returned `Err`, the run stops the tasks that wait on the network in the same way and
ends with `main`'s error. A task whose wait the end of `main` lets go on is not listed
when the system reports the change in time: when `main`'s return drops the other end of
a connection, the task reads the end of the stream and runs to its end. Each time no
task runs, the run looks at the sockets the tasks wait on, and it stops when it sees no
change for 100 ms. The system can report a change later than that, also one that
`main` made, such as a close on a loaded machine: then the task is listed. A recording
keeps the list, and a replay lists the same tasks on any thread count. A program whose
result must not depend on this closes its connections and waits for the tasks that read
them before `main` returns.

When the run stops (the step limit, a panic, a replay that diverged), every socket the
run made is closed, and each task that waits on the network leaves at once.

`sleep_ms(ms)` waits at least `ms` milliseconds. The task leaves its thread and costs
no thread while it sleeps, on any number of threads: the thread that waits for the
sockets keeps every timer of the process, on a clock that never goes back. With
`--tasks 1` the tasks that were spawned run while `main` sleeps. A sleep can last
longer than `ms`: the task is made ready when its time came and then waits for a
thread.

- `ms` of 0 or less does not sleep. The task gives up its thread once: it goes to the
  end of the queue of ready tasks, and the tasks before it run first. A task that has
  not started is not in that queue; with `--tasks 1` it runs when another task waits
  or `main` returned. When no other task can run yet (`--tasks 1` before any task
  waited, or more threads before the first `spawn`), the call returns at once.
- A task that sleeps does not wait in the sense of every task waiting, and a run whose
  `main` returned well goes on until the sleeps end: a sleep always ends, so it never
  gives `the entry returned while tasks waited on the network`. When `main` stopped
  with a run-time error or returned `Err` and nothing but sleeping tasks and tasks that
  wait on the network is left, the run stops at once and ends with `main`'s error.
- A sleep too far for the clock (more than about 292 years of milliseconds, such as
  the largest `I64`) never ends. Its task waits as a task that waits for a message
  nobody sends: the run does not go on for it after `main` returned, and when no other
  task can go on the run stops with `every task is waiting`, which lists it
  (`task 1 waits for a time in `sleep_ms``). It has no line in a trace, and a replay
  waits and stops the same way.
- When the run stops (the step limit, a panic, a replay that diverged), every sleep
  ends at once. `timeout_ms` of `rift_run` and Ctrl-C end the process.
- Output is written before the run sleeps while tasks sleep.

When the run stops (the step limit, a panic, a replay that diverged) while slow effects
wait, it does not wait for them. A process that `process_run` started is killed. Any
other call goes on and its result is dropped: a `read_line` that waits keeps waiting on
a thread of its own after the run ended, and drops the line it then reads. An effect
that runs on its task's own thread (nothing else could run) runs to its end, and the
run stops after it.

A run-time error in a task does not stop the program. The `wait` for the task stops it
with that error (see "Run-time errors"). The error of a task that is never waited is
lost. A run-time error that stops `main` stops the program after every task ran to its
end. The calls of a task count toward the program's nested calls from its `spawn`,
wherever it runs, and its steps toward the program's steps. When the steps run out
inside a task, the program stops there, with the task's frames, the line of its
`spawn`, and the frames of the tasks that wait for it on the same thread. On more than
one thread the error names the task that found no steps left, and `--tasks 1` gives the
exact place. A replay whose program no longer matches its trace stops at the effect
where it differs, with the same frames.

## Channels

A channel passes values from tasks to tasks, first in, first out.

```rift
function feed(jobs: Channel<I64>, n: I64) -> I64 {
  for i in list_range(1, n + 1) {
    send<I64>(jobs, i)
  }
  close<I64>(jobs)
  return n
}

function worker(jobs: Channel<I64>, results: Channel<I64>) -> I64 {
  var done = 0
  var going = true
  while going {
    match receive<I64>(jobs) {
      Some(n) => {
        send<I64>(results, n * n)
        done = done + 1
      }
      None => {
        going = false
      }
    }
  }
  return done
}

function main() -> Unit
effects { io }
{
  const jobs = channel<I64>(16)
  const results = channel<I64>(16)
  const fed = spawn feed(jobs, 100)
  var workers: List<Task<I64>> = []
  for _ in list_range(0, 4) {
    workers = list_push<Task<I64>>(workers, spawn worker(jobs, results))
  }
  var sum = 0
  for _ in list_range(0, 100) {
    match receive<I64>(results) {
      Some(r) => {
        sum = sum + r
      }
      None => {
        print("results closed")
      }
    }
  }
  var done = 0
  for w in workers {
    done = done + wait<I64>(w)
  }
  print(text_of_int(wait<I64>(fed)) + " jobs, " + text_of_int(done) + " done, sum " + text_of_int(sum))
}
```

This prints `100 jobs, 100 done, sum 338350` on any number of threads.

```rift
extern function channel<T>(capacity: I64) -> Channel<T>
extern function send<T>(channel: Channel<T>, value: T) -> Unit
extern function receive<T>(channel: Channel<T>) -> Option<T>
extern function close<T>(channel: Channel<T>) -> Unit

extern function receive_within<T>(channel: Channel<T>, ms: I64) -> Result<Option<T>, Text>
effects { clock }

function timed_out() -> Text
```

- `channel<T>(capacity)` makes an empty channel that holds up to `capacity` values
  (`capacity` 0 makes an unbuffered rendezvous channel whose sends wait until a receiver
  is waiting). A negative capacity is a run-time error, and `CHN002` when it is a literal.
- `send<T>(c, v)` puts `v` at the end. It waits while the channel holds `capacity`
  values. A `send` to a closed channel is a run-time error, also a `send` that waits
  when the channel closes.
- `receive<T>(c)` takes the first value, as `Some(v)`. It waits while the channel is
  empty and open. On a channel that is closed and empty it gives `None`.
- `close<T>(c)` closes the channel. The values already in it can still be received.
  Closing a closed channel is a run-time error.
- `receive_within<T>(c, ms)` is a `receive` that waits at most `ms` milliseconds:
  `Ok(Some(v))` for a value, `Ok(None)` on a channel that is closed and empty, and
  `Err(timed_out())` when neither came in time. `timed_out()` is the text `timed out`,
  the same for every call with a time limit: compare with the name
  (`e == timed_out()`). With `ms` of 0 or less the call does not wait: it gives what is
  there now, or `Err(timed_out())`. A limit too far for the clock (more than about 292
  years of milliseconds, such as the largest `I64`) is no limit: the call is a
  `receive`, and counts as one when every task waits. A call that timed out took nothing: the next
  `receive` gets the next value, and no value is lost or received twice. When the time
  ends as a value comes, the call returns one of the two: the value, which is then out
  of the channel, or `Err(timed_out())`, and the value stays in it. It needs the
  `clock` effect. A task that waits in it does not wait in the sense of every task
  waiting, and the run waits for it after `main` returned, as for a `sleep_ms`.
- A channel is a handle: copying it, or passing it to a `spawn`, gives the same channel.
  A channel can be anywhere a task can be, so a request can carry the channel for its
  answer. `T` can be any type, also `Task<U>` and `Channel<U>`.

  ```rift
  type Ask = record {
    key: Text
    reply: Channel<I64>
  }

  function ask(asks: Channel<Ask>, key: Text) -> Option<I64> {
    const reply = channel<I64>(1)
    send<Ask>(asks, Ask { key: key, reply: reply })
    return receive<I64>(reply)
  }
  ```

- Channels cannot be compared, ordered, or used as map keys, and a law cannot take one.
- The channel functions need no effect, as `wait` needs none. Each `send`, `receive`, and
  `close` counts one step, and so does `channel`.
- A channel that no value refers to is freed with the values in it. Values are reference
  counted, and unreachable cycles through channels or tasks — such as a value sent on a
  channel that holds that same channel (`type Msg = record { back: Channel<Msg> }`), or a
  task whose result holds a child task or channel referring back to it — are reclaimed
  automatically by a handle-scoped cycle collector both while a long-running service runs
  and when the run ends. A `Listener` or a `Conn` in a cycle is closed when its cycle is
  collected or when the run ends, however it ends.
  A channel that holds a task whose call has not started and takes that channel as an
  argument is freed: the call starts while the run goes on, and a run that stops first
  (the step limit, an ended host) frees the calls that did not start.
- A type named `Channel` in a module hides the built-in type in that module.
- On a platform without stack switching (machine code runs on arm64 and x86_64 macOS and Linux),
  `channel` is a run-time error that says so.

A task that waits in `send`, `receive`, or `wait` leaves its thread, on any number of
threads, and the thread runs other tasks. The task goes on when a `receive` made room, a
`send` put a value in, the channel closed, or the task it waited for finished.

With `--tasks 1` the order is fixed by the program. A `spawn` puts its task at the end of
the queue of tasks that have not started. A `wait` for a task that has not started runs
it at once. When the task that runs must wait, the thread takes the first task of the
queue of ready tasks, and when that queue is empty, the oldest task that has not
started. A task becomes ready, at the end of the ready queue, when what it waits for can
go on; the task that made it ready goes on running. When `main` returns, the thread runs
the queues in the same way until no task is left.

When every task waits and none can go on, the program stops with the run-time error
`every task is waiting`, also when `main` returned and tasks still wait. A task in a slow
effect or on the network (see "Tasks") does not wait in this sense: the run goes on until
the effect ends or the socket can go on.
The error lists
each waiting task by its id, with what it waits for (`send`, `receive`, `wait`, or a
`select`, see "Select") and its call stack, which ends with the lines of its spawns:

```
rift: run-time error: every task is waiting
  task 1 waits to receive
    at app.worker (app.rift:5:11)
    task spawned at app.main (app.rift:12:13)
```

The entry's task is listed as `the entry`. With `--json` and in `rift_run`, the error
has `waiting`: one object per task with `task` (the id, `""` for the entry), `waits`,
and `trace`.

### Select

`select` waits for the first of several operations and runs the code written for it.

```rift
type Ask = record {
  key: Text
  reply: Channel<I64>
}

function serve(asks: Channel<Ask>, stop: Channel<Text>) -> I64
effects { io, clock }
{
  var served = 0
  var going = true
  while going {
    select {
      receive<Text>(stop) as _ => {
        going = false
      }
      receive<Ask>(asks) as got => {
        match got {
          Some(ask) => {
            send<I64>(ask.reply, text_length(ask.key))
            served = served + 1
          }
          None => {
            going = false
          }
        }
      }
      after 500 => {
        print("idle")
      }
    }
  }
  return served
}
```

- An arm is `receive<T>(channel)`, `send<T>(channel, value)`, `wait<T>(task)`,
  `net_accept(listener)`, `net_read(conn, max)`, or `udp_recv(socket, max)`, then `=>`
  and a block or one statement. Any other call is `SEL001`. `as name` after a `receive`,
  `wait`, `net_accept`, `net_read`, or `udp_recv` names the arm's result in the arm: the
  `Option<T>` the `receive` got, the result of the task, or the `Result` (`Result<Conn, Text>`,
  `Result<Bytes, Text>`, or `Result<UdpPacket, Text>`) of the socket operation. A `send`
  has no result (`SEL003`). Socket arms need the `net` effect and record/replay
  deterministically.
- `after MS` is taken when no other arm could go on in `MS` milliseconds, an `I64`. It
  needs the `clock` effect. With 0 or less it is taken at once when no other arm can go
  on. `otherwise` is taken at once when no other arm can go on, so a `select` with it
  never waits. A `select` has one `after` or one `otherwise` at most, not both
  (`SEL002`), and at least one arm (`SEL004`). A `select` with only `after` waits that
  long. The time is any `I64` expression: `after limit`, `after (a + b) * 2`.
- A loop of `select`s that never wait (`otherwise`, or `after 0`) still lets the tasks
  it polls run. With `--tasks 1` a task that is about to take such an arm without
  having waited first gives the other tasks a turn, once: each task that is ready runs
  until it waits, ends, or gives a turn itself. Then one task that has not started
  starts, the tasks that gave a turn go on in the order they gave it, and each tries
  its arms again. So several tasks that all poll this way take turns. With more threads
  the other threads run them.
- Exactly one arm runs. The operations of the other arms do not happen: no value is
  taken and none is sent. The channel and the task of each arm, the value of each
  `send`, and the time of `after` are computed once, in written order, before the
  `select` waits, whether their arm is taken or not.
- When several arms can go on, the first in written order is taken. An arm that can
  always go on (a `receive` on a closed channel, a `wait` for a task that finished) is
  then taken every time and the arms after it never are: write such an arm last, or
  leave the loop when it is taken.
- A closed channel: a `receive` arm can go on and gives `None`. A `send` arm can go on
  too, and when it is the arm taken, the program stops there with `send to a closed
  channel`.
- A `wait` arm can go on when its task finished. The `select` does not run a task that
  has not started, as a `wait` alone does: the task runs as one nobody waits for, while
  the `select` waits. When the task stopped with a run-time error, the arm stops the
  program with that error, as `wait` does.
- `select` is a statement or a value. As a value it gives the value of the arm it takes,
  by the rules of a `match` value: each arm is one expression or a block that ends in
  its value, the arms have one type (`TYP001`), and `break` and `continue` cannot leave
  the block (`LOP001`). In a statement, `break`, `continue`, and `return` work in an arm
  as in an arm of a `match` statement.

  ```rift
  const next = select {
    receive<I64>(numbers) as got => match got {
      Some(n) => n
      None => 0
    }
    otherwise => 0 - 1
  }
  ```

- The same channel can be in two arms with different operations, a `receive` and a
  `send`. Of two arms with the same operation on the same channel only the first is
  ever taken, whatever the value of a second `send`. The checker refuses the second
  when both name the channel by the same name (`SEL005`); when the names differ and the
  channel is one, the second arm is not tried. `select` is a keyword; `after`, `otherwise`, and
  `as` are words only in the head of an arm, and names anywhere else. An arm whose
  first word is `after` is the time arm, so no arm calls a function named `after`, and
  `after as => ...` takes its time from a name `as`.
- A `select` counts one step, and a `wait` arm that is taken one more.
- With no `after` and no `otherwise`, a `select` whose arms never can go on waits for
  good. When every task waits, it is listed with what each arm waits for:

  ```
  rift: run-time error: every task is waiting
    task 2 waits in a `select` (receive, send)
      at app.relay (app.rift:9:5)
      task spawned at app.main (app.rift:30:13)
  ```

  With `--json` and in `rift_run`, the task has `"waits":"select"` and `arms`, the list
  (`["receive","send"]`). A `select` with `after` does not wait in that sense, and the
  run waits for its time after `main` returned, as for a `sleep_ms`. A time too far for
  the clock (more than about 292 years of milliseconds) is no time: the `select` waits
  as one without `after`.
- With `--tasks 1` the arm taken is fixed by the program, as the order of everything
  else is, but when the time of an `after` ends as another arm becomes able to go on:
  then the first of the two that happens decides.
- On a platform without stack switching, a `select` that must wait is a run-time error
  that says so.
- A socket arm can go on when a connection, bytes, a datagram, or the end of the stream
  came, and when the socket is closed, which gives an `Err`. While another task reads the
  same socket, the arm waits for its turn. A write is no arm.

## Laws

```rift
law clamp_stays_in_range(value: I64, low: I64, high: I64)
requires low <= high
{
  const r = clamp(value, low, high)
  return r >= low && r <= high
}
```

A law states something that must hold for every input. `rift check` and `rift_edit` run
each law on generated inputs and report the first input for which it is false. A law
that passes held for the inputs that Rift tried. The checker also tries to prove each
law for every input, and says so when it can (see "Proved laws").

- A law has parameters, `requires` lines, and a body that returns `Bool`. It has no
  return type, type parameters, `effects`, `ensures`, `example`, or `replaced_by`.
- A law's name is in its module, like a function's name. Nothing can call a law or use it
  as a value (`LAW005`).
- A law cannot use effects (`LAW003`).
- A parameter type is `Bool`, `Unit`, an integer type, `F64`, `Text`, `Bytes`, `List`, `Map`,
  `Option`, `Result`, or a record, union, or nominal type made of those. A function type
  inside it is `LAW004`, and so is a type with no finite value, such as a record that
  holds itself.
- An input for which a `requires` is false is skipped. In a law, `requires` does not stop
  the program.
- A law with no parameters runs once.
- Put laws in a module named `laws`.

Rift tries 200 inputs on each law. The inputs depend only on the law's module and name,
so they are the same on every run and every machine. Small inputs come first: input N
has size N / 10, from 0 to 19, so the first input that fails is usually small. At size 0
each value is the smallest of its type: `0`, `false`, `""`, `[]`, `None`, and for a union
its first case that ends.

Integers include 0, 1, -1, and the smallest and largest values of the type. An `F64` is
never NaN or infinity. Text uses letters, digits, a space, `"`, `\`, a line break, `é`,
and `日`. The values in a list, map, option, result, or union case have half the size.

Rift runs a law when the law and every definition it uses have no errors. Each
`requires` and the body can take 100,000 steps for one input, and the law 4,000,000
steps in total; a law that reaches the total ends with the inputs that ran. The result
of a law is one of:

- True for every input: no diagnostic.
- False: `LAW001` on the law's name. The notes give each parameter's value as Rift source,
  such as `n: -5`, and then the input, such as `case 3 of 200`. A map is written with
  `map_set` and `map_empty`. Each value is cut to 200 characters.
- Stopped by a run-time error or the step limit: `LAW002`, with the parameter values, the
  call stack, innermost call first, at most eight calls, and the input.
- The `requires` let fewer than 20 of the 200 inputs through: `LAW006`. For integer
  parameters constrained by linear inequalities (`>=`, `>`, `<=`, `<`, differences, or
  sums such as `lo <= hi && hi <= 1000` or `a + b <= 100`), the generator samples inside
  those bounds (while still mixing boundary values and checking every input against the
  full `requires` clauses). Exact equalities (`n == 12345`) and unsatisfiable predicates
  still trip `LAW006`.

Rift keeps the results, as for examples. It runs a law again only when the text of the
law, or of a definition the law uses, changes.

### Proved laws

The checker gives each law a verdict, with the facts it uses for sites (see "Proved
sites"):

- `proved`: the law is true for every input that passes its `requires`, not only for
  the 200 tried. Each `return` of the law gives `true`, and no site of the law or of a
  function the law can reach is open, so no input stops the law with an error a site
  stands for.
- `fails`: the run on generated inputs found an input for which the law is false
  (`LAW001`), and the checker shows that one of the `return`s gives `false` on every
  run that reaches it.
- `tried`: neither. The law is known by the inputs it ran on. A `return false` that no
  input reached does not make a law `fails`: the checker may not know that the test
  before it is never true.

The law above is proved when `clamp` says what it returns:

```rift
function clamp(value: I64, low: I64, high: I64) -> I64
requires low <= high
ensures result >= low
ensures result <= high
{
  if value < low {
    return low
  }
  if value > high {
    return high
  }
  return value
}
```

Without the two `ensures` lines the law is `tried`: the checker reads the contract of a
function it calls, not its body.

What the checker reads in the value a law returns:

- A comparison of integers and lengths: `<`, `<=`, `>`, `>=`, `==`, `!=`.
- `&&`, `||`, `!`, `true`, and `false`.
- An `if` expression of type `Bool`: `if a < b { a + 1 <= b } else { a >= b }`.
- A `Bool` name made with `const` or `var` from an expression of these forms, while no
  name the expression reads has been assigned since, and outside a loop that assigns
  one. The expression has no block, `match`, function value, or `?`. A `Bool` name
  made from other `Bool` names is read through eight of them, one inside another.
- A `return` behind an `if`, a `match`, or a loop: each `return` is decided with what
  is true where it is.
- A call of a prelude function that returns `Bool` (`list_contains`, `text_starts_with`,
  and the others) says what it says for a site, and never that the result is `true`.

A law is `tried` when its claim is about anything else: the characters of a text, an
`F64`, the entries of a map, the elements of a list, a field of a record, a product of
two names, the result of a function without an `ensures`, or a fact that needs a loop
to be followed element by element. A comparison of two values that are not integers is
not read.

`proved` says nothing about the errors no site stands for. A proved law can still end
at the step limit, or at 100,000 nested calls, for a large input: that is `LAW002` as
before.

A proved law has no diagnostic, like any law that passes. `rift check` counts the laws
that are proved and whose run gave no diagnostic in its line of counts (`1 law(s)
proved for every input`), and `rift check --json` and `rift_status` have
`law_verdicts`, one object per law:

```json
"law_verdicts":[
 {"law":"laws.clamp_stays_in_range","file":"laws.rift","line":17,"column":5,
  "verdict":"proved","run":"passed"},
 {"law":"laws.round_trip","file":"laws.rift","line":24,"column":5,"verdict":"tried",
  "why":"the value returned at laws.rift:25:10 is not proved to be true: decode(encode(t)) == t",
  "run":"passed"}]
```

`why` names the first thing that is missing: the `return` whose value is not proved,
or an open site of the law or of a function it can reach, with the condition that
would prove it. `run` says how the run on generated inputs ended: `passed`, `false`
(`LAW001`), `stopped` (`LAW002` with a run-time error a site stands for), `limit`
(`LAW002` at the step limit or the nesting limit), or `rejected` (`LAW006`). A law can
be `proved` with the run `limit`: it is true wherever it returns, and some input did
not return in the steps a law has. `rift stops --kind law` lists each `return` of each
law with its own verdict.

A law's own code runs with every check, in every mode: what the checker proves about
a law is for the report, and takes no check out of the law's run.

A proved law still runs on its 200 inputs. If one of them is false, or stops with an
error a site stands for, the checker was wrong: the diagnostic (`LAW001` or `LAW002`)
then starts with `internal: a proved law failed` and gives the input. Report it; it is
a defect of Rift, not of the program.

### Lemmas

A function or another law can invoke a proved `law` as a zero-runtime-cost proof step
with a `lemma` statement:

```rift
function scale(x: I64, n: I64) -> I64
requires n >= 0
requires n <= 20
{
  lemma pow2_pos(n)
  return x / pow2(n)
}
```

- `lemma [module.]name(args)` executes nothing at runtime: it is erased during lowering
  (including AOT C, WebAssembly, and freestanding `system` builds).
- Arguments are pure contract expressions (`EFF001` on effects) and never consume linear
  locals. Naming anything other than a `law` is `LAW007`.
- The checker verifies every `requires` of the law at the `lemma` site and verifies that
  the named `law` is acyclic and `proved` (every site in the law and every non-prelude
  definition it reaches is `proved`). If any `requires` is open, or the law is not
  proved or is cyclic (directly, mutually, or through a function), the `lemma` site is
  open and no fact is assumed.
- When both hold, the law's proved conclusion is imported into the checker's state: pure
  predicate laws narrow the caller's facts directly, and single-callee laws over a pure
  function `f(...)` narrow matching calls to `f(...)` both before and after the `lemma`
  statement.
- `lemma` is a contextual keyword: it remains usable as a variable or function name.

## Statements

```rift
const total: I64 = price * 2     // cannot change; the type is optional
var count = 0                    // can change
count = count + 1
count += 1                       // shorthand for `count = count + 1` (also `-=`, `*=`)
if count > 10 {
  ...
} else if count > 5 {
  ...
} else {
  ...
}
while count < 10 {
  count = count + 1
}
for item in items {              // each element of a List, in order
  if item == 0 {
    continue                     // go to the next element
  }
  if item < 0 {
    break                        // leave the loop
  }
}
return total
const _ = text_length(name)      // discard a result on purpose
```

- A name cannot be declared again while an earlier declaration of it is in scope:
  there is no shadowing, also not in a nested block or a function value
  (`NAM006`). After a block ends, its names are free again, so the two branches
  of an `if` can each declare `x`.
- Only a call, or a call followed by `?`, can stand alone as a statement, and its
  result must be `Unit`: `save(path, tasks)?`. Discard other results with
  `const _ = ...`.
- A newline ends an expression. To continue a long expression, end the line with
  an operator.
- A function that returns a value must return on every path.
- `break` and `continue` work in `while` and `for`, and affect the innermost loop.
- The `for` variable is a constant. Name it `_` when the body does not use it.

## Match

`match` works on unions, `Option`, `Result`, `Bool`, integers, and `Text`. It must
cover every case.

```rift
match error {
  ReadError.Missing => {
    return "missing"
  }
  ReadError.Unavailable(reason) => {
    return "unavailable: " + reason
  }
}

match find(id) {
  Some(item) => print(item.name)
  None => print("none")
}

match json_parse(text) {
  Ok(Json.Object(fields)) => print(text_of_int(map_size<Text, Json>(fields)))
  Ok(_) => print("another value")
  Err(message) => print(message)
}

match command {
  "add" => add()
  "remove" => remove()
  other => print("unknown command: " + other)
}
```

- A pattern is one of:
  - a case with a pattern for each of its values: `Some(Json.Int(n))`,
    `Kind.Named(_, 0)`;
  - a lower-case name, which matches anything and binds it;
  - `_`, which matches anything;
  - a literal: `true`, `false`, an integer such as `-1`, or a text such as `"add"`;
  - alternatives: `"+" | "-"`, `Light.Red | Light.Amber`, `Some(0 | 1)`. An
    alternative cannot bind a name (`MAT007`); write one arm for each instead.
- Write the union name in each case: `ReadError.Missing`, not `Missing`.
- Arms are tried in order. The first arm that matches runs.
- A `match` on integers or `Text` needs an arm with `_` or a name, because literals
  cannot list every value.
- An arm that can never run, because earlier arms match all its values, is error
  `MAT003`.
- An arm body is a block, or one statement.
- `match` is also a value where a value goes. Each arm is then one expression, or a
  block whose last line is the arm's value:

  ```rift
  const size = match n { 0 => "none", 1 | 2 => "few", _ => "many" }
  return match light {
    Light.Red => "stop"
    Light.Green(seconds) => "go for " + text_of_int(seconds)
    Light.Amber => "slow"
  }
  const n = match int_of_text(part) {
    Some(v) => {
      const doubled = v * 2
      doubled + 1
    }
    None => {
      return Err(400)
    }
  }
  ```

  Its type follows the rule for `if` values. `MAT001` names the missing cases but has
  no repair, since each new arm needs a value.
- A block in an arm or a branch used as a value (see "Expressions" for `if`): its
  statements run in a scope of their own, then its last line gives the value. When the
  last line is an `if` with an `else`, or a `match`, that is the value, and each of its
  branches or arms gives one in the same way. A block whose every path returns gives no
  value, and the arm takes the type of the others; when every arm returns, the code that
  uses the value never runs (`RET002`). A block that ends in another statement, such as
  an assignment, gives `()`: that is an error that names the arm (`TYP001`) unless every
  arm is `Unit`. `break` and `continue` in the block affect only loops inside it
  (`LOP001`).
- Error `MAT001` names the missing values, such as `Some(Shape.Circle(_))`, and
  includes a repair that adds arms for them.

## Expressions

- Numbers: `42`, `1_000`, `-5`, `2.5`. An integer literal takes the type the context
  needs, or `I64`. Use `2.0`, not `2`, for an `F64`.
- `()` is the one value of type `Unit`: `return Ok(())`.
- `if cond { a } else { b }` is a value when it appears where a value goes:
  `const mark = if done { "x" } else { " " }`. Each branch holds one expression, or
  statements before it, as an arm of a `match` value can (see "Match"). `else` is
  required, and `else if` continues the chain. Only the chosen branch runs.
  Without a written type, the value's type comes from the first branch; a function
  value alone in the second branch may have more effects. When the second branch
  holds function values with more effects inside a list, `Some`, `Ok`, or another
  `if`, write the variable's type.
- Text: `"line\n"`. Escapes: `\n`, `\t`, `\r`, `\0`, `\\`, `\"`. Join text with `+`.
  Formatted text: `f"hello {name}, count={n + 1}"` interpolates `Text`, `Bool`, `F64`,
  and `I64`/`I32`/`U8`/`U32` expressions directly; write `{{` and `}}` for literal braces.
- Bytes: `b"\r\n"` is a `Bytes` and `b'%'` a `U8` (see "Bytes").
- Operators, from loosest to tightest: `||`, `&&`, `==` `!=`, `<` `<=` `>` `>=`,
  the bit operators `&` `|` `^` `<<` `>>`, `+` `-`, `*` `/` `%`. Unary: `-`, `!`, `~`.
- Both sides of an arithmetic or comparison operator have the same type.
- `&`, `|`, and `^` take two integers of the same type and give that type. `~x` flips
  every bit of an integer.
- `x << n` and `x >> n` shift an integer of any type by `n`, an `I64`. The result has the
  type of `x`. `<<` drops the bits that leave the type and never overflows. `>>` copies
  the sign bit for `I32` and `I64` and fills with zeros for `U8`, `U32`, and `U64`. A
  count below 0, or not below the width of the type (8, 32, or 64), stops the program.
- A bit operator next to a different bit operator, or next to `+` `-` `*` `/` `%`,
  needs parentheses (`SYN009`): write `(a & b) | c`, not `a & b | c`, and `(a + b) << 2`,
  not `a + b << 2`. A chain of one operator, such as `a & b & c` or `a << 1 << 2`, needs
  none. A bit operator binds tighter than a comparison: `x & 1 == 0` is `(x & 1) == 0`.
- `>>` is two `>` with no space between them. `List<List<I64>>` still closes two lists
  of type arguments, and `|` still separates the alternatives of a pattern.
- `<` `<=` `>` `>=` work on numbers, on `Text`, and on `Bytes`. Text orders by Unicode
  code point, so `"Z" < "a"`. `Bytes` order by byte, and a prefix comes first.
- `==` and `!=` compare by structure: numbers, `Bool`, `Unit`, `Text`, `Bytes`, `Option`,
  `Result`, records, unions, nominal types, lists, maps, and any nesting of these. Two
  records or two cases are equal when they are the same case with equal values, two
  lists when they have equal elements in the same order, and two maps when they have the
  same keys with equal values, in any order of insertion. `F64` follows IEEE rules, so a
  NaN is not equal to itself, also inside a list or a record. So an example can say
  `parse("x") == None` or `apply(s, op) == Answer.Done`.
- A type that holds a function value, a `Task`, a `Channel`, a `Listener`, a `Conn`, or
  a type parameter has no `==` (`TYP008`, and `TYP014` for `list_contains` and
  `list_index_of`); the note names the part.
- Lists: `[1, 2, 3]`. The element type comes from the context, or from the first
  element. An empty list needs a context: `const items: List<I64> = []`.
- `items[i]` reads element `i`, counting from 0. `i` is an `I64`. On a `Bytes`, `b[i]`
  reads byte `i` as a `U8`.
- A list cannot change. The list functions in the prelude return a new list. Write
  `items = list_push<I64>(items, 4)` to add to a `var`; this does not copy the list.
- The list and map functions change their argument in place, without a copy, when
  nothing else refers to it. A variable gives up its reference at its last read before
  it is assigned again or goes out of use, so
  `items = list_set<I64>(items, 0, list_length<I64>(items))` and a helper that returns
  `list_push<T>(items, x)` do not copy. Keeping another variable that holds the same
  list, like `const saved = items`, makes the next change copy it once.
  A list in a record field also changes in place in
  `h = Holder { ..h, items: list_push<I64>(h.items, x) }`, where the statement
  replaces `h` and no read of `h.items` runs after that one. A read that runs before
  it, such as `count: list_length<I64>(h.items)` written before `items`, is free.
- A record read with `items[i]` is shared with the list. Changing it and storing it back
  with `list_set` copies the record and the lists inside it. `list_update` and
  `map_update` change the element without that copy.
- `x?` is the value inside `Ok(v)` or `Some(v)`. When `x` is an `Err(e)` or `None`,
  `?` returns it from the function at once. The function must return a `Result` with
  the same error type, or an `Option`. Inside a function value, `?` returns from that
  value. `ensures` checks still run. `?` cannot appear in `requires` or `ensures`,
  except inside a function value written there.

  ```rift
  function total(fields: Map<Text, Json>) -> Result<F64, Text>
  {
    const price = number_field(fields, "price")?
    const qty = int_field(fields, "qty")?
    return Ok(price * f64_of_int(qty))
  }
  ```
- `Some(x)`, `None`, `Ok(x)`, and `Err(e)` take their full type from the context.
  When there is no context, give the variable a type:
  `const r: Result<I64, Text> = Ok(1)`.

## Names

- Types, variants, and type parameters: UpperCamelCase.
- Modules, functions, parameters, fields, and variables: lower_snake_case.

## Prelude

```rift
extern function print(text: Text) -> Unit
effects { io }

extern function text_of_int(value: I64) -> Text

extern function text_length(value: Text) -> I64

extern function now_ms() -> I64
effects { clock }

extern function sleep_ms(ms: I64) -> Unit
effects { clock }

extern function random_below(limit: I64) -> I64
effects { random }

extern function random_bytes(count: I64) -> Bytes
effects { random }
```

`text_length` counts characters. `random_below(limit)` returns 0 up to `limit - 1`,
and `limit` must be above 0. Its numbers can be guessed, so do not use it for a token, a
key, a nonce, or another secret. `random_bytes(count)` returns `count` cryptographically
random bytes from the operating system CSPRNG; `count` must be from 0 to 1048576 (1 MiB).

```rift
extern function text_slice(value: Text, start: I64, end: I64) -> Text
extern function text_find(value: Text, part: Text) -> Option<I64>
extern function text_find_last(value: Text, part: Text) -> Option<I64>
extern function text_find_from(value: Text, part: Text, from: I64) -> Option<I64>
extern function text_contains(value: Text, part: Text) -> Bool
extern function text_starts_with(value: Text, prefix: Text) -> Bool
extern function text_ends_with(value: Text, suffix: Text) -> Bool
extern function text_split(value: Text, separator: Text) -> List<Text>
function text_lines(value: Text) -> List<Text>
extern function text_join(parts: List<Text>, separator: Text) -> Text
extern function text_trim(value: Text) -> Text
extern function text_trim_set(value: Text, set: Text) -> Text
extern function text_replace(value: Text, from: Text, to: Text) -> Text
extern function text_upper(value: Text) -> Text
extern function text_lower(value: Text) -> Text
extern function text_upper_ascii(value: Text) -> Text
extern function text_lower_ascii(value: Text) -> Text
extern function text_equal_ignore_ascii_case(a: Text, b: Text) -> Bool
extern function text_chars(value: Text) -> List<Text>
extern function text_codes(value: Text) -> List<I64>
extern function text_of_codes(codes: List<I64>) -> Text
```

- Positions count characters, like `text_length`, and start at 0.
  `text_slice(t, start, end)` returns the characters from `start` up to, but not
  including, `end`. `text_find` returns the position of the first match.
  `text_find_last` returns the position of the last match, including overlaps.
  Both return `None` if there is no match. An empty part matches at position
  0 for `text_find` and at `text_length(t)` for `text_find_last`.
  For example, `text_find_last("éababa", "aba")` returns `Some(3)`.
  `text_find_from(t, part, from)` searches from character position `from`.
  It requires `0 <= from <= text_length(t)`.
- Finding a position is instant in text that is all ASCII. In other text it takes time
  in proportion to the position; to go through such text character by character, use
  `text_chars` or `text_codes`.
- `text_split("a,,b", ",")` is `["a", "", "b"]`. The separator in `text_split` and
  the `from` text in `text_replace` must not be empty. `text_lines` splits on `\n`,
  strips a trailing `\r` from each line, and drops a final empty line after a trailing
  newline (`text_lines("")` is `[]`).
- `text_trim` removes Unicode whitespace, and `text_trim_set(t, set)` removes any
  character of `set` from the start and end. `text_upper` and `text_lower` use the
  Unicode case rules, so `text_upper("ß")` is `"SS"`. `text_upper_ascii` and
  `text_lower_ascii` change only `a` to `z` and `A` to `Z`, as HTTP header names need:
  `text_upper_ascii("é-a")` is `"é-A"`. `text_equal_ignore_ascii_case` compares that
  way: `"Content-Length"` and `"content-length"` are equal, `"é"` and `"É"` are not.
- `text_codes` and `text_of_codes` convert between text and Unicode code points.
- `a + b` copies both texts. To build a long text, push the parts to a list and call
  `text_join` once.

```rift
function int_min(a: I64, b: I64) -> I64
function int_max(a: I64, b: I64) -> I64
function int_clamp(value: I64, low: I64, high: I64) -> I64
function int_abs(a: I64) -> I64
extern function int_add_checked(a: I64, b: I64) -> Option<I64>
extern function int_sub_checked(a: I64, b: I64) -> Option<I64>
extern function int_mul_checked(a: I64, b: I64) -> Option<I64>
extern function int_div_checked(a: I64, b: I64) -> Option<I64>
extern function int_rem_checked(a: I64, b: I64) -> Option<I64>
```

- `+`, `-`, `*`, `/`, and `%` stop the program when the result does not fit. The
  `_checked` functions return `None` instead, and also for division by zero. The
  smallest value of a signed type divided by -1, and its remainder, do not fit.
- `int_clamp(value, low, high)` requires `low <= high` and guarantees
  `low <= result && result <= high`.
- `int_abs` stops the program for the smallest I64.

```rift
extern function int_of_u8(value: U8) -> I64
extern function int_of_i32(value: I32) -> I64
extern function int_of_u32(value: U32) -> I64
extern function int_of_u64(value: U64) -> Option<I64>
extern function u8_of_int(value: I64) -> Option<U8>
extern function i32_of_int(value: I64) -> Option<I32>
extern function u32_of_int(value: I64) -> Option<U32>
extern function u64_of_int(value: I64) -> Option<U64>
extern function u8_wrap(value: I64) -> U8
extern function i32_wrap(value: I64) -> I32
extern function u32_wrap(value: I64) -> U32
extern function u64_bits(value: I64) -> U64
extern function int_bits(value: U64) -> I64
extern function int_add_wrapping(a: I64, b: I64) -> I64
extern function int_sub_wrapping(a: I64, b: I64) -> I64
extern function int_mul_wrapping(a: I64, b: I64) -> I64
extern function u64_add_wrapping(a: U64, b: U64) -> U64
extern function u64_sub_wrapping(a: U64, b: U64) -> U64
extern function u64_mul_wrapping(a: U64, b: U64) -> U64
extern function u32_add_wrapping(a: U32, b: U32) -> U32
extern function u32_sub_wrapping(a: U32, b: U32) -> U32
extern function u32_mul_wrapping(a: U32, b: U32) -> U32
```

- Every integer type converts through `I64`. `int_of_u8`, `int_of_i32`, and
  `int_of_u32` always fit. `int_of_u64` returns `None` above the largest `I64`, and
  `u8_of_int`, `i32_of_int`, `u32_of_int`, and `u64_of_int` return `None` when the number
  is outside the target type.
- `u8_wrap`, `i32_wrap`, and `u32_wrap` keep the low 8 or 32 bits: `u8_wrap(257)` is 1,
  and `u8_wrap(-1)` is 255. `u64_bits` and `int_bits` keep the same 64 bits:
  `u64_bits(-1)` is the largest `U64`.
- The `_wrapping` functions drop the bits above the width of the type instead of
  stopping the program. Use them for hashes.

```rift
extern function int_of_text(value: Text) -> Option<I64>
extern function f64_of_text(value: Text) -> Option<F64>
extern function text_of_f64(value: F64) -> Text
extern function f64_of_int(value: I64) -> F64
extern function f64_round(value: F64) -> F64
extern function f64_floor(value: F64) -> F64
extern function f64_ceil(value: F64) -> F64
extern function f64_abs(value: F64) -> F64
extern function f64_sqrt(value: F64) -> F64
extern function f64_exp(value: F64) -> F64
extern function f64_log(value: F64) -> F64
extern function f64_sin(value: F64) -> F64
extern function f64_cos(value: F64) -> F64
extern function f64_tanh(value: F64) -> F64
extern function f64_pow(base: F64, exp: F64) -> F64
extern function f64_is_nan(value: F64) -> Bool
extern function f64_is_finite(value: F64) -> Bool
extern function f64_min(a: F64, b: F64) -> F64
extern function f64_max(a: F64, b: F64) -> F64
extern function f64_atan2(y: F64, x: F64) -> F64
extern function text_of_f64_fixed(value: F64, decimals: I64) -> Text
extern function int_of_f64(value: F64) -> I64
```

- `int_of_text` accepts an optional `+` or `-` and decimal digits, and nothing else.
  `int_of_bytes` accepts an optional `-` and decimal digits: no `+`, as in an HTTP
  header or a query, so `int_of_bytes(b"+1")` is `None` and `int_of_text("+1")` is
  `Some(1)`. Both return `None` for anything else and for a number outside `I64`,
  however many digits it has.
- `f64_of_text` accepts decimal and exponent notation (`1e3`), and `inf`, `infinity`,
  and `NaN` in any case.
- `text_of_f64` returns the fewest digits that `f64_of_text` reads back as the same
  number. It uses exponent notation below `1e-4` and from `1e16`, and decimal notation
  between: `1.0`, `1000000.0`, `0.1`, `1e16`, `1e-5`, `NaN`, `-inf`.
- `f64_is_nan` is true for NaN; `f64_is_finite` is true when a value is neither NaN nor
  infinite. `f64_min` and `f64_max` propagate NaN and order `-0.0` below `0.0` (matching
  `array_min_of` and `array_max_of`). `f64_atan2(y, x)` returns the four-quadrant
  arctangent in radians.
- `f64_round` rounds halfway cases away from zero. `text_of_f64_fixed(x, 2)` writes
  exactly two digits after the point, for reports; `decimals` is 0 to 17. It rounds
  the stored binary value, and an exact halfway value to the even digit: 0.125 gives
  `0.12`, and 1.005, stored as slightly less, gives `1.00`. For money, count whole
  cents in an integer.
- `int_of_f64` drops the fraction (`-2.9` becomes `-2`). It stops the program when
  the number is NaN or outside `I64`.

```rift
extern function list_length<T>(items: List<T>) -> I64

extern function list_push<T>(items: List<T>, item: T) -> List<T>

extern function list_set<T>(items: List<T>, index: I64, item: T) -> List<T>

extern function list_update<T>(items: List<T>, index: I64, f: fn(T) -> T) -> List<T>
effects { ..f }

extern function list_slice<T>(items: List<T>, start: I64, end: I64) -> List<T>

extern function list_concat<T>(first: List<T>, second: List<T>) -> List<T>
extern function list_sort<T>(items: List<T>) -> List<T>
extern function list_contains<T>(items: List<T>, item: T) -> Bool
extern function list_index_of<T>(items: List<T>, item: T) -> Option<I64>
extern function list_reverse<T>(items: List<T>) -> List<T>
extern function list_insert<T>(items: List<T>, index: I64, item: T) -> List<T>
extern function list_remove<T>(items: List<T>, index: I64) -> List<T>
extern function list_range(start: I64, end: I64) -> List<I64>
extern function list_sort_by_keys<T, K>(items: List<T>, keys: List<K>) -> List<T>

function list_map<T, U>(items: List<T>, f: fn(T) -> U) -> List<U>
function list_flat_map<T, U>(items: List<T>, f: fn(T) -> List<U>) -> List<U>
function list_filter<T>(items: List<T>, keep: fn(T) -> Bool) -> List<T>
function list_fold<T, A>(items: List<T>, initial: A, f: fn(A, T) -> A) -> A
function list_any<T>(items: List<T>, test: fn(T) -> Bool) -> Bool
function list_all<T>(items: List<T>, test: fn(T) -> Bool) -> Bool
function list_find<T>(items: List<T>, test: fn(T) -> Bool) -> Option<T>
function list_take<T>(items: List<T>, count: I64) -> List<T>
function list_drop<T>(items: List<T>, count: I64) -> List<T>
function list_sort_by<T>(items: List<T>, less: fn(T, T) -> Bool) -> List<T>
function list_index_by<T>(items: List<T>, test: fn(T) -> Bool) -> Option<I64>
function list_min_by<T>(items: List<T>, less: fn(T, T) -> Bool) -> Option<T>
function list_max_by<T>(items: List<T>, less: fn(T, T) -> Bool) -> Option<T>

function option_unwrap_or<T>(value: Option<T>, default: T) -> T
function result_unwrap_or<T, E>(value: Result<T, E>, default: T) -> T
```

`list_slice` returns the elements from `start` up to, but not including, `end`.
Type arguments are inferred from the arguments or context when unambiguous
(`list_length(names)`, `list_push(items, x)`), or written explicitly
(`list_length<Text>(names)`).

- `list_update(items, index, f)` is `list_set(items, index, f(items[index]))`, except that
  `f` gets the element without a copy when nothing else refers to the list. If `index` is
  outside the list, the program stops before it calls `f`:

  ```rift
  accounts = list_update<Account>(accounts, at, fn(a: Account) -> Account {
    return Account { ..a, history: list_push<I64>(a.history, x) }
  })
  ```

- `list_sort` sorts in ascending order. `T` must be `Bool`, `Text`, `Bytes`, a number type, or
  a nominal type over one of those. For other types, use `list_sort_by`. Text sorts by Unicode code point. `F64` sorts
  `-0.0` before `0.0` and NaN after infinity.
- `list_contains` and `list_index_of` compare with `==`, so `T` must be a type that
  `==` works on.
- `list_insert` puts the item at `index`, from 0 up to the length. `list_remove`
  removes the element at `index`.
- `list_range(0, 3)` is `[0, 1, 2]`. Write `for i in list_range(0, n)` to count. A `for`
  over the call itself makes no list, so a long count uses no more memory than a short one.
- `list_sort_by_keys` sorts items by a key for each item; items with equal keys keep
  their order. Build the keys with `list_map`:
  `list_sort_by_keys<Person, I64>(people, list_map<Person, I64>(people, age_of))`.
- `list_sort`, `list_contains`, `list_index_of`, and the key type `K` of
  `list_sort_by_keys` need a concrete type where they are called, not a type
  parameter (TYP014).
- `list_map`, `list_flat_map`, `list_filter`, `list_fold`, `list_any`, `list_all`, `list_find`,
  `list_sort_by`, `list_index_by`, `list_min_by`, `list_max_by`, and `list_update` have
  the effects of the function they are given.
- `list_take(items, count)` returns up to the first `count` items (clamped to `0..=len`),
  and `list_drop(items, count)` returns the items after the first `count` (clamped to
  `0..=len`), without trapping on out-of-range counts.
- `option_unwrap_or(opt, default)` returns the `Some` payload or `default`;
  `result_unwrap_or(res, default)` returns the `Ok` payload or `default`.
- `list_fold` combines from the first element: `list_fold<I64, I64>(xs, 0, add)` sums.
- `list_any`, `list_all`, and `list_find` stop at the first element that decides the
  answer.
- `list_sort_by` sorts with a function that says whether its first argument goes before
  its second: `list_sort_by<Person>(people, younger)`, where `younger(a, b)` returns
  `a.age < b.age`. Items that tie keep their order. It works for any `T`, also inside a
  generic function that takes the comparison function as a parameter.
- `list_min_by` and `list_max_by` return the element that goes first or last by the same
  kind of function, and `None` for an empty list. With a tie, `list_min_by` returns the
  first such element and `list_max_by` the last. `list_index_by` returns the position
  of the first element for which the test returns true, or `None` when there is none.

```rift
extern function map_empty<K, V>() -> Map<K, V>
extern function map_size<K, V>(map: Map<K, V>) -> I64
extern function map_get<K, V>(map: Map<K, V>, key: K) -> Option<V>
extern function map_has<K, V>(map: Map<K, V>, key: K) -> Bool
extern function map_set<K, V>(map: Map<K, V>, key: K, value: V) -> Map<K, V>
extern function map_update<K, V>(map: Map<K, V>, key: K, default: V, f: fn(V) -> V) -> Map<K, V>
effects { ..f }
extern function map_remove<K, V>(map: Map<K, V>, key: K) -> Map<K, V>
extern function map_keys<K, V>(map: Map<K, V>) -> List<K>
extern function map_get_or<K, V>(map: Map<K, V>, key: K, default: V) -> V
extern function map_values<K, V>(map: Map<K, V>) -> List<V>
```

- Keys keep the order in which they were first set. Setting an existing key keeps
  its place. A removed key that is set again goes at the end.
- A map cannot change. Like `list_push`, `ages = map_set<Text, I64>(ages, "ada", 36)`
  changes the map in place when the variable holds the only reference.
- `map_update(map, key, default, f)` is
  `map_set(map, key, f(map_get_or(map, key, default)))`, except that `f` gets the value
  without a copy when nothing else refers to the map. It has the effects of `f`:

  ```rift
  totals = map_update<Text, List<I64>>(totals, "ada", [], fn(l: List<I64>) -> List<I64> {
    return list_push<I64>(l, 5)
  })
  ```

- `==` on maps compares the keys and values, not the order.
- Go through a map with `for key in map_keys<K, V>(map)`.

### Bytes

```rift
extern function bytes_empty() -> Bytes
extern function bytes_length(bytes: Bytes) -> I64
extern function bytes_push(bytes: Bytes, byte: U8) -> Bytes
extern function bytes_concat(first: Bytes, second: Bytes) -> Bytes
extern function bytes_slice(bytes: Bytes, start: I64, end: I64) -> Bytes
extern function bytes_set(bytes: Bytes, index: I64, byte: U8) -> Bytes
extern function bytes_find(bytes: Bytes, part: Bytes, from: I64) -> Option<I64>
extern function bytes_find_byte(bytes: Bytes, byte: U8, from: I64) -> Option<I64>
extern function bytes_starts_with(bytes: Bytes, prefix: Bytes) -> Bool
extern function bytes_ends_with(bytes: Bytes, suffix: Bytes) -> Bool
extern function bytes_split(bytes: Bytes, separator: Bytes) -> List<Bytes>
extern function bytes_trim(bytes: Bytes) -> Bytes
extern function bytes_trim_set(bytes: Bytes, set: Bytes) -> Bytes
extern function bytes_lower_ascii(bytes: Bytes) -> Bytes
extern function bytes_upper_ascii(bytes: Bytes) -> Bytes
extern function bytes_equal_ignore_ascii_case(a: Bytes, b: Bytes) -> Bool
extern function int_of_bytes(bytes: Bytes) -> Option<I64>
extern function percent_decode(bytes: Bytes) -> Option<Bytes>
extern function percent_encode(bytes: Bytes) -> Text
extern function bytes_of_text(text: Text) -> Bytes
extern function text_of_bytes(bytes: Bytes) -> Option<Text>
extern function text_of_bytes_lossy(bytes: Bytes) -> Text
extern function bytes_of_list(items: List<U8>) -> Bytes
extern function list_of_bytes(bytes: Bytes) -> List<U8>
extern function bytes_pack_f32_le(items: List<F64>) -> Bytes
extern function bytes_unpack_f32_le(bytes: Bytes) -> Option<List<F64>>
extern function bytes_of_hex(text: Text) -> Option<Bytes>
extern function hex_of_bytes(bytes: Bytes) -> Text
extern function base64_encode(bytes: Bytes) -> Text
extern function base64_decode(text: Text) -> Option<Bytes>
extern function base64url_encode(bytes: Bytes) -> Text
extern function base64url_decode(text: Text) -> Option<Bytes>
extern function sha256(bytes: Bytes) -> Bytes
extern function hmac_sha256(key: Bytes, data: Bytes) -> Bytes
extern function bytes_eq_const(a: Bytes, b: Bytes) -> Bool
extern function bytes_u16_le(bytes: Bytes, at: I64) -> I64
extern function bytes_u16_be(bytes: Bytes, at: I64) -> I64
extern function bytes_u32_le(bytes: Bytes, at: I64) -> U32
extern function bytes_u32_be(bytes: Bytes, at: I64) -> U32
extern function bytes_u64_le(bytes: Bytes, at: I64) -> U64
extern function bytes_u64_be(bytes: Bytes, at: I64) -> U64
extern function bytes_push_u16_le(bytes: Bytes, value: I64) -> Bytes
extern function bytes_push_u16_be(bytes: Bytes, value: I64) -> Bytes
extern function bytes_push_u32_le(bytes: Bytes, value: U32) -> Bytes
extern function bytes_push_u32_be(bytes: Bytes, value: U32) -> Bytes
extern function bytes_push_u64_le(bytes: Bytes, value: U64) -> Bytes
extern function bytes_push_u64_be(bytes: Bytes, value: U64) -> Bytes
```

```rift
function header(size: U32) -> Bytes {
  var b = bytes_of_text("RIFF")
  b = bytes_push_u32_le(b, size)
  return bytes_concat(b, bytes_of_text("WAVE"))
}
```

- `bytes_pack_f32_le` writes each number as four bytes in little-endian order.
  It rounds to the nearest IEEE 754 binary32 value. Ties round to even.
  Overflow gives signed infinity. Each NaN has the bit pattern `0x7fc00000`.
- `bytes_unpack_f32_le` converts each binary32 value to an `F64`.
  It returns `None` if the byte count is not a multiple of four.
  Empty input gives `Some([])`. Both functions preserve signed zero.
- A `Bytes` is a sequence of bytes. It cannot change, as a `Text` cannot. The functions
  return a new value.
- `b"GET \r\n"` is a `Bytes` literal: each character gives its UTF-8 bytes, with the
  escapes of text and `\'`, and `\xNN` gives the byte of two hex digits:
  `b"\x00\xff"`. `b'%'` is a `U8`, the byte of one ASCII character or one escape
  (`b'\n'`, `b'\''`, `b'\xff'`), as `b[i]` gives one: `b[0] == b'/'`. A byte literal
  is also a pattern: `match c { b'a' => 1, _ => 0 }`.
- `bytes_push`, `bytes_set`, `bytes_concat`, and the `bytes_push_` functions change their
  first argument in place when nothing else refers to it, as `list_push` does. So
  `b = bytes_push(b, x)` in a loop takes time in proportion to the length.
- `bytes_slice` copies the bytes from `start` up to, but not including, `end`.
- `bytes_find` returns the position of the first match at or after `from`. An empty
  `part` matches at `from`. Its work is linear in the length of the bytes for every
  `part`, as `text_find`'s is. `bytes_find_byte(b, b' ', from)` finds one byte.
- `bytes_split(b"a,,b", b",")` is `[b"a", b"", b"b"]`, and an empty separator gives one
  part, `[b]`. `bytes_trim` removes ASCII spaces and tabs from both ends;
  `bytes_trim_set(b, b"-/")` removes the bytes of its set.
- `bytes_lower_ascii` and `bytes_upper_ascii` change only `A` to `Z` and `a` to `z`, in
  place when nothing else refers to the bytes. `bytes_equal_ignore_ascii_case` compares
  that way.
- `int_of_bytes(b"-12")` is `Some(-12)`; it reads no `+` (see `int_of_text`).
- `percent_decode(b"a%20b")` is `Some(b"a b")`: each `%` and two hex digits in either
  case is one byte, and every other byte, `+` too, stays. A `%` without two hex digits
  after it gives `None`. `percent_encode` keeps ASCII letters, digits, and `-._~`, and
  writes every other byte as `%` and two upper-case digits: `percent_encode(b"a b")` is
  `"a%20b"`.
- `text_of_bytes` returns `None` when the bytes are not UTF-8. `text_of_bytes_lossy`
  writes U+FFFD for each part that is not.
- `hex_of_bytes` writes two lower-case digits for each byte. `bytes_of_hex` reads upper
  or lower case, and returns `None` for an odd number of digits or any other character.
- `base64_encode` writes standard RFC 4648 base64 (`+`, `/`) with `=` padding;
  `base64_decode` rejects invalid characters, bad padding, non-zero trailing bits, or a
  length not divisible by 4. `base64url_encode` writes RFC 4648 URL-safe base64 (`-`, `_`)
  without padding; `base64url_decode` accepts unpadded or properly `=`-padded input and
  rejects invalid characters, length `mod 4 == 1`, or non-zero trailing bits.
- `sha256` computes the 32-byte FIPS 180-4 SHA-256 digest. `hmac_sha256` computes the
  32-byte RFC 2104 HMAC-SHA256 authentication code. `bytes_eq_const` compares equal-length
  byte sequences in constant time without exiting early on the first differing byte.
  `rift run` and a program from `--aot-c` hash with the library of the system: CommonCrypto
  on macOS and iOS, CNG on Windows, and libcrypto (OpenSSL) elsewhere. `RIFT_LIBCRYPTO` names
  another libcrypto on macOS and Linux. Without a library, and with `--wasm`, `--js`, and `--static`, the
  code of Rift makes the same bytes.
- `_le` reads or writes the least significant byte first, `_be` the most significant
  byte first. `bytes_u16_le` and `bytes_u16_be` return an `I64` from 0 to 65535, and the
  `bytes_push_u16_` functions take one.
- Where a value is shown as JSON (a trace, `rift_run`), a `Bytes` is `{"bytes":"..."}`: a
  string with one character for each byte, the character whose code is the byte (0 to
  255).

### Arrays

`Array` is an opaque dense row-major array of `F64` numbers with a shape of rank at least 1
(axis length 0 is allowed). User code cannot construct `Array` directly or read its `.value`
field; create and transform arrays with the `array_*` functions.

```rift
extern function array_zeros(shape: List<I64>) -> Array
extern function array_full(shape: List<I64>, value: F64) -> Array
extern function array_of_list(items: List<F64>) -> Array
extern function array_of_rows(rows: List<List<F64>>) -> Array
extern function array_range(start: F64, end: F64, step: F64) -> Array
extern function array_linspace(start: F64, end: F64, count: I64) -> Array
extern function array_identity(n: I64) -> Array
function array_shape(a: Array) -> List<I64>
function array_rank(a: Array) -> I64
function array_size(a: Array) -> I64
extern function array_reshape(a: Array, shape: List<I64>) -> Array
extern function array_transpose(a: Array) -> Array
function array_to_list(a: Array) -> List<F64>
extern function array_rows(a: Array) -> List<List<F64>>
extern function array_at1(a: Array, i: I64) -> F64
extern function array_at2(a: Array, i: I64, j: I64) -> F64
extern function array_get(a: Array, index: List<I64>) -> F64
extern function array_put1(a: Array, i: I64, value: F64) -> Array
extern function array_put2(a: Array, i: I64, j: I64, value: F64) -> Array
extern function array_put(a: Array, index: List<I64>, value: F64) -> Array
extern function array_row(a: Array, i: I64) -> Array
extern function array_column(a: Array, j: I64) -> Array
extern function array_slice(a: Array, axis: I64, start: I64, end: I64) -> Array
extern function array_add(a: Array, b: Array) -> Array
extern function array_sub(a: Array, b: Array) -> Array
extern function array_mul(a: Array, b: Array) -> Array
extern function array_div(a: Array, b: Array) -> Array
extern function array_min_of(a: Array, b: Array) -> Array
extern function array_max_of(a: Array, b: Array) -> Array
extern function array_add_number(a: Array, value: F64) -> Array
extern function array_scale(a: Array, factor: F64) -> Array
extern function array_div_number(a: Array, divisor: F64) -> Array
extern function array_power(a: Array, exponent: F64) -> Array
extern function array_neg(a: Array) -> Array
extern function array_abs(a: Array) -> Array
extern function array_sqrt(a: Array) -> Array
extern function array_exp(a: Array) -> Array
extern function array_log(a: Array) -> Array
extern function array_sin(a: Array) -> Array
extern function array_cos(a: Array) -> Array
extern function array_tanh(a: Array) -> Array
extern function array_floor(a: Array) -> Array
extern function array_ceil(a: Array) -> Array
extern function array_round(a: Array) -> Array
function array_map(a: Array, f: fn(F64) -> F64) -> Array
function array_zip(a: Array, b: Array, f: fn(F64, F64) -> F64) -> Array
extern function array_sum(a: Array) -> F64
extern function array_product(a: Array) -> F64
extern function array_min(a: Array) -> Option<F64>
extern function array_max(a: Array) -> Option<F64>
function array_mean(a: Array) -> Option<F64>
extern function array_argmin(a: Array) -> Option<I64>
extern function array_argmax(a: Array) -> Option<I64>
extern function array_dot(a: Array, b: Array) -> F64
extern function array_norm(a: Array) -> F64
extern function array_sum_axis(a: Array, axis: I64) -> Array
extern function array_mean_axis(a: Array, axis: I64) -> Array
extern function array_matmul(a: Array, b: Array) -> Array
extern function array_equal(a: Array, b: Array) -> Bool
extern function array_close(a: Array, b: Array, tolerance: F64) -> Bool
extern function text_of_array(a: Array) -> Text
```

- **No broadcasting between arrays:** elementwise binary functions (`array_add`, `array_sub`,
  `array_mul`, `array_div`, `array_min_of`, `array_max_of`, `array_zip`) require identical
  shapes and stop the run with both shapes when they differ. Combine an array with a single
  `F64` via `array_add_number`, `array_scale`, `array_div_number`, and `array_power`.
- **Copy-on-write:** mutating kernels (`array_put*`, elementwise binary/scalar/unary ops)
  reuse the first array's backing `List<F64>` in place when its reference count is 1, and
  allocate a fresh buffer when shared.
- **Order of operations:** `array_sum`, `array_product`, `array_dot`, `array_norm`,
  `array_sum_axis`, `array_mean_axis`, and `array_matmul` accumulate in exact index / `k`
  order with one accumulator and no fused multiply-add, so results are bit-equal to a plain
  Rift loop on every machine. `array_exp`, `array_log`, `array_sin`, `array_cos`,
  `array_tanh`, and `array_power` agree bit-for-bit with `f64_exp`, `f64_log`, `f64_sin`,
  `f64_cos`, `f64_tanh`, and `f64_pow`. `array_min_of`/`array_max_of` and
  `array_min`/`array_max` propagate `NaN` and order `-0.0 < +0.0`.
- **Steps and scheduling:** bulk kernels count `1 + n / 1024` steps (`1 + (n * k * m) / 1024`
  for `array_matmul`) before running, so `--max-steps` stops at the same call in `typed`,
  `tir`, and `off`. A kernel runs to completion on its worker thread without yielding to
  other tasks (noticeable only above tens of millions of operations per call).
- **Rank rules:** `array_sum_axis` and `array_mean_axis` remove `axis` for rank >= 2 and
  return shape `[1]` for rank 1. `array_matmul` multiplies `[n, k]` by `[k, m]` (giving
  `[n, m]`) or `[n, k]` by `[k]` (giving `[n]`).

### JSON

```rift
type Json = union {
  Null
  Bool(Bool)
  Int(I64)
  Float(F64)
  Text(Text)
  Array(List<Json>)
  Object(Map<Text, Json>)
}

extern function json_parse(text: Text) -> Result<Json, Text>
extern function json_text(value: Json) -> Text
```

- `json_parse` reads a number without a fraction or exponent that fits in `I64` as
  `Int`, and other numbers as `Float`. A number too large for `F64` becomes infinity.
- Object keys keep the order of the text. A repeated key keeps its first place and
  its last value.
- `json_parse` accepts strict JSON only: no comments, no trailing commas, and arrays
  and objects nested at most 512 deep.
- `json_text` writes compact JSON with keys in map order. NaN and infinity become
  `null`.

### Input and output

```rift
extern function eprint(text: Text) -> Unit
effects { io }
extern function read_line() -> Option<Text>
effects { io }
extern function set_exit_status(status: I64) -> Unit
effects { io }
extern function print_raw(text: Text) -> Unit
effects { io }

type TermSize = record {
  cols: I64
  rows: I64
}
extern function term_size() -> Option<TermSize>
effects { io }
extern function term_raw_enter() -> Result<Unit, Text>
effects { io }
extern function term_raw_exit() -> Result<Unit, Text>
effects { io }
extern function read_stdin_within(max: I64, ms: I64) -> Result<Bytes, Text>
effects { io }
extern function program_args() -> List<Text>
effects { env }
extern function env_get(name: Text) -> Option<Text>
effects { env }

extern function file_read(path: Text) -> Result<Text, Text>
effects { fs }
extern function file_write(path: Text, content: Text) -> Result<Unit, Text>
effects { fs }
extern function file_append(path: Text, content: Text) -> Result<Unit, Text>
effects { fs }
extern function file_read_bytes(path: Text) -> Result<Bytes, Text>
effects { fs }
extern function file_write_bytes(path: Text, content: Bytes) -> Result<Unit, Text>
effects { fs }
extern function file_append_bytes(path: Text, content: Bytes) -> Result<Unit, Text>
effects { fs }
extern function file_exists(path: Text) -> Bool
effects { fs }
extern function file_remove(path: Text) -> Result<Unit, Text>
effects { fs }
extern function dir_list(path: Text) -> Result<List<Text>, Text>
effects { fs }
extern function dir_create(path: Text) -> Result<Unit, Text>
effects { fs }

type ProcessOutput = record {
  status: I64
  stdout: Text
  stderr: Text
}
extern function process_run(program: Text, args: List<Text>) -> Result<ProcessOutput, Text>
effects { process }
extern function process_run_in(dir: Text, program: Text, args: List<Text>) -> Result<ProcessOutput, Text>
effects { process }
```

- A failed file or process operation returns `Err` with a message, such as
  ``cannot read `notes.txt`: No such file or directory``. It does not stop the
  program.
- `file_read` needs UTF-8 text. `file_read_bytes` reads any file. `dir_list` returns
  names, not paths, sorted.
- `read_line` returns a line without its line ending, and `None` at the end of the
  input.
- `print_raw` writes text to standard output with no trailing newline and flushes it
  immediately, for interactive terminal frames and prompts.
- `term_size` returns `Some(TermSize { cols, rows })` when standard output is a terminal,
  and `None` otherwise.
- `term_raw_enter` disables line buffering and local echo on standard input (returning
  `Err` when standard input is not a terminal). `term_raw_exit` restores the previous
  terminal mode (and succeeds if raw mode is not active). The runtime restores the
  previous terminal mode automatically when the run ends.
- `read_stdin_within(max, ms)` reads up to `max` raw bytes (`max` must be at least 1,
  or the run stops before reading; at most 64 KiB per call), waiting at most `ms`
  milliseconds (`<= 0` polls without waiting). It returns `Ok(b"")` at end of input,
  and `Err("timed out")` when no bytes arrive before `ms` elapses.
- `process_run` finds `program` on `PATH`, runs it without standard input, and waits.
  It does not use a shell. A process stopped by signal N has status 128 + N. Output
  bytes that are not UTF-8 become U+FFFD.
- `process_run_in` runs the program with `dir` as its working directory. A program
  path such as `./tool` is relative to the running Rift program's directory.
- `set_exit_status` takes 0 to 255.

### Network

```rift
extern function net_listen(address: Text) -> Result<Listener, Text>
effects { net }
extern function net_listener_address(listener: Listener) -> Text
effects { net }
extern function net_accept(listener: Listener) -> Result<Conn, Text>
effects { net }
extern function net_connect(address: Text) -> Result<Conn, Text>
effects { net }
extern function net_read(conn: Conn, max: I64) -> Result<Bytes, Text>
effects { net }
extern function net_write(conn: Conn, data: Bytes) -> Result<Unit, Text>
effects { net }
extern function net_peer_address(conn: Conn) -> Text
effects { net }
extern function net_close(conn: Conn) -> Unit
effects { net }
extern function net_close_listener(listener: Listener) -> Unit
effects { net }

extern function net_close_write(conn: Conn) -> Unit
effects { net }

extern function net_read_within(conn: Conn, max: I64, ms: I64) -> Result<Bytes, Text>
effects { net, clock }
extern function net_accept_within(listener: Listener, ms: I64) -> Result<Conn, Text>
effects { net, clock }
extern function net_connect_within(address: Text, ms: I64) -> Result<Conn, Text>
effects { net, clock }
extern function net_write_within(conn: Conn, data: Bytes, ms: I64) -> Result<Unit, Text>
effects { net, clock }

type Datagram = record {
  data: Bytes
  from: Text
}

extern function udp_bind(address: Text) -> Result<UdpSocket, Text>
effects { net }
extern function udp_address(socket: UdpSocket) -> Text
effects { net }
extern function udp_send(socket: UdpSocket, address: Text, data: Bytes) -> Result<I64, Text>
effects { net }
extern function udp_recv(socket: UdpSocket, max: I64) -> Result<Datagram, Text>
effects { net }
extern function udp_recv_within(socket: UdpSocket, max: I64, ms: I64) -> Result<Datagram, Text>
effects { net, clock }
extern function udp_close(socket: UdpSocket) -> Unit
effects { net }

extern function tls_connect(address: Text, server_name: Text) -> Result<Conn, Text>
effects { net }
extern function tls_connect_within(address: Text, server_name: Text, ms: I64) -> Result<Conn, Text>
effects { net, clock }
extern function tls_connect_with_ca(address: Text, server_name: Text, ca_file: Text) -> Result<Conn, Text>
effects { net, fs }
extern function tls_upgrade(conn: Conn, server_name: Text) -> Result<Conn, Text>
effects { net }
extern function tls_upgrade_with_ca(conn: Conn, server_name: Text, ca_file: Text) -> Result<Conn, Text>
effects { net, fs }
extern function tls_accept(listener: Listener, cert_file: Text, key_file: Text) -> Result<Conn, Text>
effects { net, fs }
extern function tls_accept_within(listener: Listener, cert_file: Text, key_file: Text, ms: I64) -> Result<Conn, Text>
effects { net, fs, clock }
extern function tls_protocol(conn: Conn) -> Text
effects { net }
extern function tls_group(conn: Conn) -> Text
effects { net }

extern function unix_listen(path: Text) -> Result<Listener, Text>
effects { net, fs }
extern function unix_connect(path: Text) -> Result<Conn, Text>
effects { net, fs }
extern function unix_connect_within(path: Text, ms: I64) -> Result<Conn, Text>
effects { net, fs, clock }
```

- **UDP**: `udp_bind` binds a non-blocking UDP socket (`host:port`, port `0` picks a free port)
  and returns a `UdpSocket` handle. `udp_send` sends one datagram to `address` and returns the
  bytes sent. `udp_recv` and `udp_recv_within` return a `Datagram { data, from }` (`max` must
  be at least 1). `udp_address` returns the local `host:port` (or `""` when closed) and
  `udp_close` closes the socket.
- **TLS**: `tls_connect` and `tls_connect_within` open a TLS 1.2/1.3 client connection with
  SNI and certificate/hostname verification against system root CAs (`tls_connect_with_ca`
  verifies against a PEM CA file). `tls_upgrade` and `tls_upgrade_with_ca` use the same
  checks on an existing idle connection. Once the upgrade starts, all copies of the old
  handle are closed. Use the returned connection after a successful handshake.
  `tls_accept` and `tls_accept_within` accept on a TCP `Listener` and complete a
  server-side TLS handshake with PEM `cert_file` and `key_file`.
  All `tls_*` functions return a regular `Conn`, so `net_read`, `net_write`, `net_read_within`,
  `net_write_within`, `net_peer_address`, `net_close_write`, and `net_close` work unchanged.
  TLS enforces a minimum version of TLS 1.2, prefers hybrid post-quantum key exchange
  (`X25519MLKEM768`, falling back to classical ECDHE groups on OpenSSL < 3.5), and exposes
  `tls_protocol(conn)` and `tls_group(conn)` (returning `""` on plain TCP or closed sockets).
  TLS loads the system OpenSSL (`libssl`, preferring OpenSSL 4 / 3.x) dynamically on first use
  (`RIFT_LIBSSL` overrides the library path) and supports full deterministic record/replay.
  On macOS without OpenSSL, and always on iOS, client connections use the TLS of the system
  (macOS 12.3 or iOS 15.4 and later). On macOS `RIFT_TLS=apple` chooses it when OpenSSL is
  installed too, and `RIFT_TLS=openssl` allows only OpenSSL. The system TLS has these limits:
  - `tls_accept` and `tls_accept_within` need OpenSSL, so iOS has no TLS servers.
  - The certificate of the server must allow server use (`serverAuth`), also with a CA file.
  - `SSL_CERT_FILE` names a CA file as with OpenSSL. `SSL_CERT_DIR` is not read.
  - `net_close_write` sends no TLS end marker, so the other side reads a connection that was cut.
  - When the other side ends the connection with a TLS error, data that it sent just before can
    be lost. The program gets the error.
- **Unix domain sockets**: on Unix platforms (macOS and Linux), `unix_listen` binds a
  non-blocking `AF_UNIX` stream `Listener` at `path`, and `unix_connect` / `unix_connect_within`
  connect to `path` and return a regular `Conn`. All existing `net_accept`, `net_accept_within`,
  `net_listener_address`, `net_peer_address`, `net_read`, `net_write`, `net_read_within`,
  `net_write_within`, `net_close_write`, `net_close`, `net_close_listener`, `cancel<T>`, and
  record/replay operations work unchanged on Unix sockets. On Windows, `unix_listen` and
  `unix_connect` return `Err`.

An echo server: one task per connection.

```rift
function echo(c: Conn) -> Unit
effects { net }
{
  var going = true
  while going {
    match net_read(c, 4096) {
      Ok(b) => {
        if bytes_length(b) == 0 {
          going = false
        } else {
          match net_write(c, b) {
            Ok(_) => {}
            Err(_) => {
              going = false
            }
          }
        }
      }
      Err(_) => {
        going = false
      }
    }
  }
  net_close(c)
}

function main() -> Result<Unit, Text>
effects { io, net }
{
  const l = net_listen("127.0.0.1:8080")?
  print("listening on " + net_listener_address(l))
  var tasks: List<Task<Unit>> = []
  var going = true
  while going {
    match net_accept(l) {
      Ok(c) => {
        tasks = list_push<Task<Unit>>(tasks, spawn echo(c))
      }
      Err(e) => {
        print(e)
        going = false
      }
    }
  }
  for t in tasks {
    wait<Unit>(t)
  }
  return Ok(())
}
```

- `address` is `host:port`: an IPv4 address (`127.0.0.1:8080`), an IPv6 address in
  brackets (`[::1]:8080`), or a name (`localhost:8080`). The system's resolver finds the
  addresses of a name on a thread for blocking calls, and `net_listen` and
  `net_connect` try them in order. Port 0 in `net_listen` takes a free port;
  `net_listener_address` returns it.
- `net_accept` waits for the next connection. `net_connect` waits until the connection
  is made or refused.
- `net_read(c, max)` returns 1 to `max` bytes (at most 65,536) as soon as some arrive,
  and an empty `Bytes` at the end of the stream. A `max` below 1 is a run-time error.
- `net_write` writes all of `data`, or returns `Err`. When the other side closed the
  connection, a write returns `Err`. No signal stops the program.
- A failed call returns `Err` with the system's message, such as
  ``cannot connect to `127.0.0.1:9`: Connection refused``. It does not stop the
  program.
- `net_close` and `net_close_listener` close. A second close does nothing. After a
  close, `net_read`, `net_write`, and `net_accept` return `Err("the connection is
  closed")` or `Err("the listener is closed")`, also a call that waits in another task
  when the close comes. `net_peer_address` and `net_listener_address` then return the
  empty text.
- `net_close_write` closes the writing side only (a half close): the other side reads
  the end of the stream, and this side can still read, so a client can send a request,
  close its writing side, and read the answer, and a server can answer, close its
  writing side, and read until the client closed, so the client reads the answer before
  the connection closes. After it `net_write` and `net_write_within` return
  `Err("the connection is closed for writing")`, also a write that waits in another task
  when it comes. A second call does nothing, and a call on a closed connection does
  nothing. A trace has it as a line of its task, as `net_close`.
- A `Listener` or a `Conn` that no value refers to is closed.
- Two tasks can use one connection, for example one reads and one writes. One task at a
  time reads a connection and one at a time writes it: another task waits its turn. So
  two `net_write`s are never mixed, and each `net_read` gets the bytes of one read.
- `net_read`, `net_accept`, `net_connect`, and `net_write` wait for as long as the other
  side stays silent. `net_read_within`, `net_accept_within`, `net_connect_within`, and
  `net_write_within` are the same calls with a time limit, `ms` milliseconds for the
  whole call: the turn the task waits for on a connection that another task reads or
  writes, the search for a name in `net_connect_within`, and every part of a write.
  When the time ends first the call returns `Err(timed_out())` (see `receive_within`).

  ```rift
  match net_read_within(c, 4096, 30000) {
    Ok(b) => {
      serve(c, b)
    }
    Err(e) => {
      if e == timed_out() {
        net_close(c)      // the client sent nothing for 30 seconds
      }
    }
  }
  ```

  - A limit too far for the clock (more than about 292 years of milliseconds, such as
    the largest `I64`) is no limit: the call is the one without it, and a task that
    waits in it is listed when `main` returned.
  - With `ms` of 0 or less the call does not wait: it returns what is ready now, or
    `Err(timed_out())`. A `net_connect_within` to a name then returns
    `Err(timed_out())`, as the search for a name waits.
  - A call that timed out leaves the socket as it was: the next read gets the bytes
    that came later, and the next accept the next connection. When the time ends as
    the bytes come, the call returns the bytes or `Err(timed_out())`, and in the second
    case the bytes are there for the next read.
  - A `net_write_within` that timed out may have written a part of `data`: close the
    connection. A `net_connect_within` that timed out closed the connection it was
    making.
  - A `max` below 1 in `net_read_within` is a run-time error, as in `net_read`.
  - A task that waits in one of them does not make `the entry returned while tasks
    waited on the network`: the wait ends by itself, so after `main` returned well the
    run goes on until it does, as for a `sleep_ms`. A loop that accepts with a time
    limit for ever keeps the run going for ever.
- A `Listener` and a `Conn` are handles, as a channel is: copying one, or passing it to a
  `spawn`, gives the same socket. They can be anywhere a channel can be, so a function can
  open a connection and return it. They cannot be compared, ordered, or used as map
  keys, and a law cannot take one. A type named `Listener` or `Conn` in a module hides
  the built-in type in that module.
- `rift_run` opens real sockets, in the program's own process. Its `timeout_ms` stops a
  server that does not end.

## Built-in standard modules

Sixteen pure-Rift standard modules are embedded in the compiler and loaded lazily on `import <module>` with zero package setup. A local file or installed `rift pkg` dependency declaring the same module name shadows the built-in module.

| Module | What it provides | Key entry points |
| --- | --- | --- |
| `std_time` | UTC calendar dates, RFC 3339, HTTP dates, durations | `from_unix_ms`, `to_unix_ms`, `parse_rfc3339`, `format_rfc3339`, `format_rfc3339_ms`, `now_rfc3339`, `format_http_date`, `ms_of_seconds`/`ms_of_minutes`/`ms_of_hours`/`ms_of_days`, `format_duration` |
| `std_url` | RFC 3986 URL & query parsing and resolution | `parse`, `format`, `effective_port`, `resolve`, `parse_query`, `query_get`, `query_get_all`, `format_query` |
| `std_path` | POSIX path manipulation & traversal-safe joining | `is_abs`, `normalize`, `join`, `safe_join`, `basename`, `dirname`, `extension`, `stem`, `with_extension`, `split_components` |
| `std_cli` | Declarative CLI option/flag parsing & help text | `parse_args`, `parse_program`, `has_flag`, `get_text`, `get_text_or`, `get_int`, `get_all`, `positionals`, `format_help` |
| `std_regex` | Linear-time Thompson NFA regular expressions | `compile`, `is_match`, `find`, `find_all`, `captures`, `split`, `replace`, `replace_all` |
| `std_csv` | RFC 4180 CSV parsing and serialization | `parse`, `parse_with`, `stringify`, `stringify_with`, `parse_records` |
| `std_toml` | TOML v1.0 parser and typed value lookup | `parse`, `get_path`, `get_text`, `get_int`, `get_float`, `get_bool`, `get_array`, `get_table` |
| `std_json` | Typed JSON extraction, dot-path navigation, and object builders | `parse`, `stringify`, `parse_object`, `parse_array`, `get`, `at`, `get_text`/`get_int`/`get_float`/`get_bool`/`get_array`/`get_object`, `req_text`/`req_int`/`req_float`/`req_bool`/`req_array`/`req_object`, `get_path`, `field`, `object`, `array`, `set`, `merge` |
| `web_http` | HTTP/1.1 & HTTPS server, routing, cookies, SSE | `ServeConfig`, `Request`, `Response`, `serve_on`, `serve_tls_on`, `match_route`, `read_request`, `parse_request`, `body_text`, `body_json`, `json_response`, `text_response`, `html_response`, `bytes_response`, `with_header`, `with_cookie`, `bad_request`, `unauthorized`, `forbidden`, `not_found`, `no_content`, `redirect`, `sse_event`, `sse_response` |
| `web_client` | HTTP/HTTPS client with retries, chunked decoding, redirects | `ClientConfig`, `ClientRequest`, `ClientResponse`, `RetryConfig`, `default_config`, `default_retry_config`, `request`, `request_stream`, `request_with_retry`, `get`, `get_json`, `post_json`, `put_json`, `patch_json`, `delete_req`, `response_text`, `response_json`, `header`, `with_header`, `with_bearer` |
| `web_html` | Auto-escaping SSR HTML builder | `doc`, `render`, `el`, `t`, `raw`, `frag`, `attr`, `escape_html`, `div`, `h1`, `p`, `a`, `ul`, `li`, `form`, `input`, `button`, `table` |
| `web_auth` | Signed session tokens, bearer parsing, tenant/role scoping | `AuthSession`, `TenantScope`, `sign_session`, `verify_session`, `bearer_token`, `scope_for`, `require_role`, `bounded_limit`, `debit_balance` |
| `web_mw` | CORS, CSRF, rate limiting, access logs, static file serving | `CorsConfig`, `default_cors`, `cors_preflight`, `with_cors`, `csrf_token`, `verify_csrf`, `new_rate_limiter`, `allow`, `close_rate_limiter`, `format_access_log`, `safe_static_relpath`, `serve_static` |
| `web_sse` | Reader of `text/event-stream` bodies, for use with `web_client.request_stream` | `Event`, `Reader`, `reader`, `feed` |
| `web_webhook` | Timestamped HMAC-SHA256 webhook signing & verification | `sign_payload`, `parse_signature_header`, `verify_signature`, `verify_sha256_header`, `deliver_webhook` |
| `web_ws` | RFC 6455 WebSocket upgrade, framing, and messaging | `WsMessage`, `WsConn`, `is_upgrade`, `accept`, `send_text`, `send_binary`, `send_ping`, `send_pong`, `recv`, `close` |

Built-in standard modules are read-only, excluded from user `rift check` example counts and non-strict stop summaries by default, and work automatically with `rift run`, `rift trace`, `rift build`, `rift build --aot-c`, and `rift build --wasm`. Under strict stop verification (`proved`, `rift check --deny-open`, `rift build --deny-open`, `rift check --policy` with `block_open_stops`, `rift verify --strict`, or `Project::transact` with `block_open_stops`), any built-in standard-module definition transitively reachable from strict user code is also checked and its unproved stop sites are reported. Array bounds, shape, and axis checks (`array_*`) are currently listed in `not_analysed`.

## Run-time errors

These stop the program and print the call stack, innermost call first:

- Integer overflow in `+`, `-`, `*`, `/`, `%`, or `-x`. Each integer type has its own range.
- A shift count below 0 or not below the width of the type, in `<<` or `>>`.
- Division by zero for integers. `F64` follows IEEE rules instead.
- A false `requires` or `ensures` condition.
- More than 100,000 nested calls.
- `random_below` with a limit of 0 or less, `random_bytes` with a count outside 0 to 1048576, and `set_exit_status` outside 0 to 255.
- A list index outside the list, in `items[i]`, `list_set`, or `list_update`, and a `list_slice` range
  outside the list, and a `list_insert` or `list_remove` position outside the list.
- A byte index outside the bytes, in `b[i]` or `bytes_set`, a `bytes_slice` range or a
  `bytes_find` or `bytes_find_byte` start outside the bytes, a `bytes_u16_le` (or another reading function)
  position whose bytes are not all in the bytes, and a value outside 0 to 65535 in
  `bytes_push_u16_le` or `bytes_push_u16_be`.
- `list_sort_by_keys` with a different number of keys and items.
- `net_read` with a `max` below 1.
- `channel` with a capacity below 1, a `send` to a closed channel, closing a closed
  channel, and every task waiting (see "Channels").
- A `text_slice` range outside the text, an empty separator in `text_split` or
  `text_replace`, an invalid code in `text_of_codes`, and `int_of_f64` with NaN or a
  number outside `I64`, and `text_of_f64_fixed` with decimals outside 0 to 17.

`rift stops` lists the places where most of these can start and says which are proved
not to happen (see "Proved sites").

With `--json`, the error goes to stderr as one object:

```json
{"ok":false,"error":"division by zero",
 "trace":[{"function":"shop.split","file":"shop.rift","line":12,"column":10}]}
```

A call stack deeper than 40 frames is shortened to the 32 innermost and the 8
outermost frames. `trace_omitted` is then the number of frames left out between
them. `rift_run` returns the same `trace` and `trace_omitted`.

A run-time error in a task stops the program at the `wait` for the task, not at the
`spawn`. The call stack is the task's frames, then a line that names the function and
the position of the `spawn`, then the frames of the function that waited, from the
`wait`:

```
rift: run-time error: division by zero
  at app.divide (app.rift:2:10)
  at app.half (app.rift:6:10)
  task spawned at app.main (app.rift:12:13)
  at app.main (app.rift:14:21)
```

With `--json` and in `rift_run`, the line of the spawn is a frame of `trace` with
`"spawn":true`. When a task waits for a task that failed, each `spawn` has its line. The
step limit is not held in a task: when the steps run out inside a task, the program
stops there, and so does a replay that no longer matches its trace.

### Proved sites

For unsigned `a % b`, Rift can prove that `a <= b` and `b > 0`.
Then the remainder is zero when the operands are equal. Otherwise it is `a`.
Rift uses both cases to check postconditions on a direct return.
The native JIT can also use a comparison in place of division.
For example, a circular buffer can use `return (i + 1) % n` with `requires i < n`.
The postcondition `ensures result < n` alone permits a function that always returns
zero. Add `ensures i + 1 != n || result == 0` and
`ensures i + 1 >= n || result == i + 1` to specify both cases.

A site is one place in a function or a law where a run-time error can start: an
operator, an index, a call of a prelude function that stops on some arguments, a call of
a function with a `requires`, or an `ensures` line. The checker decides each site:

- `proved`: the error cannot happen on any run that passes the function's `requires`.
- `open`: not proved. The report gives the condition that would prove it, as Rift
  source over the names in scope.
- `fails`: the error happens on every run that reaches the site. This is `STP002`.

The rule the verdicts keep: a program with no `open` site and no site that `fails`
does not stop with an error of one of the kinds below, wherever the error is raised, in
its own code or in the prelude's, in a run or in a replay of a trace. A replay makes
the checks of a run: `random_below`, `random_bytes`, `net_read`, `net_read_within`, and
`set_exit_status` stop on a bad argument also when the trace has a result for the call.
The time limit of a call (`ms`) is no site: no value of it stops a run.

```
$ rift stops app
app.get app/app.rift:4:10 index `[]` open: i >= 0 && i < list_length<I64>(xs)
app.safe app/app.rift:9:12 index `[]` proved
index: 2 sites, 1 proved, 1 open, 0 fail
stops: 2 sites, 1 proved, 1 open, 0 fail
stops: not analysed: more than 100,000 nested calls; the step limit; ...
```

Each line is the function, the position, the kind, the operator or function, and the
verdict. To prove an open site, make its condition true where the site is: test it with
an `if` before the site, or write it as a `requires` of the function. A `requires` moves
the question to each caller, where the call is a site of kind `requires`.

The kinds:

| Kind | The error |
|---|---|
| `overflow` | The result of `+`, `-`, `*`, `/`, `%`, or `-x` does not fit the integer type |
| `zero_division` | `/` or `%` by zero |
| `shift` | A count of `<<` or `>>` below 0 or not below the width of the type |
| `index` | An index outside a list or bytes: `items[i]`, `list_set`, `list_update`, `list_insert`, `list_remove`, `bytes_set`, and the reading functions such as `bytes_u16_le` |
| `range` | A range outside a list, bytes, or text (`list_slice`, `bytes_slice`, `text_slice`), and a `bytes_find` or `bytes_find_byte` start outside the bytes |
| `separator` | An empty separator of `text_split` or `text_replace` |
| `requires` | A false `requires` of the function called, of a function used as a value, or of the function behind a function value |
| `ensures` | A false `ensures` at a `return` |
| `argument` | Another argument a prelude function stops on: `random_below`, `random_bytes`, `set_exit_status`, `channel`, `net_read` and `net_read_within` (their `max`), `text_of_f64_fixed`, `int_of_f64`, `text_of_codes`, `list_sort_by_keys`, `bytes_push_u16_le`, `bytes_push_u16_be`, `int_abs` of the smallest `I64`; and every call of `list_sort_by` and `list_index_by`, whose own code has sites that are not proved |
| `law` | A `return` of a law that gives `false`. It stops no run: the law is false for the input (see "Proved laws") |

A site of kind `law` is in the report and in the counts, and is never `STP001` or
`STP002`: a law that is not proved is a law that was tried, and a law that is false is
`LAW001`. One that fails does not make the exit status of `rift stops` 1: it may be
a `return false` that no run reaches. The other sites of a law are sites like those of
a function.

No site stands for these errors, and none of them is proved not to happen: more than
100,000 nested calls, the step limit, a `send` to a closed channel, a second `close`,
every task waiting, a list from `list_range` that needs more memory than there is.

What the checker knows at a site:

- The range of each integer name, each accessed integer or container field of a record
  local (`r.qty`, `list_length(r.items)`), and for each pair of integer names, record
  fields, and lengths (`list_length`, `bytes_length`, `text_length`, `map_size`) how far
  apart they can be: `i < list_length<I64>(xs)`, `start <= end`, `r.lo <= r.hi`,
  `at + 2 <= bytes_length(b)`. Reassigning a record variable updates or resets its tracked
  fields.
- What the conditions on the way say: `if`, `while`, `match` on a number, `&&`, `||`,
  `!`, and an `if` or `match` that returns early.
- The `requires` of the function. Inside the function they are true.
- After a site, that its error did not happen: after `xs[i]`, `i` is inside `xs`.
- The `requires` and `ensures` of a function it calls. The `ensures` is a fact about
  the result at the call. Write an `ensures` to carry a fact out of a function.
- What each prelude function returns: `list_push` gives a list one longer,
  `list_range(a, b)` holds numbers from `a` to below `b`, `bytes_find` gives `None`
  or a position where the part fits, `bytes_slice(b, i, j)` has `j - i` bytes,
  `int_min`, `int_max`, and `int_abs` give what their names say.
- In a `for i in list_range(a, b)` loop, `a <= i` and `i < b`. In a `while` loop,
  what is true before the loop and stays true through each pass.
- The value inside a `Some` or an `Ok` that a `match` or a `?` takes out.

What it does not know, so that a site that depends on it stays open:

- The fields of a record, the values of a union, the elements of a list (beyond one
  range for all elements of a list of integers), and the values of a map. Read a field
  into a name and test the name.
- The result of a function with effects, such as `random_below` or `read_line`.
- The product of two names, a sum of three names, and any fact that is not a range of
  one name or a difference of two. The length of `list_range(a, b)` is known when `a`
  is a number, not when both are names.
- `F64` values.
- The function behind a function value, unless the value is a named function or a
  function value written in the same function. A call of an unknown function value is
  an open site of kind `requires`. A call through a name bound to a named function
  (`const cut = text_slice`) has the sites of a direct call.
- Who calls a function that is used as a value. So a named function that stops on some
  arguments (it has a `requires`, or it is a prelude function with a check) is an open
  site of kind `requires` where it is used as a value: `list_map<I64, I64>(xs, third)`
  when `third` has a `requires`. Pass a function value written in place that makes the
  test (`fn(i: I64) -> I64 { if i >= 0 && i < 3 { return third(i) } return 0 }`), or
  a function without a `requires`.
- What a task does: a `spawn` gives the function that spawns no fact. The `requires`
  of a spawned call is a site of the task: the report says `in the spawned task`
  (`"task":true` in JSON), because its error stops the task, and the function that
  spawned it only at a `wait` for the task. When it fails, `STP002` says that the task
  stops every time it runs.

The checker gives up on a definition after a fixed amount of work and leaves the sites
it has not decided open; `rift stops` marks them.

`rift stops [PATH...]` takes `--fn NAME` (a name or `module.name`), `--kind KIND`,
`--open` (only the sites that are not proved), `--prelude` (the sites of the prelude's
own code too), and `--format json`. Its exit status is 1 when a site fails. The JSON
form, which `rift_stops` returns too (with `fn`, `kind`, `open`, `prelude`, and
`limit`, 200 by default, and `more`, the number of sites left out):

```json
{"sites":[{"function":"app.get","file":"app.rift","line":4,"column":10,
   "end_line":4,"end_column":15,"kind":"index","part":0,"what":"[]","verdict":"open",
   "condition":"i >= 0 && i < list_length<I64>(xs)"}],
 "counts":{"sites":1,"proved":0,"open":1,"fail":0},
 "kinds":{"index":{"sites":1,"proved":0,"open":1,"fail":0}},
 "not_analysed":["more than 100,000 nested calls","the step limit"]}
```

`rift check` ends with the counts (`stops: 2 sites, 1 proved, 1 open, 0 fail`) and the
errors that are not analysed; with `--json` they are in `stops`. An open site is in the
report only, unless `rift check --deny-open` is used or the file has the line `proved`
after its module name: then it is `STP001`, with the condition as a note. `rift_status`
has the counts in `stops`.

A proved site of the kinds `overflow`, `zero_division`, `shift`, `requires`, and
`ensures` has no check when the program runs as machine code or in the typed
interpreter (`--native typed`, the default, and `tir`). A call whose `requires` sites
are all proved enters the function after its `requires` checks. Every other call is
checked as before, and so is every way into a function from outside the program: the
entry of a run, `rift_run`, an example, a law, a function value, a `spawn`. A `requires` or
`ensures` line that calls a function still makes the call, so a run counts the same
steps. An index, a range, and the arguments of the prelude functions keep their checks.
The bytecode interpreter (`--native off`) keeps every check. The output, the errors with
their call stacks, the step counts, and the traces are the same in the three modes.

`rift run --audit-proofs` keeps every check in every mode and watches every proved
site. A check that fails at a proved site is a defect of Rift, not of the program. The
run then ends with `internal: a proved site stopped`, the kind, the function, the
position and source of the site, and the error, and the exit status is 101. For a
`requires` it names the line that failed and the call. Report such a run. The
environment variable `RIFT_AUDIT_PROOFS=1` does the same for every run of a process.

### The last `Err`

The run remembers the last `Err` that the program made and each `?` that returned it.
The run reports this when it stops with a run-time error. With `--json` and in
`rift_run`, it also reports this when the run ends with an exit status other than 0. The `Err` can be a different one from the cause of the
failure. Use it as a first place to look.

With `--json`, a run-time error has a `last_error` field beside `trace`:

```json
"last_error": {
  "made": {"function":"shop.parse","file":"shop.rift","line":5,"column":12},
  "passed": [{"function":"shop.load","file":"shop.rift","line":11,"column":21}],
  "passed_omitted": 0
}
```

`made` is where `Err(...)` was written. It is `null` when a built-in function made the
`Err`, for example `json_parse`. `passed` lists the `?` positions the `Err` returned
through, in order. It keeps the first 8 and the last 56, and `passed_omitted` is the
number left out between them. The field is absent when the program made no `Err`.
`Option` values and `None` are not tracked.

`rift_run` returns the same `last_error`. A run that ends normally with an exit status
other than 0 reports `exit_status` and `last_error` instead of `trace`. `rift run --json`
then prints them to stderr as one object with `"ok":true`.

When the entry returns `Err(text)`, the run ends normally. The result has
`exit_status` (1 unless the program set another status), `returned_error` (the text),
and `last_error` when the program made an `Err`. `rift run --json` prints them to
stderr as one object with `"ok":true`, in place of the text:

```json
{"ok":true,"exit_status":1,"returned_error":"no such file",
 "last_error":{"made":{"function":"shop.parse","file":"shop.rift","line":5,"column":12},
               "passed":[],"passed_omitted":0}}
```

Without `--json`, `rift run` prints only the text of the `Err`. The text is not an
effect and is not in a trace.

Without `--json`, `rift run` prints these lines to stderr after the call stack of a
run-time error. It prints nothing extra when the program ends normally, also with a
nonzero exit status:

```
last Err made at shop.rift:5:12 in shop.parse
  passed `?` at shop.rift:11:21 in shop.load
```

When a built-in function made the `Err`, the first line is
`last Err made by a built-in function`.

## Record and replay

Every effect goes through the runtime. `rift run --record run.trace` writes each effect
call and its result. `rift run --replay run.trace` runs the program again and returns
the recorded results instead of performing the effects, so the run is identical.
Replay stops with an error when the program makes a different effect call than the
trace has.
Each effect of a task records the task's id as `task`. The `k`-th task that the task
with id `p` spawns has id `p.k`: the first two tasks the entry spawns are `1` and `2`,
and the first task that task 2 spawns is `2.1`. The entry's effects have no `task`.
In a trace whose every line is the entry's, a spawned task has no line: a call of it is
a divergence.
Replay matches each effect call with the next recorded call of the same task, and
writes the output in the order of the trace. When replay stops at a call of a task,
the error names the task and the number of the call among the calls of the task.
A trace replays only for the function it was recorded for. A trace records a hash
of the program: the text of every project file and its path inside the project, not
the built-in prelude. The same
project gives the same hash wherever it is on disk and however its path is written
on the command line. When the hash differs from the program's, `rift run` prints a
note and `rift_run` returns `program_changed: true`; the replay still runs.
A trace also records each `send`, `receive`, and `close`: the channel, the operation, and
its number in the channel's order (`{"channel":"#1","op":"send","n":3,"task":"2"}`), not
the value. A channel's id is the id of the task that made it and its number among the
channels that task made: `#1` is the entry's first, `2#3` the third of task 2. In a
replay each operation waits until the channel has done the operations recorded before
it, so every channel sees the recorded order, on any number of threads, and a run whose
output depended on which task got a value first replays to the same output. An
operation that the trace does not have next for its task, or has with another channel,
operation, or number, is a divergence, as for an effect. A trace of a run that stopped
because every task waited has `"waiting":true`; replay of any other trace in which every
task waits diverges.
The line of a `send` or a `receive` is written when the operation is done, so one that
waited when the run stopped has no line (see "A run that did not end well"). In a trace
of a run that ended well, an operation with no line left is a divergence.
The line of a slow effect is written when the effect ends, so the lines of tasks whose
effects overlapped are in the order the effects ended. A replay performs no effect, and
each returns at once. Tasks pass values to each other only through channels and `wait`,
whose order the trace fixes, so a replay on any number of threads writes the recorded
output without the order in which the effects ended. A slow effect that had not ended
when the run stopped has no line (see "A run that did not end well").
A `sleep_ms` is a line of its task (`{"effect":"sleep_ms","args":[50],"result":null,"task":"1"}`),
written when the sleep ended. A replay does not sleep: the call returns at once. A
`sleep_ms` that had not ended when the run stopped has no line (see "A run that did not
end well").
A call of the network with a time limit is a line as any call of the network, with its
result, `Err("timed out")` included
(`{"effect":"net_read_within","args":[{"conn":"#2"},4096,30000],"result":{"tag":1,"values":["timed out"]}}`).
A `receive_within` that got a value or the close is a `receive` line with its number,
as a `receive`. One whose time ended first is a line of its task with no number, as it
took no place in the channel's order: `{"channel":"#1","op":"timed_out","task":"2"}`. A
replay takes no time and decides nothing: it follows the line, so a `receive_within`
waits for its turn as a `receive` does or returns `Err(timed_out())` at once, and the
output is the recorded one on any number of threads. `rift trace` shows the second as
an event of kind `timed_out` with its channel.
A `select` writes one line, for the arm it took. A `receive` or a `send` arm writes the
line the operation writes alone, with its channel and its number. Any other arm writes a
line of its task: `{"effect":"select","args":["after"],"result":null}` for `after`,
`["otherwise"]` for `otherwise`, and `["wait",2]` for a `wait` arm, with the arm's number
among the `receive`, `send`, and `wait` arms of the `select`, from 1. A replay takes the
arm the line names and performs no other: a channel line names the first arm with that
operation on that channel, which is the one a run takes when two arms have it. It waits
for no time: an `after` that was taken is taken at once. A line that names no arm of the
`select` is a divergence. A `select` that had taken no arm when the run stopped has no
line (see "A run that did not end well").
A failed effect call is recorded too, and replay reproduces the failure. A trace
result that does not have the effect's return type stops the program with an error.
An argument that is a `Bytes` of more than 1,024 bytes is written as its SHA-256 and its
length: `{"bytes_sha256":"...","length":23040}`. A replay compares both with the argument
the program passes, so a changed byte is a divergence, and the message shows the two
hashes. `rift trace` shows the bytes themselves, which the program makes again in the
replay. A result is always written whole.

A `close` never waits: a `close` with no line left is a divergence, unless the trace
says its task was stopped before it came there (see "A run that did not end well").

A trace of a run that ended normally also records what the entry returned, as
`returned` in the header line: `{"ok":true}` or `{"error":"text"}`. Replay returns the
same result, so it writes the same stderr line and ends with the same exit status.
A trace without `returned` (a run that stopped with a run-time error, or a trace
from an older version) is never compared for the result.

A call of the `net` effect is a line of its task, with its arguments and its result.
A `Listener` or a `Conn` is written as its id, made as a channel's: `{"conn":"2#1"}` is
the first socket that task 2 made. `net_listen`, `net_accept`, and `net_connect` each
take the next number of their task, also when they fail. A replay opens no socket and
returns the recorded results, so a recording of a server replays with no network and
no client, on any number of threads. Two tasks that use one connection each get their
own recorded results: the trace needs no order between them. A call of the network
that waited when the run stopped has no line, and waits in the replay (see "A run that
did not end well"). When the trace ended while `main` had not returned, as for a server
stopped with Ctrl-C, the replay ends with the run-time error `the trace ended while
tasks waited on the network`, which lists the tasks that waited there. A recording
keeps only the id of each socket, so a socket the program let go of is closed as in a
run that does not record.

A trace holds the arguments and the result of every effect, including values read
with `env_get`, the text of files read with `file_read` or `file_read_bytes`, and every
byte read from the network. A long `Bytes` argument, such as one written to the network,
is there as its hash only. Do not commit or share a trace of a program
that read a secret.

`docs/showcase.md` in the Rift repository shows a recording of an HTTP service with a
concurrency bug (`examples/kv`) that replays with the same output on 1 and on 8 threads,
and the events of `rift trace` that show the order of the two requests that caused it.

### A run that did not end well

A recorded run that does not end well writes one more line at the end of its trace,
`stopped`: how it stopped, and where each of its tasks was. "Not well" is a run-time
error (the step limit and `every task is waiting` are run-time errors), a `main` that
returned `Err`, and `the entry returned while tasks waited on the network`.

```
{"stopped":{"error":"the program ran more than 9000 steps","by":"2","step_limit":9000,"steps":9001,"frames":[{"function":"t.work","file":"two.rift","line":14,"column":11},{"function":"t.main","file":"two.rift","line":36,"column":14,"spawn":true}],"tasks":[{"task":"","lines":2,"spawned":2,"steps":6,"state":"running"},{"task":"1","lines":2,"spawned":0,"steps":5605,"state":"send","channel":"#1"},{"task":"2","lines":1,"spawned":0,"steps":3389,"state":"running"}]}}
```

- `error` is the text of the run-time error, and `frames` its call stack, as `--json`
  prints `trace`; `frames_omitted` is there when frames were left out. A `main` that
  returned `Err` has no `error`: the header has `returned`.
- `by` is the task whose error stopped the run: the entry (`""`), or the task that found
  no steps left. `step_limit` is there when the run stopped at its step limit, and
  `steps` is how many steps the run counted.
- `tasks` lists every task that was spawned and had not ended, the entry too unless it
  returned: its id, how many `lines` of the trace are its own, how many tasks it
  `spawned`, its own `steps`, its `state`, and for a task in its own code `at`.
- `rift run --replay` refuses a `stopped` line that has no `steps` for a task, or no
  `at` for a `running` task other than `by`: it names the line and the field and exits
  with 2. A trace with no `stopped` line at all is replayed by the rule at the end of
  this section.
- A task's `steps` are the steps its own code counted, on whichever thread it ran: the
  loop passes and calls of the task itself, and none of a task it waited for, also when
  the `wait` ran that task's job on the same thread. The counts of all tasks of a run,
  ended ones too, add up to the steps the run counted. A task counts the same steps to
  the same place on any number of threads and with any `--native`.
- A run that stops with more than 4,096 such tasks, or with tasks whose ids have more
  than 65,536 numbers in all (a chain of some 360 tasks that each spawned the next),
  writes no `stopped` line: the line would be too long.

| `state` | The task |
|---|---|
| `running` | was in its own code. `at` says where the stop found it after its last step: `step` (it asked for one more and got none), `call` (it came to a call that the stopping run did not start), or `error` (it stopped with a run-time error of its own while the run was stopping). |
| `not_started` | was spawned and had not started. |
| `error` | stopped the run with its own run-time error. |
| `wait` | waited for another task in a `wait`; `for` is that task. |
| `send`, `receive`, `receive_within` | waited in that operation on `channel`. |
| `select` | waited in a `select`. |
| the name of an effect | waited in that call: `sleep_ms`, a slow effect (`read_line`, `process_run`, a call of the file system), or a call of the network. |

The lines of a `send`, a `receive`, a slow effect, a `sleep_ms`, a `select`, and a call
of the network are written when the call is done, so a call that waited when the run
stopped has no line. A `receive_within` whose limit is too far for the clock is a
`receive`, and is listed as one.

A replay of a trace with `stopped` holds each listed task to its record. The task gets
the `steps` the record has for it and no more.

Before the task has counted those steps, the recorded task was in its own code. A call
with no line left, a `spawn` that the recorded task had not made, the end of the task,
and a run-time error of the task are divergences there. The message says how many
steps the recorded task counted and what the record lists it with after them:

```
replay diverged after 1 step of task 2: the recorded task counted 4992 steps and then found no steps left, but the program called print("extra")
replay diverged after 0 steps of task 2: the recorded task counted 4992 steps and then found no steps left, but the program stopped the task with an error: index 5 is outside the list (length 1)
replay diverged after 1 step of task 1: the recorded task counted 2 steps and then waited in send on channel #1, but the program ended the task
```

| The record lists the task as | The message says the recorded task |
|---|---|
| `running`, and it is `by` in a trace with `step_limit` | `found no steps left` |
| `running` with `at` of `step` | `asked for one more when the run stopped` |
| `running` with `at` of `call` | `came to a call when the run stopped` |
| `running` with `at` of `error` | `stopped with its own error` |
| `error` | `stopped with its own error` |
| `wait` with `for` | `waited for task 1` |
| `wait` | `waited for a task` |
| `send`, `receive`, `receive_within` | `waited in send on channel #1` |
| `select`, the name of an effect | `waited in select`, `waited in read_line` |

A task listed as `not_started` had counted no step, so nothing comes before its count.

The count in the message is exact, except for a `spawn`, where the message gives the
most the task can have counted (`within the first 4096 steps of task 2`). A task that
has counted its steps and still has a line left is a divergence too: the recorded task
made that call within those steps.

With all its steps counted, the task is where the recorded run stopped it:

- A task listed in a call must come to that call (the same operation on the same
  channel, the same effect). The call waits until the replay stops. Another call is a
  divergence, with the message of a call the trace does not have.
- A task listed as `running` must do what `at` says: ask for one more step (`step`; it
  then waits until the replay stops), come to a call with no line left (`call`; the
  call waits), or stop with a run-time error (`error`). Anything else is a divergence,
  the end of the task right after its last counted step too. A step limit finds every
  task in its own code at `step`: a run is over its limit when every task that holds
  steps asks for more.
- A task listed as `not_started` waits until the replay stops at whatever it does
  first: a step, a call with no line left (a `print` or a `close` too), or a `spawn`.
- A task that stopped by itself must stop the same way: the task with the state `error`,
  the task that found no steps left (`by`, in a trace with `step_limit`), and a task in
  a `wait` for a listed task that has not ended in the replay. A call, a `spawn`, and
  the end of the task are divergences there: `replay diverged after 1 step of the
  entry: the recorded task counted 1 step and then stopped with its own error, but the
  program called file_read("/tmp/x")`. The task with the state `error` and the task in a `wait` get
  up to 64 steps more, so that the message can name the call they make; after those
  the divergence is that the program `counted more steps`.
- A `wait` of a listed task may end in the replay: the task it waited for ended while
  the recorded run stopped, and is not listed, or was in its own code and about to end.
- A call of a task that the record does not list (it ended in the recorded run) with no
  line left is a divergence.

A replay of a run that stopped at its step limit runs with that limit at most, whatever
`--max-steps` it is given, and with none. It ends with the recorded `error` and `frames`
when it came to the recorded stop: every line of the trace is matched, every listed
task came to its call and counted its steps, the replay counted as many steps in all as
the recorded run, and the task that found no steps left is in the same functions. The
output is the recorded output and the exit status the recorded one, on any number of
threads. When the replay does not come there, it ends with a divergence:

- `replay diverged: the recorded run stopped while task 1 waited in send on channel #1,
  but in the replay it ended and did not come to that call`, and the same for a task
  that did not count its steps (`stopped task 2 after 40 steps of its code`).
- `replay diverged: the program counted more steps than the recorded run, which stopped
  at its limit of 5000 steps`: a task needs steps that the recorded run did not have.
- `replay diverged: the program counted 4990 steps to the place where the recorded run
  stopped, and the recorded run counted 5000 steps`: a task that ended in both runs
  counted fewer.
- `replay diverged: the recorded run found no steps left in task 2, in t.spin, and the
  program is in t.idle, called from t.spin after the same steps`.
- `replay diverged: the program stopped with 2 recorded effect(s) unused: ` and the
  error the replay stopped with.

A replay with a `--max-steps` smaller than the recorded limit stops at its own limit
with its own error, as any run.

A replay does not find a change that comes after the place where the recorded run
stopped a task. It does not find a change in a task's own code that keeps every call,
every count, and every spawn, and only moves the task that found no steps left to
another line of the same functions: the lines of the recorded frames are not compared,
because they move with any change of the text.

A run that stopped another way (a run-time error of `main`, a `main` that returned
`Err`, every task waiting) stops the same way in the replay by itself. On more than one
thread, a task that was in its own code when such a run stopped is held to its count as
above.

A trace without `stopped` and without `"returned":{"ok":true}` (a run ended from
outside, which cannot write the line, and a trace from before the line or from before
`returned` was kept) does not say which calls waited. Its replay takes every call that
can wait and
has no line left to have waited: a `send`, a `receive`, a `receive_within`, a `select`,
a `sleep_ms`, a slow effect, and a call of the network wait until the replay stops. A
call that cannot wait (a `print`, a `close`) is a divergence. So a changed program that
makes a new call that can wait is not found by such a replay. In a trace with
`"waiting":true` and no `stopped`, a slow effect with no line left is a divergence: a
run in which every task waited had none in flight.

When every task of such a replay waits in a call with no line left, the replay stops
with a run-time error that lists what each task waits for (`task 1 waits to send`,
`task 2 waits in `read_line``). When every listed task waits on the network, it is
`the trace ended while tasks waited on the network`, as for a server stopped with
Ctrl-C, or `the entry returned while tasks waited on the network` after `main`
returned. Otherwise it is `the trace ended while tasks waited in calls that have no line
in the trace`, or `the entry returned while tasks waited in calls that have no line in
the trace` after `main` returned.

With `--tasks 1`, a replay of a recording made with `--tasks 1` and the same
`--max-steps` runs the tasks in the recorded order and stops at the recorded place, with
or without `stopped`.

### Read a trace

`rift trace PATH --replay FILE` replays the trace and prints one event per line. The
replay computes again what the trace does not hold: the value of each channel message,
the function each task runs, and the place in the source of each operation. The
program's output is not printed. The format of a trace does not change, and a recording
is not slower or larger.

Each event has:

- `seq`: its number in the run's order, from 1. Effects and channel operations come in
  the order of the trace's lines. A spawn, a `wait`, and the end of a task come right
  after the event of the task before them, and after what they need: the first event of
  a task comes after its spawn, and a `wait` after the end of the task it waited for.
- `task`: the task's id (`""` for the entry), and `fn`: the function the task was
  spawned with (`kv.worker`). `fn_args` has the spawn's arguments that are numbers,
  texts, or `Bool`s, and `null` for each other argument, so `worker(3, _)` can be told
  from `worker(4, _)`.
- `at`: the function, file, line, and column of the call that did it.
- `kind`: `effect`, `send`, `receive`, `close`, `spawn`, `wait`, `return`, `error`,
  `timed_out`, or `select`.
- For an effect: `effect`, `args`, and `result` or `error`, as the trace has them.
- For `send`, `receive`, and `close`: `channel`, `n` (the operation's number in the
  channel's order), and `value`, the message as an example's note writes values
  (`Op.Count("acct0")`). A channel, a listener, or a connection inside a message is
  written with its id (`Ask { op: Op.Sum, reply: Channel 2#1 }`), and a task as `Task`,
  the same on any number of threads. A send has `to`, the task that received the message, and a
  receive has `from`, the task that sent it. A receive from a closed channel has no
  `value`. A `receive_within` that got a value or the close is a `receive`. One whose
  time ended first is a `timed_out`, with `channel` only.
- For `spawn`: `child` and `child_fn`. For `wait`: `waited`, the task waited for. For
  `return`: `result`, or `failed` with the message of the task's run-time error.
- A `select` is one event, of the arm it took: a `receive`, a `send`, or a `wait` as
  above, or, for `after` and `otherwise`, an event of kind `select` with `took`
  (`"after"` or `"otherwise"`). Each has `select_arm`, the number of the arm among the
  `receive`, `send`, and `wait` arms of the `select`, from 1 (the number after the last
  of them for `after` and `otherwise`), `at` the arm, and `trace_line`. The `wait` of
  an arm comes at its line, as an effect does.
- For an effect and a channel operation: `trace_line`, its line in the trace file.

A value longer than `--value-bytes` (200 by default) is cut, and the event has
`"cut":true`; an argument or result of an effect that is cut becomes a text of the first
bytes of its JSON. A value whose type is a type parameter at the operation is written
without names: a case as `#tag(...)`, a record as `{...}`. A run that ended badly (a run-time error, a replay that diverged, every
task waiting, `STRANDED`) gives every event up to its end and then one `error` event
with `message`, and `waiting`, the tasks that waited and in what, when there are any. A
trace that does not parse gives the error a replay gives, and no event.

Filters, each of which an event must pass:

- `--task ID` (repeat for more), `--fn NAME` (`module.name` or `name`);
- `--channel ID`, `--effect NAME`;
- `--from SEQ`, `--to SEQ`;
- `--grep TEXT`: the events whose printed line holds the text;
- `--around SEQ --context N`: the `N` events (5 by default) before and after event
  `SEQ`, of the tasks that took part in it: its task, the other end of a message, and
  the task a spawn made or a `wait` waited for;
- `--message CHANNEL:N`: the send and the receive of one message (`--message '#2:5'`);
- `--limit N`: at most `N` events.

`--summary` prints no events: per task its function, the count of each kind of event,
and its first and last `seq`; per channel its element type, sends, receives, and
whether it was closed. `--format json` prints one JSON object per line, the default
when standard output is not a terminal; `--format text` prints a line a person can
read. The replay uses one thread unless `--tasks` is given; the events are the same on
any number of threads. `--native` works as for `rift run`.

`rift_trace_events` takes the same filters (`task` is a list, `message` is
`CHANNEL:N`) and returns `events`, `matched`, the count of events that passed, and
`omitted`, the count left out past `limit` (100 by default). With `summary` it
returns `summary` instead. It replays in a separate process, as `rift_run` does.

## Diagnostics

`rift check --json` prints one object:

```json
{"version":1,"ok":false,"errors":1,"lints":0,"examples":{"run":3,"failed":0},
 "laws":{"run":2,"failed":0},"stops":{"sites":9,"proved":7,"open":2,"fail":0},
 "law_verdicts":[],"definitions":12,"elapsed_ms":0.8,
 "diagnostics":[{"code":"EFF001","severity":"error",
   "message":"`print` uses effect `io`, which `main` does not declare",
   "file":"app.rift","line":5,"column":3,"end_line":5,"end_column":14,
   "symbol":"main","notes":[],
   "repairs":[{"kind":"add_effect","title":"Add `io` to the effects of `main`",
     "edits":[{"file":"app.rift","line":3,"column":19,"end_line":3,"end_column":19,
               "text":"\neffects { io }"}]}]}]}
```

- Lines and columns start at 1. Columns count characters.
- If a return expression names a function instead of its result, `TYP001`
  can offer `call_function`. This adds `()` for a function with no parameters,
  no effects and an exact return type match.
- A repair is a list of edits. Apply all edits of one repair, from the last
  position to the first. Each repair produces code that checks clean for that error.
- Each repair is computed against the text as it is now. Apply one repair, then
  check again before applying another; two repairs from one check can overlap.
- Codes are stable. Messages can change.
- `severity` is `error`, `lint`, `example`, `law`, or `stop`. A lint marks code that works but should
  change. Lints do not count as errors: they do not block `rift_edit`, `rift_run`, or
  `rift check`. A function gets lints only when it has no errors, and a file gets import
  lints only when none of its definitions has an error. Apply a lint's repair with
  `rift_fix`, like an error's.
- `example` marks an example that is false (`EXA001`) or that stopped (`EXA002`). These
  do not count as errors and do not block `rift_edit` or `rift_run`. `rift check` exits
  with status 1 and `ok` is `false` when an example fails.
- `stop` marks a site that stops every run that reaches it (`STP002`), and a site that
  is not proved where proof is asked for (`STP001`; see "Proved sites"). These do not
  count as errors and do not block `rift_edit` or `rift_run`. `rift check` exits with
  status 1 and `ok` is `false` when there is one.
- `law` marks a law that is false (`LAW001`), that stopped (`LAW002`), or whose
  `requires` let too few inputs through (`LAW006`). These behave like `example`: they do
  not block `rift_edit` or `rift_run`, and `rift check` exits with status 1 and `ok` is
  `false`.
- `examples` gives how many examples ran and how many of them failed, and `laws` how
  many laws ran and how many of them failed. `rift_status` and `rift_diagnostics` return
  them too.
- `law_verdicts` says for each law whether it is `proved` for every input, `tried`, or
  `fails` (see "Proved laws"). `rift_status` returns it too.
- The `rift_edit` result has `failed_examples`: the failed examples of each function
  whose examples ran again because of the change, in any file. It has `failed_laws`: the
  failed laws that ran again because of the change, in any file.

| Code | Meaning |
|---|---|
| SYN001–SYN007 | Syntax error. Only the definition that has it is affected. |
| SYN009 | A bit operator next to a different bit operator or next to `+ - * / %` without parentheses. The message gives both readings |
| NAM001 | Unknown name |
| NAM002 | Defined or listed twice |
| NAM003 | Unknown type, or not a type |
| NAM004 | Unknown module, or module not imported |
| NAM005 | Name style is wrong |
| NAM006 | Name already defined in this function |
| TYP001 | Wrong type |
| TYP002 | Wrong number of arguments or values |
| TYP003 | Wrong number of type arguments, or omitted type arguments could not be inferred |
| TYP004 | Not callable, or not a value |
| TYP005 | Unknown field |
| TYP006 | Missing record fields |
| TYP007 | Type cannot be determined; add a type to the variable |
| TYP008 | Operator does not apply to these types |
| TYP009 | Assignment to a constant |
| TYP010 | Number literal does not fit its type |
| TYP011 | Unused value, or a statement that does nothing |
| TYP012 | Union without variants |
| TYP013 | Map key type is not `Bool`, `Text`, `Bytes`, an integer type, or a nominal type over one |
| TYP014 | Type argument has no order, or cannot be compared with `==`, where the function needs it |
| TYP015 | `?` does not fit: not a `Result` or `Option`, a different error type, or a function that returns something else |
| EFF001 | Missing effect |
| EFF002 | Unknown effect |
| EFF003 | Effect or `..name` listed twice |
| EFF004 | `..name` in an effects clause does not name a function parameter |
| EFF005 | Invalid effect operation, duplicate handler, or incompatible handler function |
| CLO001 | Function value reads a `var` or changes a variable of the enclosing function. Repair for reads: copy the `var`s to constants first |
| MAT001 | `match` does not cover every case |
| MAT002 | Pattern does not fit the value |
| MAT003 | Case already covered |
| MAT004 | Pattern has the wrong number of values |
| MAT005 | Pattern is missing the union name |
| MAT006 | A `match`, or all the matches of one function together, is too complex to check; split it |
| MAT007 | Name bound inside a pattern with `\|` |
| RET001 | Function can end without returning a value |
| RET002 | Code after `return`, `break`, or `continue` never runs |
| LOP001 | `break` or `continue` outside a loop |
| EXT001 | Bare `extern` outside the prelude |
| EXT002 | Invalid `extern "C"` declaration (missing `ffi` effect, unsupported type, generics, or too many arguments) |
| SYN008 | Code, or the type of a value, is nested too deeply |
| VER001 | `replaced_by` names an unknown function or one in another module |
| VER002 | `replaced_by` names something that is not a function |
| VER003 | A function names itself in `replaced_by` |
| EXA001 | Example: an example is false |
| EXA002 | Example: an example stopped with a run-time error or at the step limit |
| EXA003 | An example uses an effect |
| EXA004 | An example does not call its function |
| LAW001 | Law: a law is false for an input |
| LAW002 | Law: a law stopped with a run-time error or at the step limit |
| LAW003 | A law uses an effect |
| LAW004 | A law parameter has a function type, or a type with no finite value |
| LAW005 | A law is called or used as a value |
| LAW006 | Law: the `requires` of a law let fewer than 20 of its inputs through |
| LAW007 | `lemma` names something that is not a `law` |
| LNT001 | Lint: a variable is never used. Repair: replace its name with `_`. Names that start with `_` and parameters are not linted. |
| LNT002 | Lint: a `var` never changes. Repair: declare it with `const`. |
| LNT003 | Lint: a function declares effects it does not use. Repair: remove them. |
| LNT004 | Lint: a comparison with `true` or `false`. Repair: the simpler expression. |
| LNT005 | Lint: no definition in the file uses an imported module. Repair: remove the `import` line. Not reported while the file has an error. |
| LNT006 | Lint: a task is never waited or cancelled. Repair: add the `wait`. |
| TSK002 | `spawn` of a function value or a constructor; spawn a named function |
| TSK003 | `spawn` of a prelude function of the runtime |
| TSK004 | `spawn` of a function with `..name` in its effects |
| CHN002 | `channel` with a negative literal capacity |
| SEL001 | An arm of a `select` that is not `receive<T>(channel)`, `send<T>(channel, value)`, `wait<T>(task)`, `net_accept(listener)`, `net_read(conn, max)`, `udp_recv(socket, max)`, `after MS`, or `otherwise` |
| SEL002 | A `select` with two `after` arms, two `otherwise` arms, or one of each |
| SEL003 | `as name` on an arm with no result: a `send`, `after`, or `otherwise` |
| SEL004 | A `select` with no arm |
| SEL005 | An arm that is the same operation on a channel or socket name that an earlier arm already has: it is never taken |
| STP001 | Stop: a site is not proved, with `rift check --deny-open` or in a file with a `proved` line. The note has the condition that would prove it. |
| STP002 | Stop: a site stops every run that reaches it |
| SYS001 | `profile system` forbids GC/runtime-managed types (`Text`, `List`, `Map`, `Task`, `Channel`, sockets, function values) and `app`-profile types |
| SYS002 | `profile system` cannot call `app` functions or heap-allocating/runtime prelude functions (the call boundary is one-way: `app` may call `system`) |
| SYS003 | `profile system` forbids `spawn`, `select`, and runtime-managed effects (only `effects { ffi }` is allowed) |
| SYS004 | Invalid `repr(C)` record (type parameters, zero fields, non-C-ABI field type, or recursive cycle) |
| SYS005 | Linear resource violation (unconsumed linear value, double use, branch mismatch, loop consumption, closure capture, or `consume` outside the defining module) |
| SYS006 | Invalid `inout` reference (missing/extra `inout`, immutable or non-local argument, aliasing two `inout` args, a change of an `inout` argument in a later argument of the call, first-class function value or `spawn`, `extern` function, or consumed `inout` linear parameter) |

## C FFI

A module can call non-variadic C functions from dynamic libraries (or from the current
process, such as `libc` / `libm`) with `extern "C"`:

```rift
extern "C" "libm" function sin(x: F64) -> F64
effects { ffi }

extern "C" "libc" "abs" function c_abs(x: I32) -> I32
effects { ffi }

extern "C" "./libmath.dylib" function dot2(ax: F64, ay: F64, bx: F64, by: F64) -> F64
effects { ffi }
```

- The first string is the ABI (`"C"`).
- The second string is the library name or path (`""`, `"libc"`, or `"libm"` searches the
  process's loaded libraries via `RTLD_DEFAULT`; bare library names try `.dylib` on macOS
  and `.so` on Linux).
- An optional third string gives the C symbol name when it differs from the Rift function
  name.
- Every `extern "C"` function must declare `effects { ffi }`, cannot be generic, and can
  take at most 6 integer/pointer parameters and 8 `F64` parameters (`EXT002`).
- Supported parameter types: `I64`, `I32`, `U8`, `U32`, `U64`, `F64`, `Bool`, `Text`
  (NUL-terminated `const char*`; rejects interior NUL bytes), and `Bytes` (`const uint8_t*`).
- Supported return types: `Unit`, `I64`, `I32`, `U8`, `U32`, `U64`, `F64`, `Bool`, `Text`
  (non-NULL `const char*` copied to owned `Text`), and `Option<Text>` (`NULL` -> `None`,
  non-NULL -> `Some(Text)`).
- Every call goes through the run's `Host` under effect name `ffi:<lib>:<symbol>`, so
  `--record` and `--replay` reproduce C FFI calls deterministically without loading or
  calling the C library during replay.
- A C function keeps its thread until it returns, and the other tasks run and make effects
  on the other threads meanwhile. With `--tasks 1` they wait for it. Two tasks can be in C
  at the same time, so call a library that is not safe for threads from one task. `cancel`
  waits for a C function to return.
- `main` starts on the main thread of the process. Some libraries, such as those for windows,
  need that thread. It stays there while it computes. A task that waits (`receive`, `wait`, `cancel`, a slow effect) can go on
  with another thread, so a `main` that calls such a library polls with `select` and
  `otherwise` instead.
- For stateful C libraries that use opaque pointers, out-pointers (`T**`), or raw buffers
  (such as SQLite, zlib, TLS, or ggml), the prelude provides `ffi`-effected C memory
  helpers (passing opaque C pointers as `U64`, where `0` is `NULL`):

```rift
extern function c_alloc(size: I64) -> U64
effects { ffi }

extern function c_free(ptr: U64) -> Unit
effects { ffi }

extern function c_read_u64(ptr: U64, offset: I64) -> U64
effects { ffi }

extern function c_write_u64(ptr: U64, offset: I64, value: U64) -> Unit
effects { ffi }

extern function c_read_bytes(ptr: U64, length: I64) -> Bytes
effects { ffi }

extern function c_write_bytes(ptr: U64, offset: I64, data: Bytes) -> Unit
effects { ffi }

extern function c_read_text(ptr: U64) -> Option<Text>
effects { ffi }
```

## Not in v0

These do not exist yet. Do not write them:

- A random choice among the arms of a `select` that can go on
- Methods, traits, interfaces
- Exceptions; use `Result` and `?`
- Mutable records or fields, references, pointers
- Macros or code that runs at compile time
