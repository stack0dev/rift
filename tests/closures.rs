//! Function values: `fn(...) -> T` types, `fn(x: T) -> U { ... }` values, captures,
//! named functions as values, and the higher-order list functions in the prelude.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn module(items: &str) -> String {
    format!("module t\n\n{items}")
}

fn run(src: &str) -> Result<String, String> {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    let r = vm::run(&ws, main, Vec::new(), &mut host, Limits::default());
    drop(host);
    let text = String::from_utf8(out).unwrap();
    r.map(|_| text).map_err(|t| t.message)
}

fn main_body(body: &str) -> String {
    module(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n"
    ))
}

fn codes(items: &str) -> Vec<String> {
    let ws = build(&[("t.rift", &module(items))]);
    diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| d.code.to_string())
        .collect()
}

#[test]
fn closures_capture_constants_when_created() {
    let src = module(
        "function adder(n: I64) -> fn(I64) -> I64 {\n  return fn(x: I64) -> I64 {\n    return x + n\n  }\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  const add2 = adder(2)\n  const add10 = adder(10)\n  print(text_of_int(add2(1)) + \" \" + text_of_int(add10(1)))\n  var counters: List<fn() -> I64> = []\n  for i in list_range(0, 3) {\n    counters = list_push<fn() -> I64>(counters, fn() -> I64 {\n      return i * 100\n    })\n  }\n  for c in counters {\n    print(text_of_int(c()))\n  }\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "3 11\n0\n100\n200\n");
}

#[test]
fn nested_function_values_capture_through_each_level() {
    let src = main_body(
        "  const base = 1000\n  const outer = fn(a: I64) -> fn(I64) -> fn(I64) -> I64 {\n    return fn(b: I64) -> fn(I64) -> I64 {\n      return fn(c: I64) -> I64 {\n        return base + a * 100 + b * 10 + c\n      }\n    }\n  }\n  const f = outer(1)\n  const g = f(2)\n  print(text_of_int(g(3)))",
    );
    assert_eq!(run(&src).unwrap(), "1123\n");
}

#[test]
fn named_and_prelude_and_qualified_functions_are_values() {
    let util = "module util\n\nfunction triple(x: I64) -> I64 {\n  return x * 3\n}\n";
    let main = "module t\nimport util\n\nfunction twice(f: fn(I64) -> I64, x: I64) -> I64 {\n  return f(f(x))\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(twice(util.triple, 2)))\n  const show: fn(I64) -> Text = text_of_int\n  print(show(7))\n  const out: fn(Text) -> Unit effects { io } = print\n  out(\"printed\")\n}\n";
    let ws = build(&[("util.rift", util), ("t.rift", main)]);
    assert!(diags_of(&ws).is_empty(), "{:#?}", diags_of(&ws));
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let id = ws.lookup("t", "main").unwrap();
    vm::run(&ws, id, Vec::new(), &mut host, Limits::default()).unwrap();
    drop(host);
    assert_eq!(String::from_utf8(out).unwrap(), "18\n7\nprinted\n");
}

#[test]
fn higher_order_list_functions() {
    let src = main_body(
        r#"  const xs = list_range(1, 7)
  const evens = list_filter<I64>(xs, fn(x: I64) -> Bool { return x % 2 == 0 })
  print(text_join(list_map<I64, Text>(evens, text_of_int), ","))
  print(text_of_int(list_fold<I64, I64>(xs, 1, fn(acc: I64, x: I64) -> I64 { return acc * x })))
  if list_any<I64>(xs, fn(x: I64) -> Bool { return x > 5 }) && list_all<I64>(xs, fn(x: I64) -> Bool { return x > 0 }) {
    print("any and all")
  }
  match list_find<Text>(["a", "bb", "ccc"], fn(t: Text) -> Bool { return text_length(t) == 2 }) {
    Some(t) => print(t)
    None => print("none")
  }
  const names = ["carol", "al", "bob", "dee"]
  const by_length = list_sort_by_keys<Text, I64>(names, list_map<Text, I64>(names, text_length))
  print(text_join(by_length, ","))"#,
    );
    assert_eq!(
        run(&src).unwrap(),
        "2,4,6\n720\nany and all\nbb\nal,bob,dee,carol\n"
    );
}

#[test]
fn a_function_value_with_effects() {
    let src = main_body(
        "  const log = fn(t: Text) -> Unit effects { io } {\n    print(\"log: \" + t)\n  }\n  log(\"a\")\n  const run_twice = fn(f: fn(Text) -> Unit effects { io }) -> Unit effects { io } {\n    f(\"x\")\n    f(\"y\")\n  }\n  run_twice(log)",
    );
    assert_eq!(run(&src).unwrap(), "log: a\nlog: x\nlog: y\n");
}

#[test]
fn errors_in_function_values() {
    let cases = [
        // A function value reads only constants.
        (
            "function f() -> I64 {\n  var n = 1\n  n = 2\n  const g = fn() -> I64 {\n    return n\n  }\n  return g()\n}\n",
            "CLO001",
        ),
        // It cannot change the enclosing function's variables.
        (
            "function f() -> I64 {\n  var n = 1\n  const g = fn() -> Unit {\n    n = 2\n  }\n  g()\n  return n\n}\n",
            "CLO001",
        ),
        // Its body needs its own effects.
        (
            "function f() -> Unit\neffects { io }\n{\n  const g = fn() -> Unit {\n    print(\"x\")\n  }\n  g()\n}\n",
            "EFF001",
        ),
        // Calling it needs its effects.
        (
            "function f(g: fn() -> Unit effects { io }) -> Unit {\n  g()\n}\n",
            "EFF001",
        ),
        // A function with effects does not fit where a pure one is expected.
        (
            "function apply(f: fn(Text) -> Unit, x: Text) -> Unit\n{\n  f(x)\n}\n\nfunction g() -> Unit\neffects { io }\n{\n  apply(print, \"a\")\n}\n",
            "TYP001",
        ),
        // Every path returns.
        (
            "function f() -> fn(Bool) -> I64 {\n  return fn(b: Bool) -> I64 {\n    if b {\n      return 1\n    }\n  }\n}\n",
            "RET001",
        ),
        // `break` does not reach a loop outside the function value.
        (
            "function f() -> Unit {\n  while true {\n    const g = fn() -> Unit {\n      break\n    }\n    g()\n  }\n}\n",
            "LOP001",
        ),
        // A generic function is not one value.
        (
            "function id<T>(x: T) -> T {\n  return x\n}\n\nfunction f() -> fn(I64) -> I64 {\n  return id\n}\n",
            "TYP004",
        ),
        // A local that is not a function cannot be called.
        (
            "function f() -> I64 {\n  const n = 1\n  return n(2)\n}\n",
            "TYP004",
        ),
        // Arity.
        (
            "function f(g: fn(I64) -> I64) -> I64 {\n  return g(1, 2)\n}\n",
            "TYP002",
        ),
        // Function values cannot be compared.
        (
            "function f(g: fn() -> Unit, h: fn() -> Unit) -> Bool {\n  return g == h\n}\n",
            "TYP008",
        ),
        // Unknown effect in a function type.
        (
            "function f(g: fn() -> Unit effects { disk }) -> Unit {\n}\n",
            "EFF002",
        ),
    ];
    for (items, code) in cases {
        assert_eq!(codes(items), [code], "{items}");
    }
}

#[test]
fn a_function_types_effects_on_the_next_line_belong_to_the_signature() {
    let src = module(
        "function make() -> fn(Text) -> Unit\neffects { io }\n{\n  print(\"making\")\n  return fn(t: Text) -> Unit {\n  }\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  const f = make()\n  f(\"x\")\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "making\n");
}

#[test]
fn a_long_chain_of_closures_drops_without_overflow() {
    let src = main_body(
        "  var f = fn() -> I64 {\n    return 0\n  }\n  var i = 0\n  while i < 300000 {\n    const g = f\n    f = fn() -> I64 {\n      return g() + 1\n    }\n    i = i + 1\n  }\n  print(\"built\")",
    );
    assert_eq!(run(&src).unwrap(), "built\n");
}

#[test]
fn calls_through_function_values_hit_the_stack_limit_cleanly() {
    let src = module(
        "function forever(f: fn(I64) -> I64, n: I64) -> I64 {\n  return f(n)\n}\n\nfunction step(n: I64) -> I64 {\n  return forever(step, n + 1)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(step(0)))\n}\n",
    );
    let err = run(&src).unwrap_err();
    assert!(err.starts_with("stack overflow"), "{err}");
}

#[test]
fn a_list_read_after_a_closure_captures_it_is_still_there() {
    let src = main_body(
        "  const items = [1, 2, 3]\n  const count = fn() -> I64 {\n    return list_length<I64>(items)\n  }\n  print(text_of_int(count() + list_length<I64>(items)))\n  const grown = list_push<I64>(items, 4)\n  print(text_of_int(count()) + \" \" + text_of_int(list_length<I64>(grown)))",
    );
    assert_eq!(run(&src).unwrap(), "6\n3 4\n");
}

#[test]
fn editing_a_function_used_as_a_value_rechecks_its_users() {
    let src = module(
        "function inc(x: I64) -> I64 {\n  return x + 1\n}\n\nfunction use_it() -> I64 {\n  const f: fn(I64) -> I64 = inc\n  return f(1)\n}\n",
    );
    let mut ws = build(&[("t.rift", &src)]);
    assert!(diags_of(&ws).is_empty());
    let id = ws.lookup("t", "inc").unwrap();
    ws.replace_def(id, "function inc(x: Text) -> I64 {\n  return 1\n}\n".into());
    assert_eq!(normalized(&ws), normalized(&cold_rebuild(&ws)));
    assert!(diags_of(&ws).iter().any(|d| d.code == "TYP001"));
}

#[test]
fn mapping_a_million_elements_is_fast() {
    // `list_map` pushes each result onto the list it builds. A copy of that list on each
    // push allocates it again: the bytes grow with the square of the length.
    assert_linear("bytes allocated", 250_000, |n| {
        let src = main_body(&format!(
            "  const xs = list_range(0, {n})\n  const ys = list_map<I64, I64>(xs, fn(x: I64) -> I64 {{ return x * 2 }})\n  print(text_of_int(list_fold<I64, I64>(ys, 0, fn(a: I64, b: I64) -> I64 {{ return a + b }})))"
        ));
        let (out, bytes) = counting::allocated_by(|| run(&src).unwrap());
        assert_eq!(out, format!("{}\n", n * (n - 1)));
        bytes
    });
}

#[test]
fn reading_a_var_has_a_repair_that_copies_it_to_a_constant() {
    let src = module(
        "function f(xs: List<I64>) -> List<I64> {\n  var counts = map_empty<I64, I64>()\n  counts = map_set<I64, I64>(counts, 1, 10)\n  if true {\n    const out = list_map<I64, I64>(xs, fn(x: I64) -> I64 {\n      return map_get_or<I64, I64>(counts, x, 0) + list_length<I64>(xs) + map_size<I64, I64>(counts)\n    })\n    return out\n  }\n  return xs\n}\n",
    );
    let fixed = repair_fixes(&[("t.rift", &src)], "CLO001");
    let text = &fixed[0].1;
    assert!(
        text.contains("  if true {\n    const counts_now = counts\n    const out = list_map<I64, I64>(xs, fn(x: I64) -> I64 {\n      return map_get_or<I64, I64>(counts_now, x, 0) + list_length<I64>(xs) + map_size<I64, I64>(counts_now)"),
        "{text}"
    );
}

#[test]
fn a_var_read_in_a_one_line_match_arm_has_no_line_to_copy_on() {
    let items = "function f(o: Option<I64>) -> I64 {\n  var n = 1\n  n = 2\n  match o {\n    Some(_) => n = list_fold<I64, I64>([1], 0, fn(a: I64, b: I64) -> I64 { return a + b + n })\n    None => {\n    }\n  }\n  return n\n}\n";
    let ws = build(&[("t.rift", &module(items))]);
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| d.code == "CLO001")
        .collect();
    assert_eq!(found.len(), 1);
    assert!(found[0].repairs.is_empty());
}
