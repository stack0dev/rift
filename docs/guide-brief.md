# Rift Brief Agent Guide

## Commands
- `rift new DIR [--template basic|web|fullstack|worker|ui] [--name PKG] [--json]` creates a project.
- `rift verify [PATH] [--json] [--strict] [--check-fmt] [--audit-deps] [--behavior]` runs all selected checks without edits.
- `rift check [PATH] [--json] [--deny-open] [--policy]` checks types, effects, examples, laws, stops and policy.
- `rift policy init|lock|show [DIR]` — create or inspect `.rift/policy.json` (`lock_laws`, `block_failed_laws`, `block_unproved_laws`, `block_open_stops`, `allow_run_process`, `allow_run_ffi`). `rift_run` programs cannot change project sources or `.rift/`.
- `rift stops [PATH] [--format json]` lists stop sites (`proved`, `open`, `fails`).
- `rift run [PATH] [--entry mod.fn] [--record F] [--replay F] [--fs-root D] [--net-allow R] [--net-deny-private] [--deny-listen] [--env-allow V] [--deny-effect E] [--allow-effect E] [--timeout-ms N] [-- ARG...]` runs a program.
- `rift run -e 'print("hi")'` runs statements in an implicit `script.main() -> Unit`. Use `-` for stdin or give one file. `check`, `stops`, and `trace` accept the same inputs. `rift run --script FILE` passes all remaining arguments to `program_args()`.
- `rift run --batch FILE` reuses unchanged code. Send one JSON object per line, such as `{"args":["Ada"],"stdin":"hi\n"}`. Read one JSON reply per line.
- `rift build [PATH] -o FILE [--entry mod.fn] [--deny-open] [--aot-c] [--emit-c F] [--freestanding] [--wasm] [--js]` builds a native bundle, C99, freestanding C11 or WASM.
- `rift pkg <init|add|remove|list|sync|audit|upgrade|update|gc|keygen|sign|verify>` — content-addressed packages (`rift.json`/`rift.lock`/`rift.sig`, SHA-256 store, Ed25519 signing, authority diffs).
- `rift trace [PATH] --replay FILE [--format json|text] [--task ID] [--fn NAME] [--effect NAME] [--limit N]` shows events.
- `rift fix [DIR] [--dry-run] [--json]` applies clear fixes.
- `rift fmt [PATH]` — format `.rift` files.
- `rift guide` — print the full language reference.

## Files, Modules, Profiles, and Layout
- File starts with `module <lower_snake>`, optional `proved` and/or `profile system` (`profile app` default) lines in either order, then `import <module>` lines.
- `profile system` has no GC/runtime heap (`SYS001` forbids `Text`/`List`/`Map`/`Task`/`Channel`/sockets/closures; `SYS002` enforces one-way `app` -> `system` calls; `SYS003` forbids `spawn`/`select`/effects other than `ffi`). `repr(C) record { ... }` enforces exact C99/LP64 struct layout (`SYS004`); `linear` types (`type Handle = linear nominal U64`) enforce single-use consumption with defining-module `consume` (`SYS005`); `inout` parameters (`function bump(inout x: I64) -> Unit`, called as `bump(inout v)`) provide second-class exclusive mutable references (`SYS006`) compiled to zero-copy C pointers under `--freestanding`.
- Every top-level definition (`type`, `function`, `law`, `extern "C"`) MUST start at column 0. Indent everything inside.
- Qualified cross-module access: `other.item` (must `import other` first). `prelude` is always imported.
- Multiline binary expressions: put the operator at the END of the line (`a +\n  b`), never at the start.

## Types
- Primitives: `I64` (default int literal), `I32`, `U8`, `U32`, `U64`, `F64`, `Bool`, `Text`, `Bytes`, `Unit` (`()`).
- Built-in generics: `List<T>`, `Map<K, V>`, `Option<T>` (`Some(v)` / `None`), `Result<T, E>` (`Ok(v)` / `Err(e)`), `Task<T>`, `Channel<T>`.
- `type Port = refined I64(1, 65535)` includes both bounds. Use `I64`, `I32`, `U32` or `U8`. `Port(n)` returns `Option<Port>`. Match `Some(p)` to read `p.value`.
- Records (nominal):
  ```rift
  type Point = record {
    x: I64
    y: I64
  }
  const p = Point { x: 1, y: 2 }
  const q = Point { ..p, x: 10 }   // functional update (in-place when unique)
  ```
- Tagged unions (exhaustive `match`):
  ```rift
  type Shape = union {
    Empty
    Circle(F64)
    Rect(F64, F64)
  }
  const s = Shape.Rect(3.0, 4.0)
  ```
- Nominal wrappers: `type UserId = I64` → wrap `UserId(7)`, unwrap `id.value`.
- Generic types: `type Box<T> = record { value: T }` → `Box<I64> { value: 1 }`.
- Equality `==` / `!=` works on all values except functions and handles (`Task`, `Channel`, `Listener`, `Conn`). No implicit numeric conversions.

## Functions, Generics, Closures, Effects, Contracts
```rift
function add(a: I64, b: I64) -> I64
requires a >= 0 && b >= 0
ensures result >= a
example add(2, 3) == 5
{
  return a + b
}
```
- Rift infers type arguments in calls such as `list_push(xs, 1)`, `list_length(xs)`, `map_get(m, "k")`, `const m: Map<Text, I64> = map_empty()`, `send(ch, v)`, and `wait(t)`. Write `<T>` if the arguments and expected result leave the type unclear.
- Empty list literals need a type annotation: `var out: List<I64> = []`.
- Function values / closures: `fn(x: I64) -> Bool { return x > 0 }`; type is `fn(I64) -> Bool`.
- Place `handle now_ms = fixed_time` between `effects` and `requires`. It replaces calls and function values in this definition. Pass the function value to share the replacement. Match the parameter and result types. Declare the new effects.
- Effects MUST be declared on functions that perform them: `effects { io, fs, net, clock, random, env, process, ffi }` or polymorphic `effects { ..f }`.
- C FFI: `extern "C" "libm" function sin(x: F64) -> F64 effects { ffi }` (optional 3rd string for custom C symbol; supports primitives, `Text`, `Bytes` params, primitives/`Unit`/`Text`/`Option<Text>` returns; recorded and replayed deterministically).
- Laws: `law prop(x: I64) requires x >= 0 { return x + 1 > x }` (must return `Bool`, no effects).
- Entry `main` takes no params and returns `Unit` or `Result<Unit, Text>`.

## Statements, Control Flow, Match, `?`
- Bindings: `const x = 1` (immutable), `var y = 0` (reassignable: `y = y + 1`, or `y += 1`, `y -= 1`, `y *= 2`). No `++`.
- Text & interpolation: `"hi\n"`, `a + b`, or `f"hi {name}, n={n + 1}"` (formats `Text`, `Bool`, `F64`, `I64`/`I32`/`U8`/`U32`; escape literal braces as `{{` / `}}`).
- `if cond { ... } else if cond2 { ... } else { ... }` — `if c { a } else { b }` is also an expression.
- Loops: `while cond { ... }`, `for x in xs { ... }` (over `List<T>`), `break`, `continue`. For index loops use `for i in list_range(0, n) { ... }` or `while i < n`.
- `match` (statement or expression, arms can be values or `{ ... }` blocks whose last line is the value):
  ```rift
  const n = match opt {
    Some(v) => v
    None => 0
  }
  ```
- Error propagation `?` works on `Option<T>` and `Result<T, E>` (returns `None` or `Err(e)` early).
- Arithmetic (`+`, `-`, `*`, `/`, `%`) is checked and traps on overflow or divide-by-zero. Bitwise: `&`, `|`, `^`, `~`, `<<`, `>>` (parenthesize mixed precedence).
- Indexing: `list[i]`, `bytes[i]` (returns `U8`). Lists and maps are value types (in-place when unshared).

## Static Proofs (`rift stops` & `--deny-open`)
- `rift check --deny-open [PATH]` fails if any non-law stop site (integer overflow, div/rem by zero, out-of-bounds index/slice) remains `open` or `fails` (use `rift check --policy` with `block_unproved_laws` to also gate unproved laws). Run `rift stops [PATH]` to inspect remaining open sites.
- Straight-line interval analysis flows through `requires` clauses and early-return guards (`if x < 0 || x > MAX { return Err(...) }`).
- **Record fields:** the prover tracks accessed integer and container fields of record locals directly (`if f.qty > 0 { return 100 / f.qty }`, `if i >= 0 && i < list_length(f.items) { return f.items[i] }`, `if f.lo <= f.hi { return f.hi - f.lo }`) and updates them cleanly on reassignment (`f = Order { ..f, qty: q }`).
- **Loops:** mutable `var` accumulators widen across iterations. To keep zero open stop sites in loops, use checked ops (`int_add_checked`, `int_sub_checked`, `int_mul_checked`, `int_div_checked`, `int_rem_checked` — return `Option<I64>` and emit zero stop sites) or bound both operands independently before arithmetic so their maxima fit in `I64` (e.g., `if x < 0 || x > 1000000000 || acc < 0 || acc > 1000000000000 { return Err(...) }`).
- **Division & indexing:** guard `b > 0` (or `b != 0` with `b != -1` or a dividend range excluding `I64::MIN`) before `a / b` or `a % b`. Iterate lists with `for x in xs` or `for i in list_range(0, list_length<T>(xs))`, or guard `i >= 0 && i < list_length<T>(xs)` right before `xs[i]` / `list_set<T>(xs, i, v)`.
- **Laws:** write `law name(x: I64, ...) requires <bounds> { return <bool> }` over pure integer core helpers with `requires`/`ensures` rather than matching through `Result` wrappers. Linear integer inequalities in `requires` (ranges, ordering chains `a <= b && b <= c`, and sums `a + b <= 1000`) guide input sampling automatically while still verifying every input against the full `requires`.

## Tasks, Channels, Select
- `const t = spawn f(a, b)` → `Task<R>`; `wait<R>(t)` returns `R`.
- `const ch = channel<T>(cap)`; `send<T>(ch, v)`; `receive<T>(ch) -> Option<T>`; `close<T>(ch)`; `receive_within<T>(ch, ms) -> Result<Option<T>, Text>`.
- `select { receive<T>(ch) as got => { ... } send<T>(ch, v) => { ... } after 100 => { ... } otherwise => { ... } }`.

## Core Prelude Signatures
- **IO / Env / Time / Random:**
  `print(text: Text) -> Unit` `{io}`, `eprint(text: Text) -> Unit` `{io}`, `read_line() -> Option<Text>` `{io}`, `set_exit_status(status: I64) -> Unit` `{io}`, `program_args() -> List<Text>` `{env}`, `env_get(name: Text) -> Option<Text>` `{env}`, `now_ms() -> I64` `{clock}`, `sleep_ms(ms: I64) -> Unit` `{clock}`, `random_below(limit: I64) -> I64` `{random}`, `random_bytes(count: I64) -> Bytes` `{random}`.
- **Files / Process:**
  `file_read(path: Text) -> Result<Text, Text>` `{fs}`, `file_write(path: Text, content: Text) -> Result<Unit, Text>` `{fs}`, `file_append(path: Text, content: Text) -> Result<Unit, Text>` `{fs}`, `file_read_bytes(path: Text) -> Result<Bytes, Text>` `{fs}`, `file_write_bytes(path: Text, content: Bytes) -> Result<Unit, Text>` `{fs}`, `file_exists(path: Text) -> Bool` `{fs}`, `file_remove(path: Text) -> Result<Unit, Text>` `{fs}`, `dir_list(path: Text) -> Result<List<Text>, Text>` `{fs}`, `dir_create(path: Text) -> Result<Unit, Text>` `{fs}`, `process_run(program: Text, args: List<Text>) -> Result<ProcessOutput, Text>` `{process}`.
- **Numbers:**
  `int_min(a: I64, b: I64) -> I64`, `int_max(a: I64, b: I64) -> I64`, `int_clamp(v: I64, lo: I64, hi: I64) -> I64` (`requires lo <= hi`), `int_abs(a: I64) -> I64`, `int_add_checked(a: I64, b: I64) -> Option<I64>` (and `sub`/`mul`/`div`/`rem`), `int_of_u8(v: U8) -> I64`, `int_of_i32(v: I32) -> I64`, `int_of_u32(v: U32) -> I64`, `u8_wrap(v: I64) -> U8`, `i32_wrap(v: I64) -> I32`, `u32_wrap(v: I64) -> U32`, `u64_bits(v: I64) -> U64`, `int_bits(v: U64) -> I64`, `f64_sqrt(v: F64) -> F64`, `f64_exp`/`f64_log`/`f64_sin`/`f64_cos`/`f64_tanh`/`f64_pow`/`f64_atan2`, `f64_is_nan(v: F64) -> Bool`, `f64_is_finite(v: F64) -> Bool`, `f64_min(a: F64, b: F64) -> F64`, `f64_max(a: F64, b: F64) -> F64`, `f64_of_int(v: I64) -> F64`, `int_of_f64(v: F64) -> I64`, `text_of_int(v: I64) -> Text`, `int_of_text(t: Text) -> Option<I64>`, `text_of_f64(v: F64) -> Text`, `text_of_f64_fixed(v: F64, decimals: I64) -> Text`, `f64_of_text(t: Text) -> Option<F64>`.
- **Text (`a + b` concatenates):**
  `text_length(t: Text) -> I64`, `text_slice(t: Text, start: I64, end: I64) -> Text`, `text_contains(t: Text, part: Text) -> Bool`, `text_find(t: Text, part: Text) -> Option<I64>`, `text_find_last(t: Text, part: Text) -> Option<I64>`, `text_find_from(t: Text, part: Text, from: I64) -> Option<I64>`, `text_starts_with(t: Text, prefix: Text) -> Bool`, `text_ends_with(t: Text, suffix: Text) -> Bool`, `text_split(t: Text, sep: Text) -> List<Text>`, `text_lines(t: Text) -> List<Text>`, `text_join(parts: List<Text>, sep: Text) -> Text`, `text_trim(t: Text) -> Text`, `text_trim_set(t: Text, set: Text) -> Text`, `text_replace(t: Text, from: Text, to: Text) -> Text`, `text_lower(t: Text) -> Text`, `text_upper(t: Text) -> Text`, `text_chars(t: Text) -> List<Text>`, `text_codes(t: Text) -> List<I64>`, `text_of_codes(codes: List<I64>) -> Text`.
- **Lists (`<T>` optional when inferable):**
  `list_length`, `list_push`, `list_set`, `list_update(items, i, f)`, `list_slice(items, start, end)`, `list_concat(a, b)`, `list_sort`, `list_sort_by(items, less)`, `list_sort_by_keys(items, keys)`, `list_contains`, `list_index_of`, `list_index_by`, `list_reverse`, `list_insert`, `list_remove`, `list_range(start, end)`, `list_map(items, f)`, `list_flat_map(items, f)`, `list_filter(items, keep)`, `list_fold(items, init, f)`, `list_any`, `list_all`, `list_find`, `list_take(items, n)`, `list_drop(items, n)`, `list_min_by`, `list_max_by`.
- **Option / Result:**
  `option_unwrap_or(opt, default)`, `result_unwrap_or(res, default)`.
- **Maps (`<K, V>` optional when inferable; insertion-ordered):**
  `map_empty`, `map_size`, `map_get(m, k)`, `map_get_or(m, k, default)`, `map_has`, `map_set(m, k, v)`, `map_update(m, k, default, f)`, `map_remove`, `map_keys`, `map_values`.
- **Bytes:**
  Literals `b"abc"`, `b'a'`. `bytes_empty() -> Bytes`, `bytes_length(b: Bytes) -> I64`, `bytes_push(b: Bytes, byte: U8) -> Bytes`, `bytes_concat(a: Bytes, b: Bytes) -> Bytes`, `bytes_slice(b: Bytes, start: I64, end: I64) -> Bytes`, `bytes_set(b: Bytes, index: I64, byte: U8) -> Bytes`, `bytes_find(b: Bytes, part: Bytes, from: I64) -> Option<I64>`, `bytes_find_byte(b: Bytes, byte: U8, from: I64) -> Option<I64>`, `bytes_starts_with`/`bytes_ends_with`, `bytes_split(b: Bytes, sep: Bytes) -> List<Bytes>`, `bytes_trim`/`bytes_trim_set`, `bytes_lower_ascii`/`bytes_upper_ascii`/`bytes_equal_ignore_ascii_case`, `int_of_bytes(b: Bytes) -> Option<I64>`, `percent_decode`/`percent_encode`, `bytes_of_text(t: Text) -> Bytes`, `text_of_bytes(b: Bytes) -> Option<Text>`, `text_of_bytes_lossy(b: Bytes) -> Text`, `bytes_of_hex`/`hex_of_bytes`, `base64_encode`/`base64_decode`, `base64url_encode`/`base64url_decode`, `sha256(b: Bytes) -> Bytes`, `hmac_sha256(key: Bytes, data: Bytes) -> Bytes`, `bytes_eq_const(a: Bytes, b: Bytes) -> Bool`, `bytes_u16_le/be(b, at) -> I64`, `bytes_u32_le/be(b, at) -> U32`, `bytes_u64_le/be(b, at) -> U64`, `bytes_push_u16/u32/u64_le/be`.
- **JSON:**
  `type Json = union { Null, Bool(Bool), Int(I64), Float(F64), Text(Text), Array(List<Json>), Object(Map<Text, Json>) }`. `json_parse(text: Text) -> Result<Json, Text>`, `json_text(value: Json) -> Text`.
- **Network (`{net}` / `{net, clock}` / `{net, fs}`):**
  TCP: `net_listen(address: Text) -> Result<Listener, Text>`, `net_listener_address(listener: Listener) -> Text`, `net_accept(listener: Listener) -> Result<Conn, Text>`, `net_connect(address: Text) -> Result<Conn, Text>`, `net_read(conn: Conn, max: I64) -> Result<Bytes, Text>`, `net_write(conn: Conn, data: Bytes) -> Result<Unit, Text>`, `net_peer_address(conn: Conn) -> Text`, `net_close(conn: Conn) -> Unit`, `net_close_listener(listener: Listener) -> Unit`, `net_close_write(conn: Conn) -> Unit`, `net_read_within(conn: Conn, max: I64, ms: I64) -> Result<Bytes, Text>` `{net, clock}`, `net_accept_within(listener: Listener, ms: I64) -> Result<Conn, Text>` `{net, clock}`, `net_connect_within(address: Text, ms: I64) -> Result<Conn, Text>` `{net, clock}`, `net_write_within(conn: Conn, data: Bytes, ms: I64) -> Result<Unit, Text>` `{net, clock}`.
  UDP: `udp_bind(address: Text) -> Result<UdpSocket, Text>`, `udp_address(socket: UdpSocket) -> Text`, `udp_send(socket: UdpSocket, address: Text, data: Bytes) -> Result<I64, Text>`, `udp_recv(socket: UdpSocket, max: I64) -> Result<Datagram, Text>`, `udp_recv_within(socket: UdpSocket, max: I64, ms: I64) -> Result<Datagram, Text>` `{net, clock}`, `udp_close(socket: UdpSocket) -> Unit` (`type Datagram = record { data: Bytes, from: Text }`).
  TLS: `tls_connect`, `tls_connect_within`, `tls_connect_with_ca`, `tls_accept`, `tls_accept_within`, `tls_protocol`, `tls_group` (TLS 1.2+, prefers hybrid post-quantum `X25519MLKEM768`, returns `Conn` compatible with `net_*`).
- **C FFI memory (`{ffi}`):**
  `c_alloc`, `c_free`, `c_read_u64`, `c_write_u64`, `c_read_bytes`, `c_write_bytes`, `c_read_text`.

## Built-in Standard Modules (`import <mod>`, zero install)
Pure-Rift batteries embedded in the compiler and loaded lazily on `import` (local files/packages of the same name shadow them):
- `std_time`: `from_unix_ms`, `to_unix_ms`, `parse_rfc3339`, `format_rfc3339`, `format_rfc3339_ms`, `now_rfc3339`, `format_http_date`, `format_duration`.
- `std_url`: `parse`, `format`, `effective_port`, `resolve`, `parse_query`, `query_get`, `query_get_all`, `format_query`.
- `std_path`: `is_abs`, `normalize`, `join`, `safe_join`, `basename`, `dirname`, `extension`, `stem`, `with_extension`.
- `std_cli`: `CliSpec`, `OptionSpec`, `parse_args`, `parse_program`, `has_flag`, `get_text`, `get_text_or`, `get_int`, `positionals`, `format_help`.
- `std_regex`: `compile`, `is_match`, `find`, `find_all`, `captures`, `split`, `replace`, `replace_all`.
- `std_csv`: `parse`, `parse_with`, `stringify`, `stringify_with`, `parse_records`.
- `std_toml`: `parse`, `get_path`, `get_text`, `get_int`, `get_float`, `get_bool`, `get_array`, `get_table`.
- `std_json`: `parse`, `stringify`, `get`, `at`, `get_*`/`req_*` (`text`/`int`/`float`/`bool`/`array`/`object`), `get_path`, `field`, `object`, `array`, `set`, `merge`.
- `web_http`: HTTP/1.1+HTTPS (`ServeConfig`, `Request`, `Response`, `serve_on`, `serve_tls_on`, `match_route`, `read_request`, `body_text`, `body_json`, `json_response`, `text_response`, `html_response`, `bytes_response`, `with_header`, `bad_request`, `unauthorized`, `not_found`, `no_content`).
- `web_client`: client (`ClientConfig`, `ClientRequest`, `ClientResponse`, `default_config`, `default_retry_config`, `request`, `request_stream`, `request_with_retry`, `get`, `get_json`, `post_json`, `put_json`, `patch_json`, `delete_req`, `response_text`, `response_json`, `header`, `with_header`, `with_bearer`).
- `web_html`: HTML (`doc`, `render`, `el`, `t`, `raw`, `attr`, `escape_html`, `div`, `p`, `a`, `ul`, `li`).
- `web_auth`: sessions & scopes (`AuthSession`, `TenantScope`, `sign_session`, `verify_session`, `bearer_token`, `scope_for`, `require_role`).
- `web_mw`: middleware (`default_cors`, `cors_preflight`, `with_cors`, `csrf_token`, `verify_csrf`, `new_rate_limiter`, `allow`, `serve_static`).
- `web_sse`: event streams (`reader`, `feed`).
- `web_webhook`: `sign_payload`, `verify_signature`, `verify_sha256_header`, `deliver_webhook`.
- `web_ws`: `WsMessage`, `WsConn`, `is_upgrade`, `accept`, `send_text`, `send_binary`, `recv`, `close`.

## Common Gotchas
- Write type arguments when nothing else fixes them, as in `const m = map_empty<Text, I64>()`.
- Use `return x` inside a function block. A named function or function value can also use a single expression, as in `function double(n: I64) -> I64 => n * 2` or `fn(n: I64) -> I64 => n * 2`.
- Do not use `let`; bindings are `const` (immutable) and `var` (mutable).
- Records have no methods (`p.x` accesses fields; functions are standalone `fn(p)`).
- `Option<T>` and `Result<T, E>` have NO `.value` or `.unwrap()` — always extract with `match x { Some(v) => ... None => ... }` / `match r { Ok(v) => ... Err(e) => ... }` or `?`.
- No index assignment (`xs[i] = v` is a syntax error) — lists and maps are values, so write `xs = list_set<T>(xs, i, v)` and `m = map_set<K, V>(m, k, v)`.
- `Map<K, V>` keys must be primitives (or nominal types over primitives) like `Text` or `I64`, never records or unions; key by a `Text` or `I64` field instead.
- When Rift MCP tools (`rift_read`, `rift_edit`, `rift_diagnostics`, `rift_guide`, `rift_run`) are attached, call them directly as tools (never inside a shell command); use `rift_guide({"section": "..."})` to read one full section instead of dumping the entire guide.
- If a check fails with a code you don't recognize, run `rift check --json .` (includes structured repairs) or `rift_guide({"section": "diagnostics"})`.
