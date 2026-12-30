//! Compiled functions that return a record or a case in parts, with no allocation
//! (`src/aot_c/opt/returns.rs`). The results must be those of the bytecode interpreter, and
//! a program must give back every block that it takes.
mod common;
#[path = "common/compiled.rs"]
mod compiled;

use compiled::{Random, agree_with_bytecode, compile, has_cc, output};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

/// Runs `f` for each number below `count`, on four threads.
fn on_threads(count: u64, f: impl Fn(u64) + Sync) {
    std::thread::scope(|scope| {
        for first in 0..4 {
            let f = &f;
            scope.spawn(move || (first..count).step_by(4).for_each(f));
        }
    });
}

/// How many rounds the second run of a program makes that the first does not.
const MORE_ROUNDS: usize = 40;

/// The number of blocks that the program still holds when it ends, after `rounds` calls of
/// its `round`. The allocator's names are replaced in the C text by ones that count.
fn blocks_held(dir: &Path, code: &str, rounds: usize) -> i64 {
    let exe = dir.join("counted");
    if !exe.exists() {
        // Tasks run on several threads.
        let mut counted = code.replacen(
            "#define malloc(size)",
            "static _Atomic int64_t blocks_held;
static __attribute__((destructor)) void say_held(void) { fprintf(stderr, \"held %lld\\n\", (long long)blocks_held); }
static void *counted(void *p) { blocks_held += p != NULL; return p; }
static void counted_free(void *p) { blocks_held -= p != NULL; rift_free(p); }
#define malloc(size)",
            1,
        );
        for (from, to) in [
            (") rift_malloc(size)", ") counted(rift_malloc(size))"),
            (
                ") rift_calloc(count, size)",
                ") counted(rift_calloc(count, size))",
            ),
            (") rift_free(p)", ") counted_free(p)"),
        ] {
            assert_eq!(counted.matches(from).count(), 1, "{from}");
            counted = counted.replacen(from, to, 1);
        }
        std::fs::write(dir.join("counted.c"), counted).unwrap();
        let mut cc = Command::new("cc");
        cc.args(["-O1", "-w", "counted.c", "-o", "counted", "-lm"]);
        let out = output(cc.current_dir(dir));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = output(Command::new(&exe).env("ROUNDS", "1".repeat(rounds)));
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{errors}");
    let held = errors.lines().find_map(|l| l.strip_prefix("held "));
    held.unwrap_or_else(|| panic!("{errors}")).parse().unwrap()
}

/// Compiles `module t` with `functions` and `round`, and checks what it prints and what it
/// holds at its end. Returns the C text.
fn check(name: &str, functions: &str) -> String {
    let dir = common::TestDir::new(name);
    let source = format!(
        "module t
{functions}
function main() -> Unit effects {{ io, env }} {{
  const rounds = match env_get(\"ROUNDS\") {{ Some(t) => text_length(t) None => 1 }}
  for _ in list_range(0, rounds) {{ round() }}
}}
"
    );
    let code = compile(&dir, &source);
    agree_with_bytecode(&dir, &source);
    // Each round makes the same calls, so a block that is not given back adds one or more a
    // round. The threads that run tasks keep a few blocks, and how many of them have started
    // when the program ends differs from run to run.
    let one = blocks_held(&dir, &code, 1);
    let more = blocks_held(&dir, &code, 1 + MORE_ROUNDS);
    assert!(
        more - one < MORE_ROUNDS as i64,
        "blocks held after 1 round: {one}, after {MORE_ROUNDS} more: {more}\n{source}"
    );
    code
}

/// How many functions of the C text have code that returns in parts.
fn in_parts(code: &str) -> usize {
    code.lines()
        .filter(|l| l.starts_with("static RiftParts") && l.ends_with('{'))
        .count()
}

/// A type a function returns, and the text of one of its values as the function `show` of
/// the type gives it.
const TYPES: [(&str, &str); 7] = [
    ("Option<I64>", "option_number"),
    ("Option<Text>", "option_text"),
    ("Result<I64, Text>", "result_number"),
    ("Result<Text, Text>", "result_text"),
    ("Shape", "shape"),
    ("Pair", "pair"),
    ("I64", "text_of_int"),
];

const DECLARATIONS: &str = r#"
type Shape = union {
  Empty
  Size(I64)
  Named(Text, List<I64>)
}
type Pair = record { name: Text, xs: List<I64>, n: I64 }
type State = record { log: Text, xs: List<I64>, n: I64 }

function option_number(o: Option<I64>) -> Text {
  return match o { Some(n) => "some " + text_of_int(n) None => "none" }
}
function option_text(o: Option<Text>) -> Text {
  return match o { Some(t) => "some " + t None => "none" }
}
function result_number(o: Result<I64, Text>) -> Text {
  return match o { Ok(n) => "ok " + text_of_int(n) Err(e) => "err " + e }
}
function result_text(o: Result<Text, Text>) -> Text {
  return match o { Ok(t) => "ok " + t Err(e) => "err " + e }
}
function shape(s: Shape) -> Text {
  return match s {
    Shape.Empty => "empty"
    Shape.Size(n) => "size " + text_of_int(n)
    Shape.Named(t, xs) => t + text_of_int(list_length(xs))
  }
}
function pair(p: Pair) -> Text {
  return p.name + text_of_int(list_length(p.xs)) + ":" + text_of_int(p.n)
}
function last(s: State) -> Text {
  return s.log + " " + text_of_int(list_length(s.xs)) + " " + text_of_int(s.n)
}
"#;

/// An expression of the type at `ty` in `TYPES`, of the names in scope in every function.
fn value(r: &mut Random, ty: usize) -> String {
    let number = r.pick(&["n", "p.n", "n * 3 - p.n", "list_length(p.xs)"]);
    let text = r.pick(&["p.log", "\"c\"", "\"t\" + text_of_int(n)", "text"]);
    let list = r.pick(&["p.xs", "[n, 2]", "xs", "[]"]);
    match (TYPES[ty].0, r.below(3)) {
        ("Option<I64>", 0) | ("Option<Text>", 0) => "None".into(),
        ("Option<I64>", _) => format!("Some({number})"),
        ("Option<Text>", _) => format!("Some({text})"),
        ("Result<I64, Text>", 0) | ("Result<Text, Text>", 0) => format!("Err({text})"),
        ("Result<I64, Text>", _) => format!("Ok({number})"),
        ("Result<Text, Text>", _) => format!("Ok({text})"),
        ("Shape", 0) => "Shape.Empty".into(),
        ("Shape", 1) => format!("Shape.Size({number})"),
        ("Shape", _) => format!("Shape.Named({text}, {list})"),
        ("Pair", _) => format!("Pair {{ name: {text}, xs: {list}, n: {number} }}"),
        _ => number.into(),
    }
}

/// The text of the value named `of`, read where it is. A call of the function `show` would
/// need the value itself, and so keep it on the heap.
fn read(r: &mut Random, ty: usize, of: &str) -> String {
    let (name, show) = TYPES[ty];
    if r.below(4) == 0 {
        return format!("{show}({of})");
    }
    let cases = match name {
        "Option<I64>" => "Some(m) => \"some \" + text_of_int(m) None => \"none\"",
        "Option<Text>" => "Some(m) => m + \"!\" + m None => \"none\"",
        "Result<I64, Text>" => "Ok(m) => text_of_int(m) Err(e) => e",
        "Result<Text, Text>" => "Ok(m) => \"ok\" + m Err(e) => e",
        "Shape" => {
            "Shape.Empty => \"\" Shape.Size(m) => text_of_int(m) Shape.Named(t, ys) => t + text_of_int(list_length(ys))"
        }
        "Pair" => {
            return format!(
                "text_join([{of}.name, {of}.name], {of}.name) + text_of_int(list_length({of}.xs) + {of}.n)"
            );
        }
        _ => return format!("{show}({of})"),
    };
    format!("(match {of} {{ {cases} }})")
}

/// One function: `(its return type, whether it takes the state as inout)`.
type Made = (usize, bool);

fn call(at: usize, (_, inout): Made, n: &str) -> String {
    format!("f{at}({}p, {n})", if inout { "inout " } else { "" })
}

/// A program of functions that call the ones before them.
fn program(r: &mut Random) -> String {
    let mut out = String::from(DECLARATIONS);
    let mut made: Vec<Made> = Vec::new();
    for at in 0..9 {
        let (ty, inout) = (r.below(TYPES.len()), r.below(3) > 0);
        let _ = writeln!(
            out,
            "function f{at}({}: State, n: I64) -> {} {{{}\n  var text = \"v\" + text_of_int(n % 3)\n  var xs = [n]",
            if inout { "inout p" } else { "given" },
            TYPES[ty].0,
            if inout { "" } else { "\n  var p = given" }
        );
        let _ = writeln!(out, "  var result: {} = {}", TYPES[ty].0, value(r, ty));
        let mut calls = 0;
        for k in 0..3 + r.below(5) {
            let c = r.below(4);
            let mut kind = r.below(15);
            if made.is_empty() || calls == 2 {
                kind %= 9;
            }
            let _ = match kind {
                0 if inout => writeln!(
                    out,
                    "  p = State {{ ..p, {} }}",
                    r.pick(&[
                        "n: p.n + 1",
                        "log: p.log + \"x\"",
                        "xs: list_push(p.xs, n)",
                        "log: text, n: n",
                    ])
                ),
                0 | 1 => writeln!(out, "  if n % 4 == {c} {{ return {} }}", value(r, ty)),
                2 => writeln!(
                    out,
                    "  for i in list_range(0, n % 5) {{
    if i % 2 == {} {{ result = {} }} else {{ text = {} }}
  }}",
                    c % 2,
                    value(r, ty),
                    read(r, ty, "result")
                ),
                3 => writeln!(
                    out,
                    "  if n % 3 == {} {{ result = {} }} else {{ xs = list_push(xs, n) }}",
                    c % 3,
                    value(r, ty)
                ),
                4 => writeln!(
                    out,
                    "  const kept{k} = result\n  result = {}\n  text = {} + text",
                    value(r, ty),
                    read(r, ty, &format!("kept{k}"))
                ),
                5 => writeln!(out, "  if n % 7 == {c} {{ return result }}"),
                6 => writeln!(
                    out,
                    "  const kept{k} = result\n  if n % 4 == {c} {{ result = {} }}\n  text = {} + {}",
                    value(r, ty),
                    read(r, ty, &format!("kept{k}")),
                    read(r, ty, "result")
                ),
                7 => writeln!(
                    out,
                    "  const all{k} = [result, {}]\n  if n % 4 == {c} {{ return all{k}[n % 2] }}",
                    value(r, ty)
                ),
                8 if TYPES[ty].0 == "Pair" => writeln!(
                    out,
                    "  for i in list_range(0, n % 4) {{ result = Pair {{ ..result, {} }} }}",
                    r.pick(&[
                        "name: result.name + \"u\"",
                        "name: text",
                        "xs: list_push(result.xs, i), name: \"w\"",
                    ])
                ),
                8 => writeln!(out, "  xs = list_push(xs, {c})"),
                _ => {
                    calls += 1;
                    let callee = r.below(made.len());
                    let its = made[callee].0;
                    let made_call = call(callee, made[callee], r.pick(&["n", "n + 1", "n / 2"]));
                    let name = TYPES[its].0;
                    let shown = read(r, its, &format!("got{k}"));
                    let passes = name.starts_with("Result") && TYPES[ty].0.starts_with("Result")
                        || name.starts_with("Option") && TYPES[ty].0.starts_with("Option");
                    match kind {
                        9 | 10 if passes => writeln!(
                            out,
                            "  const got{k} = {made_call}?\n  text = \"{k}\" + {}",
                            if name.contains("I64") {
                                format!("text_of_int(got{k})")
                            } else {
                                format!("got{k}")
                            }
                        ),
                        11 if its == ty => {
                            writeln!(out, "  if n % 3 != {c} {{ return {made_call} }}")
                        }
                        12 if its == ty => writeln!(out, "  result = {made_call}"),
                        13 => writeln!(
                            out,
                            "  const got{k} = {made_call}\n  const all{k} = [got{k}, got{k}]\n  if all{k}[0] == got{k} {{ text = {shown} }}"
                        ),
                        _ => writeln!(
                            out,
                            "  const got{k} = {made_call}\n  text = {shown} + {}",
                            r.pick(&["\"\"", "p.log", "text_of_int(p.n)"])
                        ),
                    }
                }
            };
        }
        let _ = writeln!(
            out,
            "  if text_length(text) + list_length(xs) == n {{ return {} }}\n  return result\n}}",
            value(r, ty)
        );
        made.push((ty, inout));
    }
    out.push_str("function round() -> Unit effects { io } {\n  for n in list_range(0, 14) {\n");
    out.push_str("    var p = State { log: \"\", xs: [], n: 0 }\n");
    for (at, &function) in made.iter().enumerate() {
        let _ = writeln!(
            out,
            "    print({}({}) + \" \" + last(p))",
            TYPES[function.0].1,
            call(at, function, "n")
        );
    }
    out.push_str("  }\n}\n");
    out
}

fn generated(count: u64, first: u64) {
    if !has_cc() {
        return;
    }
    let functions = std::sync::atomic::AtomicUsize::new(0);
    on_threads(count, |i| {
        let seed = first + i;
        let mut r = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let code = check(&format!("returned_parts_{seed}"), &program(&mut r));
        functions.fetch_add(in_parts(&code), std::sync::atomic::Ordering::Relaxed);
    });
    let functions = functions.into_inner();
    assert!(
        functions as u64 >= 2 * count,
        "{functions} functions in parts"
    );
}

#[test]
fn generated_functions_return_what_bytecode_returns_and_hold_no_block() {
    generated(16, 0);
}

/// `RIFT_PARTS_FUZZ=200 RIFT_PARTS_FUZZ_FROM=100 cargo test --release --test
/// returned_parts the_long -- --ignored`
#[test]
#[ignore = "as many programs as RIFT_PARTS_FUZZ says"]
fn the_long_run_of_generated_functions() {
    let number = |name: &str, other| {
        std::env::var(name).map_or(other, |v| v.parse().expect("a number of programs"))
    };
    generated(
        number("RIFT_PARTS_FUZZ", 100),
        number("RIFT_PARTS_FUZZ_FROM", 1000),
    );
}

/// A parser with its place in a record that every function updates.
const PARSER: &str = r#"
type P = record { codes: List<I64>, pos: I64, line: I64 }

function skip(inout p: P) -> Unit {
  const codes = p.codes
  var pos = p.pos
  while pos >= 0 && pos < list_length<I64>(codes) {
    if codes[pos] != 32 { break }
    pos = pos + 1
  }
  if pos != p.pos { p = P { ..p, pos: pos } }
}

function number(inout p: P) -> Result<I64, Text> {
  skip(inout p)
  const codes = p.codes
  var pos = p.pos
  var v = 0
  while pos >= 0 && pos < list_length<I64>(codes) {
    const c = codes[pos]
    if c < 48 || c > 57 { break }
    v = (v * 10 + c - 48) % 1000007
    pos = pos + 1
  }
  if pos == p.pos { return Err("no number at " + text_of_int(pos)) }
  p = P { ..p, pos: pos }
  return Ok(v)
}

function sum(text: Text) -> Result<I64, Text> {
  const codes = text_codes(text)
  var p = P { codes: codes, pos: 0, line: 1 }
  var total = 0
  while p.pos < list_length<I64>(codes) {
    total = total + number(inout p)?
    skip(inout p)
  }
  return Ok(total)
}

function show(r: Result<I64, Text>) -> Text {
  return match r { Ok(n) => text_of_int(n) Err(e) => e }
}
"#;

/// The body of the C function that returns in parts with this Rift function's code: the
/// one of `code` that has `mark` in it.
fn body<'a>(code: &'a str, mark: &str) -> &'a str {
    code.split("\n}\n")
        .find(|f| f.contains("_parts(bool _proved") && f.contains(mark))
        .unwrap_or_else(|| panic!("no function in parts has {mark}\n{code}"))
}

#[test]
fn a_parser_that_passes_its_state_allocates_nothing_for_a_result() {
    if !has_cc() {
        return;
    }
    let code = check(
        "returned_parts_parser",
        &format!(
            "{PARSER}
function round() -> Unit effects {{ io }} {{
  for t in [\"\", \"1 22  333\", \"7 x\", \"  \", \"12 13 14 15 16 17 18 19\"] {{ print(show(sum(t))) }}
}}"
        ),
    );
    let number = body(&code, "no number at ");
    assert!(!number.contains("malloc("), "{number}");
    assert!(!number.contains("rift_dup("), "{number}");
}

/// Each way to reach a function other than a plain call, and a caller that keeps the value.
#[test]
fn a_function_in_parts_makes_its_value_for_a_task_a_function_value_and_a_list() {
    if !has_cc() {
        return;
    }
    let code = check(
        "returned_parts_ways",
        r#"
type Node = union { None0, Leaf(I64), Both(Node, Node) }

function half(n: I64) -> Result<Text, Text> {
  var t = ""
  for i in list_range(0, n) { if i % 2 == 0 { t = t + text_of_int(i) } }
  if text_length(t) > 6 { return Err("long " + t) }
  for i in list_range(0, 3) { t = t + "," }
  return Ok(t)
}

function twice(n: I64) -> Result<Text, Text> {
  const a = half(n)?
  const b = half(n + 1)?
  return Ok(a + b)
}

/// Calls itself, and returns what the call returned.
function down(n: I64, t: Text) -> Option<Text> {
  if n == 0 { return Some(t + "!") }
  if n % 5 == 4 { return None }
  return down(n - 1, t + text_of_int(n))
}

function tree(n: I64) -> Node {
  if n == 0 { return Node.None0 }
  if n % 3 == 1 { return Node.Leaf(n) }
  return Node.Both(tree(n - 1), tree(n / 2))
}

function leaves(t: Node) -> I64 {
  return match t { Node.Leaf(n) => n Node.Both(a, b) => leaves(a) + leaves(b) Node.None0 => 0 }
}

function show(r: Result<Text, Text>) -> Text {
  return match r { Ok(t) => "ok " + t Err(e) => "err " + e }
}

function apply(f: fn(I64) -> Result<Text, Text>, n: I64) -> Result<Text, Text> {
  return f(n)
}

function round() -> Unit effects { io } {
  var kept: List<Result<Text, Text>> = []
  for n in list_range(0, 20) {
    print(show(twice(n)))
    match half(n) { Ok(t) => { print(t) } Err(_) => { print("-") } }
    kept = list_push(kept, half(n))
    print(show(apply(half, n)))
    const task = spawn half(n)
    print(show(wait(task)))
    print(match down(n, "d") { Some(t) => t None => "none" })
    print(text_of_int(leaves(tree(n))))
    if kept[n] == half(n) && half(n) != half(n + 40) { print("same") }
  }
  print(text_of_int(list_length(kept)))
}
"#,
    );
    // `half`, `twice` and `down`. Every caller of `tree` needs the value itself: `leaves`
    // reads a tree, whose parts are on the heap, and `tree` stores one.
    assert_eq!(in_parts(&code), 3, "{code}");
}

/// Reads of one part twice, updates of a record in parts, and a value that a list still
/// holds when a function returns it.
#[test]
fn a_part_that_something_else_holds_or_reads_again_keeps_its_reference() {
    if !has_cc() {
        return;
    }
    let code = check(
        "returned_parts_shared",
        r#"
type Pair = record { name: Text, xs: List<I64>, n: I64 }

function made(n: I64) -> Pair {
  var p = Pair { name: "p" + text_of_int(n), xs: [n], n: n }
  for i in list_range(0, n) {
    if i % 3 == 0 { p = Pair { ..p, name: p.name + "." } }
    if i % 3 == 1 { p = Pair { ..p, name: "q" + text_of_int(i), xs: list_push(p.xs, i) } }
    if i % 3 == 2 { p = Pair { ..p, n: p.n + i } }
  }
  return p
}

/// The two names are one field, and the list takes both.
function names(n: I64) -> List<Text> {
  const p = made(n)
  const a = p.name
  const b = p.name
  return [a, b]
}

/// The first argument is lent and the second is given away.
function lent(n: I64) -> List<Text> {
  const p = made(n)
  const all = list_push(text_split(p.name, "."), p.name)
  return if text_length(p.name) > 1 { list_push(all, p.name) } else { all }
}

/// The list with the name is given up before the slice reads the name.
function sliced(n: I64) -> Text {
  const p = made(n)
  return text_slice(p.name, 0, list_length([p.name, "x"]))
}

/// `held` keeps the value that this returns.
function held(all: List<Option<Text>>, n: I64) -> Option<Text> {
  var t = "t"
  for i in list_range(0, n) { t = t + text_of_int(i) }
  if n % 2 == 0 { return Some(t) }
  for i in list_range(0, n) { if i > 3 { return None } }
  return all[n % 3]
}

function round() -> Unit effects { io } {
  const all = [Some("a" + text_of_int(1)), None, Some("b" + text_of_int(2))]
  for n in list_range(0, 12) {
    const p = made(n)
    print(p.name + text_of_int(list_length(p.xs)) + " " + text_of_int(p.n))
    print(sliced(n) + text_join(names(n), " ") + text_join(lent(n), " "))
    for i in list_range(0, 3) {
      match held(all, n) { Some(t) => { print(t + t) } None => { print("none") } }
    }
  }
}
"#,
    );
    assert_eq!(in_parts(&code), 2, "{code}");
}

/// The number of values that the code of the C function with `mark` in it lends to a call.
fn lent(code: &str, mark: &str) -> usize {
    let body = code.split("\n}\n").find(|f| f.contains(mark));
    let body = body.unwrap_or_else(|| panic!("no function has {mark}\n{code}"));
    body.matches("RIFT_LENT(_lent").count()
}

/// Values in locals given to functions that only read them, and to ones that keep them.
#[test]
fn a_value_is_lent_from_the_stack_only_to_a_call_that_keeps_no_reference_to_it() {
    if !has_cc() {
        return;
    }
    let code = check(
        "returned_parts_lent",
        r#"
type Shape = union { Empty, Size(I64), Named(Text, List<I64>, I64) }
type Point = record { name: Text, xs: List<I64>, n: I64 }

function shape(n: I64) -> Shape {
  for i in list_range(0, 3) { if n % 4 == i && i == 2 { return Shape.Empty } }
  if n % 4 == 1 { return Shape.Size(n) }
  return Shape.Named("shape " + text_of_int(n) + " with a long name", [n, n + 1], n)
}
function point(n: I64) -> Point {
  var name = "point"
  for i in list_range(0, n) { name = name + text_of_int(i) }
  return Point { name: name, xs: [n], n: n }
}

/// Reads its parameter at each depth, and lends it on.
function deep(s: Shape, p: Point, depth: I64) -> I64 {
  const here = match s {
    Shape.Empty => 1
    Shape.Size(n) => n
    Shape.Named(t, xs, n) => text_length(t) + xs[1] + n
  }
  if depth == 0 { return here + p.n }
  return here + deep(s, p, depth - 1) + list_length(p.xs)
}
/// The part that it returns outlives the call.
function part(s: Shape, p: Point) -> Text {
  for i in list_range(0, 3) { if p.n == i { return p.name } }
  return match s { Shape.Named(t, _, _) => t _ => p.name }
}
/// Gives a part to a task.
function told(p: Point) -> I64 {
  const task = spawn length(p.name)
  return wait(task)
}
function length(t: Text) -> I64 { return text_length(t) }
function same(a: Point, b: Point) -> Bool {
  for i in list_range(0, 2) { if a.n + i == b.n + 1 && i == 0 { return false } }
  return a == b && a.name == b.name
}

/// Gives its parameter to a built-in, so its caller makes a value on the heap.
function found(all: List<Point>, p: Point) -> Bool {
  for i in list_range(0, 2) { if p.n == i + 100 { return false } }
  return list_contains(all, p)
}
/// Gives its parameter to a function that gives it to a built-in.
function also_found(all: List<Point>, p: Point) -> Bool {
  for i in list_range(0, 2) { if p.n == i + 200 { return false } }
  return found(all, p)
}
/// Only reads the first, and gives the second to a built-in.
function both(a: Point, all: List<Point>, b: Point) -> Bool {
  for i in list_range(0, 2) { if a.n == i + 300 { return false } }
  return list_contains(all, b)
}
function whole(p: Point) -> Text {
  for i in list_range(0, 2) { if p.n == i { return "low" + p.name } }
  return p.name
}

function reads(n: I64) -> Unit effects { io } {
  const s = shape(n)
  const p = point(n)
  print("reads " + text_of_int(deep(s, p, 3)) + part(s, p))
  print(text_of_int(told(p)))
  if same(p, p) { print("same") }
  if s == shape(n) && p != point(n + 1) { print("equal") }
}

function heap(all: List<Point>, n: I64) -> Unit effects { io } {
  const p = point(n)
  if also_found(all, p) { print("heap") }
  const q = point(n + 1)
  if both(q, all, q) { print("both") }
  const r = point(n + 2)
  const task = spawn whole(r)
  print(wait(task))
}

/// Keeps the name before the call that reads it again.
function read_before(n: I64) -> List<Text> {
  const p = point(n)
  return ["read before", p.name, whole(p)]
}

/// Compares a case on the stack with the same case on the heap.
function compared(kept: List<Shape>, n: I64) -> Text {
  const s = shape(n)
  return if kept[n] == s { "stack is heap" } else { "different" }
}

function round() -> Unit effects { io } {
  var points: List<Point> = []
  var shapes: List<Shape> = []
  for n in list_range(0, 12) {
    reads(n)
    print(text_join(read_before(n), " "))
    heap(points, n)
    if n % 3 == 0 { points = list_push(points, point(n)) }
    shapes = list_push(shapes, shape(n))
    print(compared(shapes, n))
  }
  for s in shapes { print(text_of_int(deep(s, point(1), 1))) }
}
"#,
    );
    // Both arguments of `deep`, `part` and `same`, the one of `told`, and both operands of
    // `==` and `!=`.
    assert_eq!(lent(&code, "\"reads \""), 11, "{code}");
    assert_eq!(lent(&code, "\"read before\""), 1, "{code}");
    assert_eq!(lent(&code, "\"heap\""), 0, "{code}");
    assert_eq!(lent(&code, "\"stack is heap\""), 1, "{code}");
}
