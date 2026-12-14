//! Tests for call-site generic type-argument inference across lists, maps, channels,
//! tasks, `select`, closures with spread effects, numeric literals, `profile system`,
//! prelude bounds, and all execution backends (`typed`, `tir`, `off`, `--aot-c`, `--wasm`).

mod common;

use std::process::Command;

use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

fn rift_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rift")
}

fn check_codes(src: &str) -> Vec<&'static str> {
    check_diags(src).into_iter().map(|(c, _, _)| c).collect()
}

fn check_diags(src: &str) -> Vec<(&'static str, u32, String)> {
    let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .map(|d| (d.code, d.at.line, d.message))
        .collect()
}

fn run_all_modes(src: &str) -> String {
    let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    ws.prove_stops();
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");
    let entry = ws.lookup("t", "main").expect("missing t.main");
    let mut expected: Option<String> = None;
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let limits = Limits {
            native,
            ..Limits::default()
        };
        let val = vm::run(&ws, entry, Vec::new(), &mut host, limits)
            .unwrap_or_else(|e| panic!("mode {native:?} failed: {e:?}"));
        let got = format!("{val:?}");
        if let Some(prev) = &expected {
            assert_eq!(prev, &got, "mode {native:?} disagreed with earlier mode");
        } else {
            expected = Some(got);
        }
    }
    expected.unwrap()
}

#[test]
fn lists_maps_nested_and_contextual_literals_infer_across_all_vm_modes() {
    let src = r#"module t

function swap<A, B>(a: A, b: B) -> B {
  const _ = a
  return b
}

function main() -> Text {
  // Contextual return seeding + nested empty containers + U8 numeric literal
  const u8s: List<U8> = list_push([], 42)
  const u8s2 = list_push(u8s, 7)
  const sorted_u8s = list_sort(u8s2)
  const has_7 = list_contains(sorted_u8s, 7)

  // Tier 1 -> Tier 2: numeric literal infers I64, then seeds []
  const nums = list_push([], 10)
  const nums2 = list_push(nums, 30)
  const nums3 = list_insert(nums2, 1, 20)

  // HOFs: list_filter, list_map, list_fold with contextual [] and 0
  const evens = list_filter(nums3, fn(x: I64) -> Bool { return x % 2 == 0 })
  const texts = list_map(evens, fn(x: I64) -> Text { return text_of_int(x) })
  const folded = list_fold(evens, [], fn(acc: List<I64>, x: I64) -> List<I64> {
    return list_push(acc, x + 1)
  })
  const u64s: List<U64> = [1, 2, 3]
  const u64_sum = list_fold(u64s, 0, fn(acc: U64, x: U64) -> U64 { return acc + x })

  // Maps: return-seeded map_empty(), nested map_set, map_get_or with U8 literal, map_update
  const m: Map<Text, U8> = map_set(map_empty(), "a", 5)
  const m2 = map_update(m, "b", 10, fn(v: U8) -> U8 { return v + 2 })
  const mv = map_get_or(m2, "b", 0)
  const mkeys = map_keys(m2)

  // Generic user function with mixed tiers
  const sw = swap(1, "ok")

  return sw +
    ":" + text_of_int(int_of_u8(sorted_u8s[0])) +
    ":" + text_of_int(list_length(texts)) +
    ":" + text_of_int(folded[2]) +
    ":" + text_of_int(int_bits(u64_sum)) +
    ":" + text_of_int(int_of_u8(mv)) +
    ":" + text_of_int(list_length(mkeys)) +
    ":" + if has_7 { "yes" } else { "no" }
}
"#;
    let out = run_all_modes(src);
    assert!(out.contains("ok:7:3:31:6:12:2:yes"), "got {out}");
}

#[test]
fn tasks_channels_and_select_infer_type_arguments() {
    let src = r#"module t

function worker(ch: Channel<I64>) -> I64 {
  send(ch, 21)
  close(ch)
  return 2
}

function main() -> I64 {
  const ch: Channel<I64> = channel(1)
  const task = spawn worker(ch)
  var got = 0
  select {
    receive(ch) as item => {
      match item {
        Some(v) => { got = v }
        None => { got = -1 }
      }
    }
  }
  const mul = wait(task)
  return got * mul
}
"#;
    let out = run_all_modes(src);
    assert!(out.contains("42"), "got {out}");
}

#[test]
fn bounds_effects_inout_and_error_diagnostics_remain_sound() {
    // 1. Spread effects on inferred generic HOF still require caller to declare the effect.
    let missing_eff = r#"module t

function bad(xs: List<I64>) -> List<I64> {
  return list_map(xs, fn(x: I64) -> I64 {
    print(text_of_int(x))
    return x
  })
}
"#;
    assert_eq!(check_codes(missing_eff), vec!["EFF001"]);

    // 2. Prelude bounds (list_sort, list_contains, map_empty key) are still enforced when inferred.
    let bad_sort = r#"module t

type Box = record {
  x: I64
}

function bad(xs: List<Box>) -> List<Box> {
  return list_sort(xs)
}
"#;
    assert_eq!(check_codes(bad_sort), vec!["TYP014"]);

    let bad_map_key = r#"module t

type Box = record {
  x: I64
}

function bad() -> Map<Box, I64> {
  return map_empty()
}
"#;
    assert_eq!(check_codes(bad_map_key), vec!["TYP013"]);

    // 3. Conflicting arguments produce TYP001 (not TYP003).
    let conflict = r#"module t

function pair<T>(a: T, b: T) -> List<T> {
  return [a, b]
}

function bad() -> List<I64> {
  return pair(1, "hi")
}
"#;
    assert_eq!(check_codes(conflict), vec!["TYP001"]);

    // 4. Wrong argument count produces TYP002.
    let bad_arity = r#"module t

function bad(xs: List<I64>) -> List<I64> {
  return list_push(xs)
}
"#;
    assert_eq!(check_codes(bad_arity), vec!["TYP002"]);

    // 5. Genuinely ambiguous generic call produces TYP003.
    let ambiguous = r#"module t

function bad() -> Unit {
  const _ = map_empty()
}
"#;
    assert_eq!(check_codes(ambiguous), vec!["TYP003"]);

    // 6. Generic inout function infers type argument cleanly and still enforces SYS006.
    let inout_ok = r#"module t
profile system

function replace_val<T>(inout slot: T, next: T) -> Unit {
  slot = next
}

function main() -> I64 {
  var x: I64 = 1
  replace_val(inout x, 99)
  return x
}
"#;
    assert_eq!(check_codes(inout_ok), Vec::<&str>::new());
    let out = run_all_modes(inout_ok);
    assert!(out.contains("99"), "got {out}");

    // 7. Nested contextual wrappers (`Some(None)`, `[None]`) infer cleanly from later args.
    let nested_ctx = r#"module t

function choose<T>(a: Option<T>, b: T) -> Option<T> {
  const _ = b
  return a
}

function main() -> I64 {
  const x: Option<I64> = Some(7)
  const c = choose(Some(None), x)
  const xs = list_push([None], Some(5))
  return match c {
    Some(_) => list_length(xs)
    None => 0
  }
}
"#;
    assert_eq!(check_codes(nested_ctx), Vec::<&str>::new());
    assert!(run_all_modes(nested_ctx).contains("2"));

    // 8. Linear ownership state is checked in strict left-to-right runtime evaluation order.
    let linear_bad = r#"module t
profile system

type Handle = linear nominal U64

function close_h(h: Handle) -> U64 {
  const id = h.value
  consume h
  return id
}

function reset_h(inout h: Handle) -> U64 {
  const old = h.value
  consume h
  h = Handle(old + 1)
  return old
}

function pair_res<T>(a: Result<T, I64>, b: T) -> T {
  const _ = a
  return b
}

function bad() -> U64 {
  var h = Handle(1)
  const v = pair_res(Ok(close_h(h)), reset_h(inout h))
  consume h
  return v
}
"#;
    let bad_inferred = check_diags(linear_bad);
    let bad_explicit = check_diags(&linear_bad.replace("pair_res(", "pair_res<U64>("));
    assert!(
        bad_inferred
            .iter()
            .any(|(c, line, msg)| *c == "SYS005" && *line == 26 && msg.contains("inout")),
        "expected SYS005 at reset_h(inout h) on line 26, got {bad_inferred:?}"
    );
    assert_eq!(
        bad_inferred, bad_explicit,
        "inferred generic call must match explicit linear diagnostics and lines"
    );

    let linear_good = r#"module t
profile system

type Handle = linear nominal U64

function close_h(h: Handle) -> U64 {
  const id = h.value
  consume h
  return id
}

function reset_h(inout h: Handle) -> U64 {
  const old = h.value
  consume h
  h = Handle(old + 1)
  return old
}

function pair_res<T>(a: Result<T, I64>, b: T) -> T {
  const _ = a
  return b
}

function main() -> U64 {
  var h = Handle(10)
  return pair_res(Ok(reset_h(inout h)), close_h(h))
}
"#;
    assert_eq!(check_codes(linear_good), Vec::<&str>::new());
    assert!(run_all_modes(linear_good).contains("11"));

    // 9. Same-module qualified calls, declared effects on lambdas/fn types, named function
    // values, Result constructor partial inference, spread callback effects, arithmetic
    // arguments with integer literals, and bounded inferred type size.
    let edge_cases = r#"module t

function id<T>(x: T) -> T {
  return x
}

function pick<T>(a: T, b: T) -> T {
  const _ = a
  return b
}

function fixed() -> U64 {
  return 7
}

function take_ok<T>(r: Result<T, Text>) -> I64 {
  match r {
    Ok(_) => return 1
    Err(_) => return 0
  }
}

function take_err<T>(r: Result<Text, T>) -> I64 {
  match r {
    Ok(_) => return 0
    Err(_) => return 1
  }
}

function invoke(f: fn() -> Unit) -> Unit
effects { ..f }
{
  f()
}

function log_it() -> Unit
effects { io }
{
  print("ok")
}

function main() -> I64
effects { io }
{
  // Same-module qualified lookup in pre-pass (without expected return type)
  const a = pick(1, t.fixed())
  // Arithmetic expression + integer literal does not lock T = I64 prematurely
  const b = pick(a + 1, 2)
  const check_u64: U64 = b
  // Named function value supplies evidence for empty list
  const empty_mapped = list_map([], text_of_int)
  // Partial inference through Ok / Err constructors
  const ok_n = take_ok(Ok(true))
  const err_n = take_err(Err(true))
  // Declared effects preserved when peeking lambdas and written fn types
  const f1 = id(fn(x: I64) -> I64 effects { io } {
    print("x")
    return x
  })
  const f2 = id(id<fn(I64) -> I64 effects { io }>(f1))
  const v = f2(10)
  // Spread callback compatibility mask does not widen inferred effects of id(log_it)
  invoke(id(log_it))
  const b_i64 = if check_u64 == 2 { 2 } else { 0 }
  // Contextual generic calls (`channel(1)`, `map_empty()`) do not block numeric defaults
  send(channel(1), 2)
  const m_default = map_set(map_empty(), "k", 1)
  return b_i64 + list_length(empty_mapped) + ok_n + err_n + v + map_size(m_default) - 1
}
"#;
    assert_eq!(check_diags(edge_cases), Vec::new());
    assert!(run_all_modes(edge_cases).contains("14"));

    // 10. Exponential type-size blowup through repeated duplicating generic calls is
    // bounded cleanly with TYP003 instead of allocating millions of type nodes, and
    // oversized substituted parameter types are rejected rather than skipping checks.
    let mut blowup = String::from(
        "module t\nfunction wrap<T>(x: T) -> Result<T, T> {\n  return Ok(x)\n}\nfunction accept<T>(a: Result<T, T>, b: T) -> I64 {\n  const _ = a\n  const _ = b\n  return 0\n}\nfunction main() -> I64 {\n  const v0: I64 = 1\n",
    );
    for i in 1..=11 {
        blowup.push_str(&format!("  const v{i} = wrap(v{})\n", i - 1));
    }
    blowup.push_str("  return accept(true, v11)\n}\n");
    let blowup_codes = check_codes(&blowup);
    assert!(
        blowup_codes.contains(&"TYP003"),
        "expected TYP003 when substituted parameter exceeds size limit, got {blowup_codes:?}"
    );
}

#[test]
fn inferred_generic_calls_compile_and_match_in_aot_c_and_wasm() {
    let dir = common::TestDir::new("rift_generic_infer_aot");
    let src = dir.join("app.rift");
    std::fs::write(
        &src,
        r#"module app

function compute() -> I64 {
  const xs = list_push([], 3)
  const ys = list_push(list_push(xs, 1), 2)
  const zs = list_sort(ys)
  const doubled = list_map(zs, fn(x: I64) -> I64 { return x * 2 })
  const sum = list_fold(doubled, 0, fn(acc: I64, x: I64) -> I64 { return acc + x })
  const m: Map<Text, I64> = map_set(map_empty(), "sum", sum)
  return map_get_or(m, "sum", -1) + list_length(doubled)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(compute()))
}
"#,
    )
    .unwrap();

    // AOT-C
    let bin = dir
        .join("app_bin")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let build = common::bounded("rift build --aot-c generic inference", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--aot-c",
                src.to_str().unwrap(),
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "aot-c build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = common::bounded("run aot-c generic inference", || {
        Command::new(&bin).output().unwrap()
    });
    assert!(run.status.success());
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "15");

    // WASM + JS (when Node is installed)
    let has_node = common::bounded("node --version", || {
        Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if has_node {
        let wasm_out = dir.join("app.wasm");
        let js_out = dir.join("app.mjs");
        let wb = common::bounded("rift build --wasm --js generic inference", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--wasm",
                    "--js",
                    src.to_str().unwrap(),
                    "-o",
                    wasm_out.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            wb.status.success(),
            "wasm build failed: {}",
            String::from_utf8_lossy(&wb.stderr)
        );
        let script = format!(
            r#"import {{ pathToFileURL }} from "node:url";
const sdk = await (await import(pathToFileURL({:?}).href)).instantiate();
if (sdk.compute() !== 15n) throw new Error("expected 15, got " + sdk.compute());
console.log("WASM_INFER_OK");
"#,
            js_out.to_str().unwrap()
        );
        let run_node = common::bounded("run node wasm generic inference", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &script])
                .output()
                .unwrap()
        });
        assert!(
            run_node.status.success(),
            "node wasm failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_node.stdout).trim(),
            "WASM_INFER_OK"
        );
    }
}
