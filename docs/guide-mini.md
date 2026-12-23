# Rift Mini Agent Guide

Compact cheat sheet. For focused docs or any built-in module API, run `rift guide --section <name>` or `rift_guide({"section": "..."})` (e.g. `bytes`, `json`, `network`, `channels`, `laws`, `diagnostics`, `c ffi`, `web_http`, `web_webhook`, `std_time`).

## Commands
- `rift check [PATH] [--json] [--deny-open] [--policy]` — check types, effects, examples, laws, stops.
- `rift verify [PATH] [--json] [--strict] [--behavior]` — full project verification gate.
- `rift run [PATH] [--entry mod.fn] [--record F] [--replay F] [-- ARG...]` — run `main`.
- `rift trace [PATH] --replay F [--summary] [--task ID] [--fn NAME] [--limit N]` — inspect replay events.
- `rift stops [PATH] [--format json]` — inspect static proof sites (`proved`, `open`, `fails`).
- `rift fix [DIR] [--dry-run] [--json]` — apply unambiguous compiler repairs; `rift fmt [PATH]` formats.

## Layout & Modules
- Start every `.rift` file with `module <lower_snake>`, then `import <other_mod>`. `prelude` is auto-imported.
- Top-level declarations (`type`, `function`, `law`, `extern "C"`) MUST start at column 0; indent bodies.
- Cross-module access is qualified: `other.fn_name(...)`.
- Multiline binary operators go at the END of the line (not the start of the next line).

## Types
- Primitives: `I64` (default int), `I32`, `U8`, `U32`, `U64`, `F64`, `Bool`, `Text`, `Bytes`, `Unit` (`()`).
- Built-ins: `List<T>`, `Map<K, V>`, `Option<T>` (`Some(v)` / `None`), `Result<T, E>` (`Ok(v)` / `Err(e)`), `Task<T>`, `Channel<T>`.
- Record/union/nominal:
  ```rift
  type Pt = record {
    x: I64
    y: I64
  }
  type Shape = union {
    Empty
    Circle(F64)
  }
  type Id = nominal I64   // wrap Id(7), unwrap id.value
  ```
  Construct `Pt { x: 1, y: 2 }`, update `Pt { ..p, x: 9 }`, variant `Shape.Circle(3.0)`. No implicit numeric conversions.

## Functions, Effects & Contracts
```rift
function add(a: I64, b: I64) -> I64
requires a >= 0 && b >= 0
ensures result >= a
example add(2, 3) == 5
{
  return a + b
}
```
- Every function and closure body uses `{ ... }` with explicit `return` (no `=>` bodies): `function double(n: I64) -> I64 { return n * 2 }`, closure `fn(x: I64) -> Bool { return x > 0 }`.
- Declare effects before `{`: `effects { io, fs, net, clock, random, env, process, ffi }` or `effects { ..f }`.
- Entry `main() -> Unit` or `main() -> Result<Unit, Text>`.

## Control Flow, Match & Errors
- Bindings: `const x = 1` (immutable), `var y = 0` (mutable: `y = y + 1`, `+=`, `-=`, `*=`; no `++`, no `let`).
- Strings: `"hi\n"`, `a + b`, `f"x={x}"` (escape braces `{{` / `}}`).
- `if c { ... } else { ... }` (statement or expression); `while c { ... }`; `for x in xs { ... }`; `break`, `continue`.
- `match opt` (exhaustive; one `Pattern => expr` arm per line, arms can be values or `{ ... }` blocks).
- `?` propagates `None` / `Err(e)` early. Arithmetic (`+ - * / %`) is checked and traps on overflow/div-by-zero.

## Core Prelude
- **IO/Env/Files:** `print`, `eprint`, `read_line`, `set_exit_status` `{io}`; `program_args`, `env_get` `{env}`; `file_read`, `file_write`, `file_append`, `file_exists`, `file_remove`, `dir_list`, `dir_create` `{fs}`; `now_ms`, `sleep_ms` `{clock}`.
- **Numbers:** `int_min`, `int_max`, `int_clamp`, `int_abs`, `int_add_checked`/`sub`/`mul`/`div`/`rem`, `f64_of_int`, `int_of_f64`, `text_of_int`, `int_of_text`, `text_of_f64`, `f64_of_text`.
- **Text:** `text_length`, `text_slice`, `text_contains`, `text_find`, `text_starts_with`, `text_ends_with`, `text_split`, `text_lines`, `text_join`, `text_trim`, `text_replace`, `text_lower`, `text_upper`.
- **Lists (value type):** `list_length`, `list_push`, `list_set`, `list_update`, `list_slice`, `list_concat`, `list_sort`, `list_sort_by`, `list_contains`, `list_index_of`, `list_reverse`, `list_range(start, end)`, `list_map`, `list_filter`, `list_fold`, `list_any`, `list_all`, `list_find`.
- **Maps (insertion-ordered):** `map_empty`, `map_size`, `map_get`, `map_get_or`, `map_has`, `map_set`, `map_update`, `map_remove`, `map_keys`, `map_values`.
- **Option/Result/JSON:** `option_unwrap_or`, `result_unwrap_or`, `json_parse`, `json_text` (`Json.Null|Bool|Int|Float|Str|Array|Object`).
- **Bytes/Net/Tasks:** `bytes_empty|of_text|to_text|length|slice|find|concat|of_hex|eq_const`, `hmac_sha256`; `{net}` `net_listen|listener_address|accept|read|write|close|close_listener`; `spawn`, `wait`, `channel`, `send`, `receive`, `close`.
- **Std modules (`import`):** `std_cli`, `std_csv`, `std_json`, `std_path`, `std_regex`, `std_time`, `std_toml`, `std_url`, `web_auth`, `web_client`, `web_html`, `web_http`, `web_mw`, `web_sse`, `web_webhook`, `web_ws` (`rift_guide({"section": "<mod>"})` or `rift_search`).

## Top Gotchas
1. No `let` — use `const` or `var`.
2. Empty list literal needs a type: `var out: List<I64> = []`. Type args on calls (`list_length(xs)`) are inferred unless ambiguous (`map_empty<Text, I64>()`).
3. No index assignment (`xs[i] = v` fails) — write `xs = list_set(xs, i, v)` and `m = map_set(m, k, v)`.
4. `Option`/`Result` have NO `.unwrap()` or `.value` — use `match` or `?`.
5. Records have no methods (`p.x` reads fields; pass `p` to standalone functions).
6. `Map<K, V>` keys must be primitives (or nominal primitives), not records/unions.
7. MCP: `rift_read({"files":[...]})` batches files; `rift_edit` needs `expected_revision` from `rift_read`; `rift_fix({"all":true})` clears unambiguous fixes; `rift_run` accepts `args`/`stdin`; pass `section` to `rift_guide`.
