//! Machine code reads a shared value without adding a reference in three places
//! (`tir::shared` and `specialize::lend_elements`): a call of a function value that
//! something else holds, a `match` on `map_get`, and a callback of `list_map`,
//! `list_filter`, `list_fold`, `list_any`, `list_all`, or `list_find`. These tests run
//! programs that read, keep, and change such values, in the `off`, `tir`, and `typed`
//! modes at every step limit, and count live allocations; stop inside a callback and
//! inside a function value; change the map between a `map_get` and its `match`; change a
//! captured value in place; read one value from many tasks; and run generated programs.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::{Rng, SEED};
use rift::store::Workspace;
use rift::vm::{self, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Runs `main` of `ws` in the three modes with `max_steps`, checks that the runs agree and
/// that a second run in each leaves no allocation behind, and returns the outcome.
fn agree_and_keep_nothing(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let run = |mode| run_entry(ws, main, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in MODES {
        assert_eq!(off, run(mode), "{mode:?} at {max_steps:?}: {what}");
        let before = counting::live();
        drop(run(mode));
        assert_eq!(
            counting::live(),
            before,
            "{mode:?} at {max_steps:?} leaks: {what}"
        );
    }
    off
}

/// Runs `main` whole and at every step limit, or at each `stride`th of a long run.
fn agree_at_every_limit(ws: &Workspace, stride: usize, what: &str) -> Outcome {
    let whole = agree_and_keep_nothing(ws, None, what);
    for limit in (1..=whole.steps).step_by(stride) {
        agree_and_keep_nothing(ws, Some(limit), what);
    }
    whole
}

const TYPES: &str = r#"module t

type Row = record {
  n: I64
  name: Text
}

type Doc = record {
  rows: List<Row>
  table: Map<Text, Row>
  f: fn(I64) -> I64
  g: fn(Row) -> Row
  fs: List<fn(Row) -> I64>
}

function row(n: I64) -> Row {
  return Row { n: n, name: "row " + text_of_int(n) }
}

function number(r: Row) -> I64 {
  return r.n
}

function size(r: Row) -> I64 {
  return r.n + text_length(r.name)
}

function renamed(r: Row) -> Row {
  return Row { ..r, name: r.name + "'" }
}

function same(r: Row) -> Row {
  return r
}

function big(r: Row) -> Bool {
  return r.n > 1
}

function add(a: I64, r: Row) -> I64 {
  return a + r.n
}

function longer(a: Row, r: Row) -> Row {
  return if text_length(a.name) > text_length(r.name) { a } else { r }
}

function sum(rows: List<Row>) -> I64 {
  return list_fold<Row, I64>(rows, 0, add)
}

function document() -> Doc {
  var rows: List<Row> = []
  var table = map_empty<Text, Row>()
  for i in list_range(0, 3) {
    rows = list_push<Row>(rows, row(i * 5))
    table = map_set<Text, Row>(table, "k" + text_of_int(i), row(i))
  }
  const held = row(7)
  const kept = [row(8)]
  return Doc {
    rows: rows
    table: table
    f: fn(x: I64) -> I64 { return x + held.n + text_length(held.name) }
    g: fn(r: Row) -> Row { return list_push<Row>(kept, r)[r.n % 2] }
    fs: [number, size, fn(r: Row) -> I64 { return r.n * held.n }]
  }
}
"#;

fn with_types(rest: &str) -> Workspace {
    workspace(&[("t.rift", &format!("{TYPES}{rest}"))])
}

#[test]
fn list_callbacks_that_read_keep_and_make_elements_agree_at_every_step_limit_and_leak_nothing() {
    let ws = with_types(
        r#"
function work(d: Doc) -> Text {
  const rows = d.rows
  const extra = row(4)
  const numbers = list_map<Row, I64>(rows, fn(r: Row) -> I64 { return r.n + extra.n })
  const names = list_map<Row, Text>(rows, fn(r: Row) -> Text { return r.name })
  const others = list_map<Row, Row>(rows, fn(r: Row) -> Row { return Row { ..r, n: r.n + 1 } })
  const alike = list_map<Row, Row>(rows, same)
  const made = list_map<I64, Row>(numbers, row)
  const pairs = list_map<Row, List<Row>>(rows, fn(r: Row) -> List<Row> { return [r, extra, r] })
  const kept = list_filter<Row>(rows, fn(r: Row) -> Bool { return r.n > extra.n })
  const long = list_filter<Text>(names, fn(t: Text) -> Bool { return text_length(t) > 5 })
  const first = list_find<Row>(rows, big)
  const none = list_find<Row>(rows, fn(r: Row) -> Bool { return r.name == extra.name })
  const any = list_any<Row>(rows, big)
  const all = list_all<Row>(rows, big)
  const total = list_fold<Row, I64>(others, 0, add) + sum(alike) + sum(made) + sum(kept)
  const text = list_fold<Row, Text>(rows, "", fn(a: Text, r: Row) -> Text { return a + r.name })
  const last = list_fold<Row, Row>(rows, extra, longer)
  const all_rows = list_fold<Row, List<Row>>(rows, [], fn(a: List<Row>, r: Row) -> List<Row> {
    return list_push<Row>(a, r)
  })
  const found = match first {
    Some(r) => r.name
    None => "no"
  }
  return text_join([
    text_of_int(total + list_length<Row>(pairs[1]) + list_length<Text>(long) + sum(all_rows))
    text
    last.name
    found
    if any && !all && none == None { "ok" } else { "bad" }
  ], ",")
}

function main() -> Unit
effects { io }
{
  const d = document()
  print(work(d))
  print(work(d))
  print(text_of_int(sum(d.rows)))
}
"#,
    );
    let whole = agree_at_every_limit(&ws, 1, "lists");
    assert!(whole.result.is_ok(), "{whole:?}");
    assert!(
        whole.output.contains("row 0row 5row 10,row 10,row 5,ok"),
        "{whole:?}"
    );
    assert!(whole.output.ends_with("\n15\n"), "{whole:?}");
}

#[test]
fn function_values_that_are_held_lent_and_taken_agree_at_every_step_limit_and_leak_nothing() {
    let ws = with_types(
        r#"
type Op = union {
  Use(fn(I64) -> I64)
  Skip
}

function twice(f: fn(Row) -> Row, r: Row) -> Row {
  return f(f(r))
}

function chosen(o: Op, n: I64) -> I64 {
  return match o {
    Op.Use(f) => f(n) + f(n + 1)
    Op.Skip => 0
  }
}

function many(a: I64, b: Text) -> fn(I64, F64, Bool, Text) -> Text {
  const r = row(a)
  const x = 1.5
  const y = a > 1
  return fn(i: I64, f: F64, c: Bool, t: Text) -> Text {
    return text_of_int(a + i + r.n) + text_of_f64(x + f) + b + t + (if y == c { "same" } else { "not" })
  }
}

function main() -> Unit
effects { io }
{
  const d = document()
  var total = 0
  var f = d.f
  for i in list_range(0, 3) {
    const h = d.fs[i]
    total = total + d.f(i) + f(i) + h(d.rows[i]) + h(d.rows[0])
    const r = d.g(row(i))
    total = total + twice(d.g, r).n + twice(renamed, r).n
    if i == 1 {
      const now = total
      f = fn(x: I64) -> I64 { return x + now }
    }
    const g = many(i, r.name)
    print(g(i, 0.25, true, "a") + g(i, 0.5, false, r.name))
    total = total + chosen(Op.Use(f), i) + chosen(Op.Use(d.f), i) + chosen(Op.Skip, i)
  }
  const measure: fn(Text) -> I64 = text_length
  const measures = [measure, text_length]
  const second = measures[1]
  total = total + measure("abc") + second("de") + second("f")
  print(text_of_int(total))
}
"#,
    );
    let whole = agree_at_every_limit(&ws, 1, "function values");
    assert!(whole.result.is_ok(), "{whole:?}");
}

#[test]
fn a_map_that_changes_between_a_lookup_and_its_match_keeps_the_value_that_was_found() {
    let ws = with_types(
        r#"
function get(t: Map<Text, Row>, k: Text) -> I64 {
  match map_get<Text, Row>(t, k) {
    Some(r) => { return size(r) }
    None => { return -1 }
  }
}

function changed(k: Text) -> Text {
  var t = map_set<Text, Row>(map_empty<Text, Row>(), "a", row(1))
  const before = map_get<Text, Row>(t, k)
  t = map_set<Text, Row>(t, "a", row(2))
  t = map_set<Text, Row>(t, "b", row(3))
  const old = match before {
    Some(r) => r.name
    None => "none"
  }
  return old + "," + text_of_int(get(t, k))
}

function inside(k: Text) -> I64 {
  var t = map_set<Text, Row>(map_empty<Text, Row>(), "a", row(1))
  var total = 0
  for i in list_range(0, 12) {
    match map_get<Text, Row>(t, k) {
      Some(r) => {
        total = total + r.n
        t = map_set<Text, Row>(t, "a", row(total + text_length(r.name)))
        t = map_set<Text, Row>(t, "k" + text_of_int(i), r)
        total = total + r.n
      }
      None => {
        t = map_remove<Text, Row>(t, "a")
        t = map_set<Text, Row>(t, k, row(i))
      }
    }
  }
  return total + get(t, "a") + get(t, "k3")
}

function updated(k: Text) -> Text {
  var t = map_set<Text, Row>(map_empty<Text, Row>(), "a", row(4))
  const before = map_get<Text, Row>(t, k)
  t = map_update<Text, Row>(t, k, row(0), fn(old: Row) -> Row {
    const name = match before {
      Some(r) => r.name
      None => "new"
    }
    return Row { n: 5, name: name + "+" }
  })
  return match map_get<Text, Row>(t, k) {
    Some(r) => r.name + text_of_int(r.n)
    None => "lost"
  }
}

function alone(k: Text) -> I64 {
  return match map_get<Text, Row>(map_set<Text, Row>(map_empty<Text, Row>(), "a", row(9)), k) {
    Some(r) => r.n
    None => 0
  }
}

function deep(t: Map<Text, Map<Text, List<Row>>>, a: Text, b: Text) -> I64 {
  match map_get<Text, Map<Text, List<Row>>>(t, a) {
    Some(m) => {
      match map_get<Text, List<Row>>(m, b) {
        Some(rows) => { return rows[0].n + sum(rows) }
        None => { return -1 }
      }
    }
    None => { return -2 }
  }
}

function main() -> Unit
effects { io }
{
  const d = document()
  for k in ["a", "b", "k1", "k2", ""] {
    print(text_of_int(get(d.table, k)) + ":" + changed(k) + ":" + updated(k) + ":" + text_of_int(inside(k)) + ":" + text_of_int(alone(k)))
  }
  const m = map_set<Text, List<Row>>(map_empty<Text, List<Row>>(), "y", d.rows)
  const t = map_set<Text, Map<Text, List<Row>>>(map_empty<Text, Map<Text, List<Row>>>(), "x", m)
  print(text_of_int(deep(t, "x", "y")) + text_of_int(deep(t, "x", "z")) + text_of_int(deep(t, "w", "y")))
}
"#,
    );
    let whole = agree_at_every_limit(&ws, 7, "maps");
    assert!(whole.result.is_ok(), "{whole:?}");
    assert!(whole.output.starts_with("-1:row 1,7:row 4+5:"), "{whole:?}");
    assert!(whole.output.ends_with("\n15-1-2\n"), "{whole:?}");
}

#[test]
fn an_error_inside_a_callback_or_a_function_value_has_the_same_frames_and_leaks_nothing() {
    let cases = [
        (
            "list_map<Row, I64>(d.rows, fn(r: Row) -> I64 { return 10 / (r.n - 5) })[0]",
            0,
        ),
        ("list_map<Row, I64>(d.rows, breaks)[0]", 1),
        (
            "list_fold<Row, I64>(d.rows, 0, fn(a: I64, r: Row) -> I64 { return a + breaks(r) })",
            1,
        ),
        (
            "list_length<Row>(list_filter<Row>(d.rows, fn(r: Row) -> Bool { return breaks(r) > 0 }))",
            1,
        ),
        (
            "call(fn(r: Row) -> I64 { return breaks(r) + held.n }, d.rows[1])",
            1,
        ),
        ("call(breaks, d.rows[1])", 1),
        ("held_call(d, 5)", 1),
        ("text_length(cut(d.rows[0].name, text_slice))", 0),
    ];
    for (call, inside) in cases {
        let ws = with_types(&format!(
            r#"
type Held = record {{ f: fn(Row) -> I64 }}

function breaks(r: Row) -> I64 {{
  return 10 / (r.n - 5)
}}

function call(f: fn(Row) -> I64, r: Row) -> I64 {{
  return f(r) + f(r)
}}

function held_call(d: Doc, n: I64) -> I64 {{
  const h = Held {{ f: breaks }}
  return h.f(d.rows[0]) + h.f(row(n))
}}

function cut(t: Text, f: fn(Text, I64, I64) -> Text) -> Text {{
  return f(t, 0, 2) + f(t, 0, 100)
}}

function main() -> Unit
effects {{ io }}
{{
  const d = document()
  const held = row(6)
  print(held.name)
  print(text_of_int({call}))
}}
"#
        ));
        let o = agree_at_every_limit(&ws, 3, call);
        assert!(o.result.is_err(), "{call}: {o:?}");
        let names = frame_names(&o);
        assert_eq!(
            names.last().map(|n| &n[..]),
            Some("t.main"),
            "{call}: {names:?}"
        );
        assert_eq!(
            usize::from(names[0] == "t.breaks"),
            inside,
            "{call}: {names:?}"
        );
    }
}

#[test]
fn recursion_through_a_lent_function_value_stops_at_the_same_depth() {
    let ws = with_types(
        r#"
type Node = record { visit: fn(Holder, I64) -> I64 }
type Holder = record { node: Node, label: Text }

function down(h: Holder, n: I64) -> I64 {
  if n == 0 {
    return text_length(h.label)
  }
  return h.node.visit(h, n - 1) + 1
}

function main() -> Unit
effects { io }
{
  const h = Holder { node: Node { visit: down }, label: "end" }
  print(text_of_int(h.node.visit(h, 1000)))
  print(text_of_int(h.node.visit(h, 200000)))
}
"#,
    );
    let o = agree_and_keep_nothing(&ws, None, "depth");
    assert_eq!(o.output, "1003\n");
    let message = &o.result.as_ref().unwrap_err().message;
    assert!(message.contains("nested"), "{message}");
}

#[test]
fn a_captured_list_that_nothing_else_holds_still_changes_in_place() {
    let ws = with_types(
        r#"
function apply(f: fn(I64) -> List<I64>) -> List<I64> {
  return f(1)
}

function main() -> Unit
effects { io }
{
  var xs = list_range(0, 1000000)
  for i in list_range(0, 10) {
    const held = xs
    xs = []
    xs = apply(fn(x: I64) -> List<I64> { return list_set<I64>(held, x, x + 1) })
  }
  print(text_of_int(xs[1] + list_length<I64>(xs)))
}
"#,
    );
    let main = vm::find_entry(&ws, None).unwrap();
    let bytes = MODES.map(|mode| {
        let (o, bytes) = counting::allocated_by(|| run_entry(&ws, main, Vec::new(), mode, None).0);
        assert_eq!(o.output, "1000002\n", "{mode:?}");
        bytes
    });
    assert!(
        bytes[2] <= bytes[0] + 1_000_000,
        "the typed mode copies a list that `off` changes in place: {bytes:?}"
    );
}

#[test]
fn many_tasks_read_one_document_at_once_and_agree_with_one_thread() {
    let ws = with_types(
        r#"
function work(d: Doc, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const h = d.fs[i % 3]
    total = total + d.f(i) + h(d.rows[i % 3]) + d.g(d.rows[0]).n
    total = total + list_map<Row, I64>(d.rows, size)[i % 3] + sum(d.rows)
    const m = i % 9
    total = total + list_length<Row>(list_filter<Row>(d.rows, fn(r: Row) -> Bool { return r.n > m }))
    match map_get<Text, Row>(d.table, "k" + text_of_int(i % 4)) {
      Some(r) => { total = total + size(r) }
      None => { total = total - 1 }
    }
    i = i + 1
  }
  return total
}

function main() -> Unit
effects { io }
{
  const d = document()
  var tasks: List<Task<I64>> = []
  for i in list_range(0, 16) {
    tasks = list_push<Task<I64>>(tasks, spawn work(d, 300 + i))
  }
  var total = 0
  for t in tasks {
    total = total + wait<I64>(t)
  }
  print(text_of_int(total))
}
"#,
    );
    let main = vm::find_entry(&ws, None).unwrap();
    common::bounded("the tasks that read one document", || {
        let one = agree_and_keep_nothing(&ws, None, "tasks");
        assert!(one.result.is_ok(), "{one:?}");
        for mode in MODES {
            agree_on_threads(&ws, main, mode, None, &one, "tasks");
        }
    });
}

#[test]
fn a_borrowed_nan_is_the_value_its_holder_has() {
    let ws = with_types(
        r#"
function one<T>(x: T) -> I64 {
  return 1
}

function found<T>(m: Map<Text, T>, k: Text) -> I64 {
  match map_get<Text, T>(m, k) {
    Some(v) => { return one<T>(v) + one<T>(v) }
    None => { return 0 }
  }
}

function main() -> Unit
effects { io }
{
  const nan = 0.0 / 0.0
  print(text_of_int(found<F64>(map_set<Text, F64>(map_empty<Text, F64>(), "a", nan), "a")))
  print(text_of_int(list_length<I64>(list_map<F64, I64>([nan, 1.0], fn(x: F64) -> I64 { return one<F64>(x) }))))
}
"#,
    );
    let o = agree_and_keep_nothing(&ws, None, "nan");
    assert!(o.result.is_ok(), "{o:?}");
}

#[test]
fn an_edit_that_makes_a_named_callback_keep_its_element_rebuilds_the_loops_that_call_it() {
    let mut ws = with_types(
        r#"
function part(r: Row) -> I64 {
  return r.n
}

function weigh(r: Row) -> I64 {
  return part(r) + 1
}

function main() -> Unit
effects { io }
{
  const d = document()
  const f = weigh
  print(text_of_int(list_map<Row, I64>(d.rows, weigh)[2] + f(d.rows[1]) + f(d.rows[1])))
}
"#,
    );
    // `weigh` borrows its parameter while `part` does, so an edit of `part` changes what
    // the loop in `main` passes.
    let part = ws.lookup("t", "part").unwrap();
    let reads = ws.def_text(part).to_string();
    let keeps = reads.replace("return r.n", "return list_length<Row>([r, r]) + r.n");
    for (text, output) in [
        (reads.clone(), "23\n"),
        (keeps.clone(), "29\n"),
        (reads, "23\n"),
        (keeps, "29\n"),
    ] {
        ws.replace_def(part, text);
        assert!(ws.errors().is_empty(), "{:#?}", ws.errors());
        assert_eq!(agree_and_keep_nothing(&ws, None, "edit").output, output);
    }
}

/// Statements over `d` (a `Doc` nothing changes), `rows`, `table`, `f`, `r`, and `total`.
/// Each reads one through a callback, a function value, or a `match`, or changes it, in an
/// order the generator picks, so a value is held, shared, and last used in every place.
struct Gen {
    rng: Rng,
    names: u32,
}

impl Gen {
    fn name(&mut self) -> String {
        self.names += 1;
        format!("v{}", self.names)
    }

    fn row(&mut self) -> String {
        self.rng
            .pick(&[
                "r",
                "rows[0]",
                "d.rows[1]",
                "row(total % 7)",
                "d.g(r)",
                "renamed(r)",
            ])
            .into()
    }

    fn rows(&mut self) -> &'static str {
        ["rows", "d.rows", "[r, r]", "list_push<Row>(rows, r)"][self.rng.below(4) as usize]
    }

    fn table(&mut self) -> &'static str {
        ["table", "d.table", "map_set<Text, Row>(table, \"k1\", r)"][self.rng.below(3) as usize]
    }

    fn key(&mut self) -> &'static str {
        [
            "\"k0\"",
            "\"k1\"",
            "r.name",
            "\"k\" + text_of_int(total % 4)",
        ][self.rng.below(4) as usize]
    }

    fn callee(&mut self) -> &'static str {
        ["f", "d.f", "fs[0]", "fs[list_length<Row>(rows) % 2]"][self.rng.below(4) as usize]
    }

    fn statement(&mut self, depth: u32) -> String {
        let (a, b) = (self.name(), self.name());
        let (row, rows, table) = (self.row(), self.rows(), self.table());
        let (key, callee) = (self.key(), self.callee());
        let block = |g: &mut Gen| {
            let n = 1 + g.rng.below(3);
            (0..n).map(|_| g.statement(depth + 1)).collect::<String>()
        };
        match self.rng.below(if depth < 2 { 19 } else { 16 }) {
            0 => format!("const {a} = {callee}\ntotal = (total + {a}(total % 100)) % 100000\n"),
            1 => format!("const {a} = {callee}\ntotal = (total + {a}(1) + {a}(2)) % 100000\n"),
            2 => format!(
                "const {a} = {row}\nf = fn(x: I64) -> I64 {{ return x + {a}.n + text_length({a}.name) }}\n"
            ),
            3 => format!("fs = [f, {callee}]\n"),
            4 => format!(
                "const {a} = {row}\nrows = list_map<Row, Row>({rows}, fn(q: Row) -> Row {{ return Row {{ ..q, n: (q.n + {a}.n) % 100 }} }})\n"
            ),
            5 => format!(
                "const {a} = r\nrows = list_filter<Row>({rows}, fn(q: Row) -> Bool {{ return q.n != {a}.n }})\nrows = list_push<Row>(rows, {row})\n"
            ),
            6 => format!("r = list_fold<Row, Row>({rows}, {row}, longer)\n"),
            7 => format!(
                "total = (total + sum({rows}) + list_map<Row, I64>({rows}, size)[0]) % 100000\n"
            ),
            8 => format!(
                "match list_find<Row>({rows}, big) {{\nSome({b}) => {{ r = {b} }}\nNone => {{ total = total + 1 }}\n}}\n"
            ),
            9 => format!(
                "match map_get<Text, Row>({table}, {key}) {{\nSome({b}) => {{ total = (total + {b}.n + text_length({b}.name)) % 100000 }}\nNone => {{ total = total + 2 }}\n}}\n"
            ),
            10 => format!(
                "match map_get<Text, Row>(table, {key}) {{\nSome({b}) => {{\ntable = map_set<Text, Row>(table, {key}, {row})\ntotal = (total + {b}.n + text_length({b}.name)) % 100000\n}}\nNone => {{ table = map_set<Text, Row>(table, {key}, {row}) }}\n}}\n"
            ),
            11 => format!(
                "const {a} = map_get<Text, Row>(table, {key})\ntable = map_set<Text, Row>(table, {key}, {row})\nconst {b} = match {a} {{ Some({a}q) => size({a}q)  None => 3 }}\ntotal = (total + {b}) % 100000\n"
            ),
            12 => format!("r = {row}\n"),
            13 => format!("rows = list_set<Row>(rows, 0, {row})\n"),
            14 => format!("const {a} = [f, d.f]\nf = {a}[total % 2]\n"),
            15 => format!(
                "const {a} = {callee}\ntotal = (total + (if list_any<Row>({rows}, fn(q: Row) -> Bool {{ return {a}(q.n) > 50 }}) {{ 1 }} else {{ 0 }})) % 100000\n"
            ),
            16 => format!(
                "for {a} in list_range(0, {}) {{\n{}}}\n",
                self.rng.below(4),
                block(self)
            ),
            17 => format!(
                "if total % 2 == 0 {{\n{}}} else {{\n{}}}\n",
                block(self),
                block(self)
            ),
            _ => format!(
                "match map_get<Text, Row>({table}, {key}) {{\nSome({b}) => {{\n{}total = (total + {b}.n) % 100000\n}}\nNone => {{\n{}}}\n}}\n",
                block(self),
                block(self)
            ),
        }
    }
}

fn generated(rng: Rng) -> (String, Rng) {
    let mut g = Gen { rng, names: 0 };
    let n = 3 + g.rng.below(7);
    let body: String = (0..n).map(|_| g.statement(0)).collect();
    let src = format!(
        r#"{TYPES}
function main() -> Unit
effects {{ io }}
{{
const d = document()
var rows = [row(1), row(2)]
var table = d.table
var r = row(3)
var f = d.f
var fs = [f, f]
var total = 0
{body}print(text_of_int(total) + r.name + text_of_int(sum(rows) + sum(map_values<Text, Row>(table)) + f(1) + d.f(2)))
}}
"#
    );
    (src, g.rng)
}

#[test]
fn generated_programs_that_read_and_change_shared_values_agree_and_leak_nothing() {
    let mut rng = Rng(SEED ^ 0x5ead);
    let (mut normal, mut stopped) = (0, 0);
    for n in 0..1500 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let what = format!("program {n}:\n{src}");
        let whole = agree_and_keep_nothing(&ws, Some(20000), &what);
        match &whole.result {
            Ok(_) => normal += 1,
            Err(_) => stopped += 1,
        }
        let limit = 1 + rng.below(whole.steps);
        agree_and_keep_nothing(&ws, Some(limit), &what);
    }
    println!("ended normally: {normal}, stopped: {stopped}");
    assert!(normal >= 1200, "{normal} {stopped}");
}
