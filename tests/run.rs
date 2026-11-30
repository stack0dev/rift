//! Running programs: semantics, run-time errors, and record/replay.

mod common;

use common::*;
use rift::host::{
    LiveHost, ReplayHost, Trace, decode_value, encode_value, read_trace, write_trace,
};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Trap};

fn entry(ws: &Workspace) -> u32 {
    ws.lookup("t", "main").expect("test programs define t.main")
}

/// Checks `src` (module `t`), runs `t.main`, and returns its output and result.
fn run_with(src: &str, limits: Limits) -> (String, Result<Value, Trap>, Option<Trace>) {
    let ws = build(&[("t.rift", src)]);
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "the program has errors: {found:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let result = vm::run(&ws, entry(&ws), Vec::new(), &mut host, limits);
    let trace = host.recorded.take().map(|entries| Trace {
        waiting: false,
        stopped: None,
        returned: None,
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries,
    });
    (String::from_utf8(out).unwrap(), result, trace)
}

fn run(src: &str) -> (String, Result<Value, Trap>) {
    let (out, result, _) = run_with(src, Limits::default());
    (out, result)
}

fn output(src: &str) -> String {
    let (out, result) = run(src);
    if let Err(t) = result {
        panic!("trap: {}\noutput so far:\n{out}", t.message);
    }
    out
}

fn trap_message(src: &str) -> String {
    match run(src).1 {
        Err(t) => t.message,
        Ok(v) => panic!("expected a trap, got {v:?}"),
    }
}

fn program(body: &str) -> String {
    format!("module t\n\n{body}")
}

#[test]
fn records_unions_options_and_results_work() {
    let src = program(
        r#"type Kind = union {
  Empty
  Count(I64)
  Named(Text, I64)
}

type Item = record {
  name: Text
  count: I64
  kind: Kind
}

type Id = nominal I64

function describe(k: Kind) -> Text
{
  match k {
    Kind.Empty => {
      return "empty"
    }
    Kind.Count(n) => {
      return "count " + text_of_int(n)
    }
    Kind.Named(label, n) => {
      return label + " " + text_of_int(n)
    }
  }
}

function find(items: Item, wanted: Text) -> Option<I64>
{
  if items.name == wanted {
    return Some(items.count)
  }
  return None
}

function safe_div(a: I64, b: I64) -> Result<I64, Text>
{
  if b == 0 {
    return Err("divide by zero")
  }
  return Ok(a / b)
}

function identity<T>(value: T) -> T
{
  return value
}

function main() -> Unit
effects { io }
{
  // Fields written out of declaration order.
  const item = Item { kind: Kind.Named("box", 3), count: 7, name: "desk" }
  print(describe(item.kind))
  print(describe(Kind.Empty))
  print(describe(Kind.Count(-4)))
  match find(item, "desk") {
    Some(n) => print("found " + text_of_int(n))
    None => print("missing")
  }
  match find(item, "lamp") {
    Some(n) => print("found " + text_of_int(n))
    None => print("missing")
  }
  match safe_div(10, 0) {
    Ok(v) => print(text_of_int(v))
    Err(e) => print(e)
  }
  const id = Id(42)
  print(text_of_int(identity<I64>(id.value)))
  print(identity<Text>("generic"))
}
"#,
    );
    assert_eq!(
        output(&src),
        "box 3\nempty\ncount -4\nfound 7\nmissing\ndivide by zero\n42\ngeneric\n"
    );
}

#[test]
fn control_flow_works() {
    let src = program(
        r#"function classify(n: I64) -> Text
{
  if n < 0 {
    return "negative"
  } else if n == 0 {
    return "zero"
  } else if n < 10 {
    return "small"
  } else {
    return "large"
  }
}

function crash() -> Bool
{
  const zero = 0
  return 1 / zero == 1
}

function main() -> Unit
effects { io }
{
  var sum = 0
  var i = 1
  while i <= 100 {
    sum = sum + i
    i = i + 1
  }
  print(text_of_int(sum))
  print(classify(-5) + " " + classify(0) + " " + classify(3) + " " + classify(30))
  // The right side must not run.
  if false && crash() {
    print("wrong")
  }
  if true || crash() {
    print("short circuit")
  }
  print(text_of_int(text_length("héllo")))
  if "a" + "b" == "ab" && !(1 == 2) {
    print("text equality")
  }
  print(text_of_int(17 % 5) + " " + text_of_int(-17 / 5))
}
"#,
    );
    assert_eq!(
        output(&src),
        "5050\nnegative zero small large\nshort circuit\n5\ntext equality\n2 -3\n"
    );
}

const DEEP_RECURSION: &str = "module t

function depth(n: I64) -> I64
{
  if n == 0 {
    return 0
  }
  return 1 + depth(n - 1)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(depth(200000)))
}
";

#[test]
fn a_deep_recursion_keeps_a_short_trace() {
    let ws = build(&[("t.rift", DEEP_RECURSION)]);
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let trap = vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).unwrap_err();
    assert!(
        trap.message.starts_with("stack overflow"),
        "{}",
        trap.message
    );
    assert_eq!(trap.frames.len(), 40);
    assert!(trap.omitted > 99_000, "{}", trap.omitted);
    assert_eq!(trap.frames.len() + trap.omitted, vm::MAX_FRAMES);
    assert_eq!(ws.qualified_name(trap.frames[39].0), "t.main");
    assert_eq!(ws.qualified_name(trap.frames[0].0), "t.depth");
}

#[test]
fn a_shallow_trace_is_complete() {
    let src = program(
        "function b(x: I64) -> I64\n{\n  return 1 / x\n}\n\nfunction a(x: I64) -> I64\n{\n  return b(x)\n}\n\nfunction main() -> Unit\n{\n  const _ = a(0)\n}\n",
    );
    let trap = run(&src).1.unwrap_err();
    assert_eq!(trap.frames.len(), 3);
    assert_eq!(trap.omitted, 0);
}

#[test]
fn integer_overflow_stops_the_program_with_its_location() {
    let src = program(
        "function bump(x: I64) -> I64\n{\n  return x + 1\n}\n\nfunction main() -> Unit\n{\n  const top: I64 = 9223372036854775807\n  const _ = bump(top)\n}\n",
    );
    let ws = build(&[("t.rift", &src)]);
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let trap = vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).unwrap_err();
    assert_eq!(
        trap.message,
        "integer overflow: the result of `+` does not fit in I64"
    );
    let names: Vec<String> = trap
        .frames
        .iter()
        .map(|(id, _)| ws.qualified_name(*id))
        .collect();
    assert_eq!(names, vec!["t.bump", "t.main"]);
    let at = ws.locate_span(trap.frames[0].0, trap.frames[0].1).unwrap();
    assert_eq!((at.line, at.col), (5, 10));
}

#[test]
fn remainder_of_the_smallest_integer_by_minus_one_stops_every_signed_width() {
    let i32_case = program(
        "function main() -> Unit\n{\n  const x: I32 = -2147483648\n  const y: I32 = -1\n  const _ = x % y\n}\n",
    );
    let message = trap_message(&i32_case);
    assert!(
        message.contains("integer overflow") && message.contains("I32"),
        "{message}"
    );

    let i64_case = program(
        "function main() -> Unit\n{\n  const x: I64 = -9223372036854775807 - 1\n  const y: I64 = -1\n  const _ = x % y\n}\n",
    );
    let message = trap_message(&i64_case);
    assert!(
        message.contains("integer overflow") && message.contains("I64"),
        "{message}"
    );

    let ordinary = program(
        "function main() -> Unit\neffects { io }\n{\n  const a: I32 = 7\n  const b: I32 = -7\n  const c: I32 = 3\n  const one: I32 = 1\n  const minus_one: I32 = -1\n  if a % c == one && b % c == minus_one\n  {\n    print(\"ok\")\n  }\n}\n",
    );
    assert_eq!(output(&ordinary), "ok\n");
}

#[test]
fn each_integer_type_has_its_own_range() {
    let u8_overflow =
        program("function main() -> Unit\n{\n  const a: U8 = 255\n  const b: U8 = a + 1\n}\n");
    assert_eq!(
        trap_message(&u8_overflow),
        "integer overflow: the result of `+` does not fit in U8"
    );
    let u32_under =
        program("function main() -> Unit\n{\n  const a: U32 = 0\n  const b: U32 = a - 1\n}\n");
    assert_eq!(
        trap_message(&u32_under),
        "integer overflow: the result of `-` does not fit in U32"
    );
    let i32_mul =
        program("function main() -> Unit\n{\n  const a: I32 = 65536\n  const b: I32 = a * a\n}\n");
    assert_eq!(
        trap_message(&i32_mul),
        "integer overflow: the result of `*` does not fit in I32"
    );
    let div_zero =
        program("function main() -> Unit\n{\n  const a = 1\n  const b = 0\n  const c = a / b\n}\n");
    assert_eq!(trap_message(&div_zero), "division by zero");
    let min_div = program(
        "function main() -> Unit\n{\n  const a: I64 = -9223372036854775808\n  const c = a / -1\n}\n",
    );
    assert_eq!(
        trap_message(&min_div),
        "integer overflow: the result of `/` does not fit in I64"
    );
    let big_u64 = program(
        "function main() -> Unit\neffects { io }\n{\n  const big: U64 = 18446744073709551615\n  const half: U64 = 9223372036854775808\n  if big > half && half > 1 && big - half == 9223372036854775807 {\n    print(\"u64 ok\")\n  }\n}\n",
    );
    assert_eq!(output(&big_u64), "u64 ok\n");
}

#[test]
fn contracts_run() {
    let requires = program(
        "function half(n: I64) -> I64\nrequires n % 2 == 0\n{\n  return n / 2\n}\n\nfunction main() -> Unit\n{\n  const _ = half(3)\n}\n",
    );
    assert_eq!(trap_message(&requires), "`requires n % 2 == 0` failed");
    let ensures = program(
        "function big() -> I64\nensures result > 10\n{\n  if true {\n    return 5\n  }\n  return 50\n}\n\nfunction main() -> Unit\n{\n  const _ = big()\n}\n",
    );
    assert_eq!(trap_message(&ensures), "`ensures result > 10` failed");
    let passing = program(
        "function big() -> I64\nensures result > 10\n{\n  return 50\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(big()))\n}\n",
    );
    assert_eq!(output(&passing), "50\n");
}

#[test]
fn runaway_programs_stop() {
    let recursion = program(
        "function down(n: I64) -> I64\n{\n  return down(n + 1)\n}\n\nfunction main() -> Unit\n{\n  const _ = down(0)\n}\n",
    );
    assert!(trap_message(&recursion).starts_with("stack overflow"));
    let looping = program("function main() -> Unit\n{\n  while true {\n  }\n}\n");
    let (_, result, _) = run_with(
        &looping,
        Limits {
            max_steps: Some(10_000),
            ..Limits::default()
        },
    );
    assert_eq!(
        result.unwrap_err().message,
        "the program ran more than 10000 steps"
    );
}

const DICE: &str = "module t\n\nfunction main() -> Unit\neffects { io, random, clock }\n{\n  const a = random_below(1000)\n  const b = random_below(1000)\n  const t = now_ms()\n  print(text_of_int(a) + \" \" + text_of_int(b) + \" \" + text_of_int(t))\n}\n";

#[test]
fn a_recorded_run_replays_exactly() {
    let (out, result, trace) = run_with(DICE, Limits::default());
    result.unwrap();
    let trace = trace.unwrap();
    assert_eq!(trace.entries.len(), 4);
    let text = write_trace(&trace);
    let read = read_trace(&text).unwrap();
    assert_eq!(read, trace);

    let ws = build(&[("t.rift", DICE)]);
    let mut replayed = Vec::new();
    let mut host = ReplayHost::new(&mut replayed, read);
    vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).unwrap();
    assert_eq!(String::from_utf8(replayed).unwrap(), out);
}

#[test]
fn replay_stops_when_the_program_does_something_else() {
    let (_, _, trace) = run_with(DICE, Limits::default());
    let trace = trace.unwrap();
    let changed = DICE.replace(
        "random_below(1000)\n  const t",
        "random_below(999)\n  const t",
    );
    let ws = build(&[("t.rift", &changed)]);
    let mut sink = Vec::new();
    let mut host = ReplayHost::new(&mut sink, trace.clone());
    let trap = vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).unwrap_err();
    assert!(
        trap.message.starts_with("replay diverged at effect #2: the trace has random_below(1000), but the program called random_below(999)"),
        "{}",
        trap.message
    );

    let fewer = DICE.replace("  const t = now_ms()\n  print(text_of_int(a) + \" \" + text_of_int(b) + \" \" + text_of_int(t))\n", "");
    let ws = build(&[("t.rift", &fewer)]);
    let mut sink = Vec::new();
    let mut host = ReplayHost::new(&mut sink, trace);
    let trap = vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).unwrap_err();
    assert_eq!(
        trap.message,
        "replay diverged: the program ended with 2 recorded effect(s) unused"
    );
}

#[test]
fn trace_values_round_trip() {
    let values = vec![
        Value::Unit,
        Value::Bool(true),
        Value::Int(i64::MIN),
        Value::Int(-1),
        Value::F64(2.5),
        Value::text("line\n\"quoted\" é"),
        Value::Record(vec![Value::Int(1), Value::text("a")].into()),
        Value::variant(2, vec![Value::variant(1, vec![]), Value::Bool(false)]),
    ];
    for v in values {
        let text = encode_value(&v).to_string();
        let back = decode_value(&rift::json::parse(&text).unwrap()).unwrap();
        assert_eq!(back, v, "{text}");
    }
}

#[test]
fn an_edited_body_runs_its_new_code() {
    let src = program(
        "function value() -> I64\n{\n  return 1\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(value()))\n}\n",
    );
    let mut ws = build(&[("t.rift", &src)]);
    let run_once = |ws: &Workspace| {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        vm::run(ws, entry(ws), Vec::new(), &mut host, Limits::default()).unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(run_once(&ws), "1\n");
    let id = ws.lookup("t", "value").unwrap();
    ws.replace_def(id, "function value() -> I64\n{\n  return 2\n}\n\n".into());
    assert_eq!(run_once(&ws), "2\n");
}

#[test]
fn generated_programs_run() {
    let mut files = rift::synth::generate(400, 9);
    files[1]
        .1
        .push_str("\nfunction main() -> Unit\neffects { io }\n{\n  p9(3)\n  p14(500)\n}\n");
    let ws = Workspace::build(files, 2).0;
    assert!(diags_of(&ws).is_empty());
    let main = ws.lookup("m1", "main").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    assert_eq!(String::from_utf8(out).unwrap().lines().count(), 2);
}
