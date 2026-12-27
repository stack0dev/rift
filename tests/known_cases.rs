//! Machine code and compiled programs keep the parts of a case or a record in values of
//! their own where the whole is only made to be taken apart (`src/tir/cases.rs`). These
//! tests compare the `off`, `tir`, and `typed` modes, at every step limit, on functions
//! that return an `Option`, a `Result`, a union, and a record, on records that loops
//! change, on wholes that something else holds, and on the path of an `Err`, then on
//! generated programs, which they also compare with compiled programs. They count live
//! allocations, and the allocations of a loop.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::Rng;
use rift::store::Workspace;
use rift::vm::Native;
use std::process::Command;

fn build(src: &str) -> Workspace {
    let ws = common::build(&[("t.rift", src)]);
    let found: Vec<_> = common::diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}\n{src}");
    ws
}

/// Runs `t.main` in the three modes with `max_steps`, checks that they agree and that
/// machine code leaves no allocation behind, and returns the outcome.
fn agree_at(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has a main");
    let run = |mode| run_entry(ws, entry, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in [Native::Tir, Native::Typed] {
        assert_eq!(off, run(mode), "{mode:?} differs from off: {what}");
    }
    let before = counting::live();
    run(Native::Typed);
    assert_eq!(
        counting::live(),
        before,
        "limit {max_steps:?} leaks: {what}"
    );
    off
}

/// The outcome of `src`, which every mode has, also at each step limit it reaches.
fn agree(src: &str) -> Outcome {
    let ws = build(src);
    let out = agree_at(&ws, None, src);
    for limit in 1..=out.steps {
        agree_at(&ws, Some(limit), src);
    }
    out
}

/// The types and the helpers of every program: functions that return each kind of whole,
/// change one, borrow one, and hold one.
const START: &str = r#"module t

type S = union {
  Dot
  Round(I64)
  Wide(I64, Text)
  Deep(Option<I64>)
}

type P = record { x: I64, y: F64, t: Text, l: List<I64>, small: U8, on: Bool }

function start(n: I64) -> P {
  return P { x: n, y: 0.5, t: "p" + text_of_int(n), l: [n], small: 7, on: n > 1 }
}

function half(n: I64) -> Option<I64> {
  if n % 2 == 0 { return Some(n / 2) }
  return None
}

function name(n: I64) -> Option<Text> {
  return if n % 3 == 0 { None } else { Some("n" + text_of_int(n)) }
}

function tested(n: I64) -> Result<Text, Text> {
  if n % 5 == 0 { return Err("five") }
  if n % 5 == 4 { return Err("four" + text_of_int(n)) }
  return Ok("ok" + text_of_int(n))
}

function both(a: I64, b: I64) -> Result<I64, Text> {
  const x = tested(a)?
  const y = tested(b)?
  return Ok(text_length(x + y))
}

function shape(n: I64) -> S {
  if n % 4 == 0 { return S.Dot }
  if n % 4 == 1 { return S.Round(n) }
  if n % 4 == 2 { return S.Wide(n, "w" + text_of_int(n)) }
  return S.Deep(half(n + 1))
}

function area(s: S) -> I64 {
  return match s {
    S.Dot => 1
    S.Round(r) => r * r
    S.Wide(a, t) => a + text_length(t)
    S.Deep(d) => match d { Some(k) => k None => 0 - 1 }
  }
}

function moved(p: P, by: I64) -> P {
  return P { ..p, x: p.x + by }
}

function grown(p: P, n: I64) -> P {
  if n % 2 == 0 { return P { ..p, l: list_push<I64>(p.l, n), on: !p.on } }
  return P { ..p, t: p.t + "g", y: p.y + 1.0 }
}

function show(p: P) -> Text {
  var out = text_of_int(p.x) + " " + text_of_f64(p.y) + " " + p.t + " " + text_of_int(int_of_u8(p.small))
  for v in p.l { out = out + "," + text_of_int(v) }
  return if p.on { out + "!" } else { out }
}

function same(p: P) -> P {
  return p
}

type Pair<T> = record { a: T, b: I64 }

function pair<T>(from: List<T>) -> Pair<T> {
  return Pair<T> { a: from[0], b: 1 }
}

function picked<T>(from: List<T>, other: T, n: I64) -> Option<T> {
  if n % 3 == 0 { return Some(other) }
  if n % 3 == 1 { return Some(from[0]) }
  return None
}
"#;

/// A function `name` that runs `body` for `i` from 0 with a number `total`, a text
/// `text`, two records `p` and `q`, and a list of records `kept`, and prints them.
fn function(name: &str, passes: u64, body: &str) -> String {
    format!(
        "
function {name}() -> Unit
effects {{ io }}
{{
  var total = 0
  var text = \"\"
  var p = start(1)
  var q = P {{ ..start(2), t: \"q\" }}
  var kept: List<P> = []
  for i in list_range(0, {passes}) {{
    {body}
  }}
  print(text_of_int(total) + text + show(p) + show(q))
  for k in kept {{ print(show(k)) }}
}}
"
    )
}

fn program(passes: u64, body: &str) -> String {
    START.to_string() + &function("main", passes, body)
}

/// Ways to make a whole and take it apart.
const READS: &[&str] = &[
    "match half(i) { Some(h) => { total = total + h } None => { total = total - 1 } }",
    "total = total + match half(i) { Some(h) => match half(h) { Some(k) => k None => h } None => 7 }",
    "match name(i) { Some(t) => { text = text + t } None => {} }",
    "match name(i) { Some(t) => { text = t + t } None => { text = \"none\" } }",
    "match tested(i) { Ok(t) => { text = text + t } Err(e) => { text = e + text } }",
    "match both(i, i + 1) { Ok(n) => { total = total + n } Err(e) => { text = text + e } }",
    "total = total + area(shape(i))",
    "const s = shape(i)\n    total = total + area(s) + area(s)",
    "match shape(i) { S.Wide(a, t) => { text = text + t } other => { total = total + area(other) } }",
    "const o = if i > 2 { Some(shape(i)) } else { None }\n    match o { Some(s) => { total = total + area(s) } None => {} }",
    "p = moved(p, i)",
    "p = grown(p, i)",
    "p = grown(moved(p, 1), i)\n    q = P { ..q, x: p.x, t: p.t }",
    "const before = p\n    p = grown(q, i)\n    q = before",
    "p = P { ..p, l: list_push<I64>(p.l, list_length<I64>(p.l)), t: p.t + text_of_int(p.x), x: p.x + 1 }",
    "if i % 2 == 0 { p = moved(p, 3) } else { q = grown(q, i) }\n    if p.x > q.x { total = total + 1 }",
    // The case is known where it is tested, with no jump between.
    "const s = S.Wide(i, \"ab\")\n    total = total + match s { S.Wide(a, t) => a + text_length(t) other => 0 - 1 }",
    "const o = Some(i)\n    match o { None => { total = 0 - 1 } Some(n) => { total = total + n } }",
    "const o: Option<I64> = None\n    match o { Some(n) => { total = n } None => { total = total + 1 } }",
    // One part is a number in one place, and an element of a list in another.
    "match picked<I64>([i, 4], i * 2, i) { Some(n) => { total = total + n } None => { total = total - 1 } }",
    "match picked<Text>([text, \"b\"], \"c\", i) { Some(t) => { text = t + \"d\" } None => {} }",
    "var o = pair<I64>([i])\n    if i % 2 == 0 { o = Pair<I64> { a: i * 2, b: 2 } }\n    total = total + o.a * o.b",
    "var o = Pair<I64> { a: i * 2, b: 2 }\n    if i % 2 == 0 { o = pair<I64>([i]) }\n    total = total + o.a * o.b",
    "var o = pair<Text>([text])\n    if i % 2 == 0 { o = Pair<Text> { a: \"e\", b: 2 } }\n    text = o.a + text_of_int(o.b)",
    // Something else holds the whole.
    "p = grown(p, i)\n    kept = list_push<P>(kept, p)",
    "kept = list_push<P>(kept, P { ..p, x: i })\n    p = kept[0]",
    "p = same(grown(p, i))\n    const f = fn(n: I64) -> Text { return p2(n) }\n    text = f(i)",
    "if p == q { total = total + 1 }\n    p = q",
    // It stops: a check inside the match, and arithmetic in a helper.
    "match half(i) { Some(h) => { total = total + 10 / (h - 1) } None => { total = 0 } }",
    "p = moved(p, 4611686018427387904)",
];

fn with_helpers(src: String) -> String {
    src + "\nfunction p2(n: I64) -> Text {\n  return show(grown(start(n), n))\n}\n"
}

#[test]
fn each_whole_that_is_taken_apart_agrees_at_every_step_limit() {
    for body in READS {
        agree(&with_helpers(program(6, body)));
    }
}

#[test]
fn an_err_keeps_its_path_through_helpers() {
    for n in 0..6 {
        let out = agree(&format!(
            "{START}
function second(n: I64) -> Result<I64, Text> {{
  match both(n, 1) {{
    Ok(k) => {{ return Ok(k) }}
    Err(e) => {{ print_nothing() return both(n + 1, 4) }}
  }}
}}

function print_nothing() -> Unit {{}}

function main() -> Result<Unit, Text>
effects {{ io }}
{{
  const k = second({n})?
  print(text_of_int(k))
  const t = tested(k)?
  print(t)
  return Ok(())
}}
"
        ));
        assert!(out.steps > 0);
    }
}

#[test]
fn a_loop_that_takes_its_wholes_apart_allocates_nothing_for_them() {
    for body in [
        "match half(i) { Some(h) => { total = total + h % 7 } None => { total = total - 1 } }",
        "p = moved(p, 1)",
        "p = P { ..p, x: q.x + i, y: p.y * 0.5 }\n    q = P { ..q, x: p.x % 100, on: p.on }",
    ] {
        let made = |passes| {
            let ws = build(&program(passes, body));
            let entry = ws.lookup("t", "main").unwrap();
            let run = || run_entry(&ws, entry, Vec::new(), Native::Typed, None).0;
            run();
            counting::made_by(run).1
        };
        // The texts of longer numbers can take one more each.
        let (few, many) = (made(100), made(5_000));
        assert!(many <= few + 3, "{few} {many} {body}");
    }
}

/// A function `name` with a random body: helpers that return wholes, in each other, with
/// their results matched, read, changed, and kept.
fn generated(name: &str, rng: &mut Rng) -> String {
    fn record(rng: &mut Rng, deep: u32) -> String {
        if deep == 0 {
            return rng.pick(&["p", "q", "start(i)", "p", "q"]).to_string();
        }
        let of = record(rng, deep - 1);
        match rng.below(6) {
            0 => format!("moved({of}, {})", number(rng, 1)),
            1 | 2 => format!("grown({of}, {})", number(rng, 1)),
            3 => format!("same({of})"),
            4 => format!("P {{ ..{of}, x: {} }}", number(rng, 1)),
            _ => format!(
                "if {} % 2 == 0 {{ {of} }} else {{ {} }}",
                number(rng, 1),
                record(rng, deep - 1)
            ),
        }
    }
    fn number(rng: &mut Rng, deep: u32) -> String {
        if deep == 0 {
            return rng
                .pick(&["i", "3", "total % 11", "p.x % 13", "q.x % 7"])
                .into();
        }
        let n = number(rng, deep - 1);
        let id = rng.next();
        match rng.below(5) {
            0 => {
                let other = number(rng, 0);
                format!("(match half({n}) {{ Some(h{id}) => h{id} None => {other} }})")
            }
            1 => format!("area(shape({n}))"),
            2 => format!(
                "(match tested({n}) {{ Ok(t{id}) => text_length(t{id}) \
                 Err(e{id}) => 0 - text_length(e{id}) }})"
            ),
            3 => format!(
                "(match both({n}, i) {{ Ok(n{id}) => n{id} Err(e{id}) => text_length(e{id}) }})"
            ),
            _ => n,
        }
    }
    fn statement(rng: &mut Rng, deep: u32) -> String {
        let id = rng.next();
        match rng.below(if deep == 0 { 6 } else { 9 }) {
            0 | 1 => format!("p = {}", record(rng, 2)),
            2 => format!("q = {}", record(rng, 2)),
            3 => format!("total = (total + {}) % 100003", number(rng, 2)),
            4 => format!("kept = list_push<P>(kept, {})", record(rng, 1)),
            5 => format!("const held{id} = p\n    p = q\n    q = held{id}"),
            6 => format!(
                "match name({}) {{ Some(t{id}) => {{ text = t{id} + text\n {} }} None => {{ {} }} }}",
                number(rng, 1),
                statement(rng, deep - 1),
                statement(rng, deep - 1),
            ),
            7 => format!(
                "if {} > 4 {{ {} }}",
                number(rng, 1),
                statement(rng, deep - 1)
            ),
            _ => format!(
                "match shape({}) {{ S.Wide(a{id}, t{id}) => {{ p = P {{ ..p, t: t{id}, x: a{id} }} }} \
                 other{id} => {{ {}\n total = total + area(other{id}) }} }}",
                number(rng, 1),
                statement(rng, deep - 1),
            ),
        }
    }
    let body: Vec<String> = (0..2 + rng.below(4)).map(|_| statement(rng, 2)).collect();
    function(name, 5, &body.join("\n    "))
}

/// Runs `n` generated programs from `seed`.
fn fuzz(seed: u64, n: u64) {
    let mut rng = Rng(seed);
    for _ in 0..n {
        let src = START.to_string() + &generated("main", &mut rng);
        agree_at(&build(&src), None, &src);
    }
}

#[test]
fn generated_programs_agree() {
    fuzz(5, 400);
}

/// `RIFT_CASES_FUZZ=N RIFT_CASES_FUZZ_FROM=SEED cargo test --release --test known_cases
/// the_long -- --ignored`
#[test]
#[ignore]
fn the_long_fuzz_agrees() {
    let read = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
    fuzz(
        read("RIFT_CASES_FUZZ_FROM").unwrap_or(1),
        read("RIFT_CASES_FUZZ").unwrap_or(10_000),
    );
}

#[test]
fn compiled_programs_match_bytecode() {
    let mut functions = Vec::new();
    for (n, body) in READS[..READS.len() - 2].iter().enumerate() {
        let name = format!("read_{n}");
        functions.push((name.clone(), function(&name, 9, body)));
    }
    let mut rng = Rng(23);
    for n in 0..100 {
        let name = format!("case_{n}");
        functions.push((name.clone(), generated(&name, &mut rng)));
    }
    let calls: String = functions
        .iter()
        .map(|(n, _)| format!("  {n}()\n"))
        .collect();
    let texts: String = functions.iter().map(|(_, t)| t.as_str()).collect();
    let src = with_helpers(format!(
        "{START}\nfunction main() -> Unit\neffects {{ io }}\n{{\n{calls}}}\n{texts}"
    ));
    let dir = common::TestDir::with_files("known-cases", &[("t.rift", &src)]);
    let (file, exe) = (dir.join("t.rift"), dir.join("t"));
    let run = |command: &mut Command| {
        let out = common::bounded("a run", || command.output().unwrap());
        let errors = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{errors}\n{src}");
        String::from_utf8(out.stdout).unwrap()
    };
    let rift = env!("CARGO_BIN_EXE_rift");
    run((Command::new(rift).args(["build", "--aot-c"]).arg(&file))
        .arg("-o")
        .arg(&exe));
    let off = run(Command::new(rift)
        .env("RIFT_NATIVE", "off")
        .arg("run")
        .arg(&file));
    let compiled = run(&mut Command::new(&exe));
    for (a, b) in compiled.lines().zip(off.lines()) {
        assert_eq!(a, b);
    }
    assert_eq!(compiled.len(), off.len());
}
