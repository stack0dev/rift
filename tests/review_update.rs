//! `list_update` and `map_update`: they change one element without copying it. The meaning
//! tests compare with the definitions `list_set(items, i, f(items[i]))` and
//! `map_set(m, k, f(map_get_or(m, k, d)))`. The speed tests count the bytes a run
//! allocates, which a copy on every pass makes grow.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits};

/// Where a run stopped: the message and each frame's function, line, and column.
#[derive(Debug, PartialEq)]
struct Failure {
    message: String,
    frames: Vec<(String, u32, u32)>,
}

/// What a program printed and how it ended.
#[derive(Debug, PartialEq)]
struct Outcome {
    output: String,
    failure: Option<Failure>,
}

/// Builds `src` (module `t`) and runs `t.main`. `fast` picks the compilation mode: the
/// take and put instructions, or the plain form.
fn run_in_mode(src: &str, fast: bool) -> Outcome {
    let mut ws = build(&[("t.rift", src)]);
    ws.compile_options.update_ops = fast;
    run_workspace(&ws)
}

fn run_workspace(ws: &Workspace) -> Outcome {
    let errors: Vec<_> = diags_of(ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let entry = ws.lookup("t", "main").expect("test programs define t.main");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let result = vm::run(ws, entry, Vec::new(), &mut host, Limits::default());
    drop(host);
    let failure = result.err().map(|trap| Failure {
        message: trap.message,
        frames: trap
            .frames
            .iter()
            .map(|(id, span)| {
                let at = ws.locate_span(*id, *span).expect("frame has a location");
                (ws.qualified_name(*id), at.line, at.col)
            })
            .collect(),
    });
    Outcome {
        output: String::from_utf8(out).unwrap(),
        failure,
    }
}

fn run(src: &str) -> Outcome {
    run_in_mode(src, true)
}

/// The output of a program that must finish.
fn output(src: &str) -> String {
    let o = run(src);
    assert_eq!(o.failure, None, "the program stopped");
    o.output
}

/// Runs the program and checks that it stopped with `message` after printing `printed`.
fn stops(src: &str, printed: &str, message: &str) -> Failure {
    let o = run(src);
    let failure = o.failure.expect("the program should stop");
    assert_eq!(failure.message, message);
    assert_eq!(o.output, printed);
    failure
}

/// The line number and the column of the first `needle` in `src`, both from 1.
fn position(src: &str, needle: &str) -> (u32, u32) {
    for (i, line) in src.lines().enumerate() {
        if let Some(col) = line.find(needle) {
            return (i as u32 + 1, col as u32 + 1);
        }
    }
    panic!("`{needle}` is not in the program");
}

const SHOW: &str = "function show(xs: List<I64>) -> Text {
  return text_join(list_map<I64, Text>(xs, text_of_int), \",\")
}

function show_map(m: Map<Text, I64>) -> Text {
  var parts: List<Text> = []
  for key in map_keys<Text, I64>(m) {
    parts = list_push<Text>(parts, key + \"=\" + text_of_int(map_get_or<Text, I64>(m, key, 0)))
  }
  return text_join(parts, \",\")
}

function boom(x: I64) -> I64 {
  const zero = 0
  return x / zero
}

";

const PERSON: &str = "type Person = record {
  name: Text
  tags: List<I64>
}

";

/// A program with the shared helpers, the extra definitions, and a `main` with this body.
fn program(extra: &str, body: &str) -> String {
    format!(
        "module t\n\n{SHOW}{PERSON}{extra}function main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n"
    )
}

// Programs for tests 1 to 10. Test 12 runs all of them in both modes.

fn ints_program() -> String {
    program(
        "",
        r#"  const items = [10, 20, 30]
  const inc = fn(x: I64) -> I64 { return x + 1 }
  print(show(list_update<I64>(items, 0, inc)))
  print(show(list_update<I64>(items, 1, inc)))
  print(show(list_update<I64>(items, 2, inc)))
  print(show(list_update<I64>(items, 1, fn(y: I64) -> I64 { return y * 5 })))
  print(show(items))"#,
    )
}

fn alias_of_list_program() -> String {
    program(
        "",
        r#"  var items = [1, 2, 3]
  const before = items
  items = list_update<I64>(items, 1, fn(x: I64) -> I64 { return x * 10 })
  print(show(before))
  print(show(items))"#,
    )
}

fn alias_of_element_program() -> String {
    program(
        "",
        r#"  var people = [Person { name: "a", tags: [1] }, Person { name: "b", tags: [2] }]
  const old = people[0]
  people = list_update<Person>(people, 0, fn(p: Person) -> Person {
    return Person { ..p, tags: list_push<I64>(p.tags, 9) }
  })
  print(show(old.tags))
  print(show(people[0].tags))
  print(show(people[1].tags))"#,
    )
}

fn identity_and_new_value_program() -> String {
    program(
        "",
        r#"  const items = [1, 2, 3]
  print(show(list_update<I64>(items, 1, fn(a: I64) -> I64 { return a })))
  print(show(list_update<I64>(items, 1, fn(b: I64) -> I64 { return 99 })))"#,
    )
}

const TRACED: &str = "function traced(x: I64) -> I64
effects { io }
{
  print(\"called\")
  return x
}

";

fn index_below_program() -> String {
    program(
        TRACED,
        r#"  print("start")
  const r = list_update<I64>([1, 2, 3], -1, traced)
  print(show(r))"#,
    )
}

fn index_at_length_program() -> String {
    program(
        TRACED,
        r#"  print("start")
  const r = list_update<I64>([1, 2, 3], 3, traced)
  print(show(r))"#,
    )
}

fn function_stops_program() -> String {
    program(
        "",
        r#"  print("start")
  const r = list_update<I64>([1, 2], 0, boom)
  print(show(r))"#,
    )
}

fn nested_program() -> String {
    program(
        "",
        r#"  const grid = [[1, 2], [3, 4]]
  const out = list_update<List<I64>>(grid, 1, fn(row: List<I64>) -> List<I64> {
    return list_update<I64>(row, 0, fn(c: I64) -> I64 { return c + 100 })
  })
  print(show(out[0]))
  print(show(out[1]))
  print(show(grid[1]))"#,
    )
}

const HOLDER: &str = "type Holder = record {
  items: List<I64>
  count: I64
}

";

fn record_field_program() -> String {
    program(
        HOLDER,
        r#"  var h = Holder { items: [1, 2], count: 0 }
  const old = h
  h = Holder { ..h, items: list_update<I64>(h.items, 0, fn(x: I64) -> I64 { return x + 1 }) }
  print(show(old.items))
  print(show(h.items))"#,
    )
}

fn kinds_of_function_program() -> String {
    program(
        "function double(x: I64) -> I64 {\n  return x * 2\n}\n\n",
        r#"  const items = [1, 2, 3]
  print(show(list_update<I64>(items, 0, double)))
  const triple = fn(a: I64) -> I64 { return a * 3 }
  print(show(list_update<I64>(items, 1, triple)))
  const loud = fn(b: I64) -> I64 effects { io } {
    print("loud")
    return b + 1
  }
  print(show(list_update<I64>(items, 2, loud)))"#,
    )
}

fn map_existing_key_program() -> String {
    program(
        "",
        r#"  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 1)
  m = map_set<Text, I64>(m, "b", 2)
  m = map_set<Text, I64>(m, "c", 3)
  m = map_update<Text, I64>(m, "a", 100, fn(x: I64) -> I64 { return x + 10 })
  print(show_map(m))
  print(text_join(map_keys<Text, I64>(m), ","))"#,
    )
}

fn map_new_key_program() -> String {
    program(
        "",
        r#"  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 1)
  m = map_update<Text, I64>(m, "z", 100, fn(x: I64) -> I64 { return x + 1 })
  m = map_set<Text, I64>(m, "b", 2)
  print(show_map(m))
  print(text_join(map_keys<Text, I64>(m), ","))"#,
    )
}

fn map_alias_program() -> String {
    program(
        "",
        r#"  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 1)
  const before = m
  m = map_update<Text, I64>(m, "a", 0, fn(x: I64) -> I64 { return x + 1 })
  m = map_update<Text, I64>(m, "n", 5, fn(y: I64) -> I64 { return y * 2 })
  print(show_map(before))
  print(show_map(m))"#,
    )
}

fn map_function_stops_program() -> String {
    program(
        "",
        r#"  print("start")
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 1)
  m = map_update<Text, I64>(m, "a", 0, boom)
  print(show_map(m))"#,
    )
}

fn map_in_list_program() -> String {
    program(
        "",
        r#"  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", 1)
  const maps = [m, m]
  const out = list_update<Map<Text, I64>>(maps, 1, fn(inner: Map<Text, I64>) -> Map<Text, I64> {
    return map_update<Text, I64>(inner, "a", 0, fn(x: I64) -> I64 { return x + 41 })
  })
  print(show_map(out[0]))
  print(show_map(out[1]))
  print(show_map(m))"#,
    )
}

fn map_of_lists_program() -> String {
    program(
        "",
        r#"  var m = map_empty<Text, List<I64>>()
  m = map_update<Text, List<I64>>(m, "a", [], fn(l: List<I64>) -> List<I64> { return list_push<I64>(l, 1) })
  m = map_update<Text, List<I64>>(m, "a", [], fn(l2: List<I64>) -> List<I64> { return list_push<I64>(l2, 2) })
  m = map_update<Text, List<I64>>(m, "b", [7], fn(l3: List<I64>) -> List<I64> { return list_push<I64>(l3, 8) })
  print(show(map_get_or<Text, List<I64>>(m, "a", [])))
  print(show(map_get_or<Text, List<I64>>(m, "b", [])))"#,
    )
}

fn all_programs() -> Vec<(&'static str, String)> {
    vec![
        ("ints", ints_program()),
        ("alias of list", alias_of_list_program()),
        ("alias of element", alias_of_element_program()),
        ("identity and new value", identity_and_new_value_program()),
        ("index below", index_below_program()),
        ("index at length", index_at_length_program()),
        ("function stops", function_stops_program()),
        ("nested", nested_program()),
        ("record field", record_field_program()),
        ("kinds of function", kinds_of_function_program()),
        ("map existing key", map_existing_key_program()),
        ("map new key", map_new_key_program()),
        ("map alias", map_alias_program()),
        ("map function stops", map_function_stops_program()),
        ("map in list", map_in_list_program()),
        ("map of lists", map_of_lists_program()),
    ]
}

// Test 1 to 4: the list.

#[test]
fn list_update_changes_the_first_a_middle_and_the_last_element() {
    assert_eq!(
        output(&ints_program()),
        "11,20,30\n10,21,30\n10,20,31\n10,100,30\n10,20,30\n"
    );
}

#[test]
fn an_alias_of_the_list_sees_the_old_list() {
    assert_eq!(output(&alias_of_list_program()), "1,2,3\n1,20,3\n");
}

#[test]
fn an_alias_of_the_element_sees_the_old_element() {
    assert_eq!(output(&alias_of_element_program()), "1\n1,9\n2\n");
}

#[test]
fn the_function_may_return_its_argument_or_a_new_value() {
    assert_eq!(output(&identity_and_new_value_program()), "1,2,3\n1,99,3\n");
}

// Test 5: an index outside the list.

#[test]
fn an_index_below_zero_stops_the_program_before_the_function_runs() {
    let src = index_below_program();
    let failure = stops(&src, "start\n", "index -1 is outside the list (length 3)");
    let (line, col) = position(&src, "list_update<I64>([1, 2, 3], -1");
    assert_eq!(failure.frames, vec![("t.main".to_string(), line, col)]);
}

#[test]
fn an_index_equal_to_the_length_stops_the_program_before_the_function_runs() {
    let src = index_at_length_program();
    stops(&src, "start\n", "index 3 is outside the list (length 3)");
}

// Test 6: the function stops the program.

#[test]
fn the_call_stack_of_a_stopped_function_has_its_frame_and_the_callers() {
    let src = function_stops_program();
    let failure = stops(&src, "start\n", "division by zero");
    let (div_line, div_col) = position(&src, "x / zero");
    let (call_line, call_col) = position(&src, "list_update<I64>([1, 2], 0, boom)");
    assert_eq!(
        failure.frames,
        vec![
            ("t.boom".to_string(), div_line, div_col),
            ("t.main".to_string(), call_line, call_col),
        ]
    );
}

// Test 7 and 8: nesting and record fields.

#[test]
fn list_update_nests_inside_the_function_of_list_update() {
    assert_eq!(output(&nested_program()), "1,2\n103,4\n3,4\n");
}

#[test]
fn list_update_changes_a_list_in_a_record_field() {
    assert_eq!(output(&record_field_program()), "1,2\n2,2\n");
}

// Test 9: the function argument and its effects.

#[test]
fn the_function_may_be_named_a_constant_or_have_effects() {
    assert_eq!(
        output(&kinds_of_function_program()),
        "2,2,3\n1,6,3\nloud\n1,2,4\n"
    );
}

#[test]
fn the_caller_needs_the_effects_of_the_function() {
    let effectful = "module t

function loud(x: I64) -> I64
effects { io }
{
  print(\"loud\")
  return x
}

function quiet(x: I64) -> I64 {
  return x
}

";
    let pure_call = format!(
        "{effectful}function caller() -> List<I64> {{\n  return list_update<I64>([1], 0, quiet)\n}}\n"
    );
    let errors: Vec<_> = codes(&pure_call)
        .into_iter()
        .filter(|c| !rift::diag::is_lint(c))
        .collect();
    assert_eq!(errors, Vec::<&str>::new());
    let effect_call = format!(
        "{effectful}function caller() -> List<I64> {{\n  return list_update<I64>([1], 0, loud)\n}}\n"
    );
    assert!(codes(&effect_call).contains(&"EFF001"));
    let map_call = format!(
        "{effectful}function caller() -> Map<Text, I64> {{\n  return map_update<Text, I64>(map_empty<Text, I64>(), \"a\", 0, loud)\n}}\n"
    );
    assert!(codes(&map_call).contains(&"EFF001"));
}

// Test 10: the map.

#[test]
fn map_update_keeps_the_place_of_an_existing_key() {
    assert_eq!(output(&map_existing_key_program()), "a=11,b=2,c=3\na,b,c\n");
}

#[test]
fn map_update_puts_a_new_key_last_and_gives_the_function_the_default() {
    assert_eq!(output(&map_new_key_program()), "a=1,z=101,b=2\na,z,b\n");
}

#[test]
fn an_alias_of_the_map_sees_the_old_map() {
    assert_eq!(output(&map_alias_program()), "a=1\na=2,n=10\n");
}

#[test]
fn a_function_that_stops_inside_map_update_stops_the_program() {
    let src = map_function_stops_program();
    let failure = stops(&src, "start\n", "division by zero");
    assert_eq!(failure.frames.len(), 2);
    assert_eq!(failure.frames[0].0, "t.boom");
    let (call_line, call_col) = position(&src, "map_update<Text, I64>(m, \"a\", 0, boom)");
    assert_eq!(
        failure.frames[1],
        ("t.main".to_string(), call_line, call_col)
    );
}

#[test]
fn map_update_nests_inside_list_update() {
    assert_eq!(output(&map_in_list_program()), "a=1\na=42\na=1\n");
}

#[test]
fn map_update_appends_to_the_list_of_a_key() {
    assert_eq!(output(&map_of_lists_program()), "1,2\n7,8\n");
}

// Test 11: generated cases against the definitions.

/// A fixed-seed generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const FOUR_FUNCTIONS: &str = "function f0(x: I64) -> I64 {
  return x + 1
}

function f1(x: I64) -> I64 {
  return x * 3
}

function f2(x: I64) -> I64 {
  return 7
}

function f3(x: I64) -> I64 {
  return 0 - x
}

";

fn int(rng: &mut Rng) -> String {
    (rng.below(11) as i64 - 5).to_string()
}

/// The program for one generated list case, with `update` as the printed expression.
fn list_case(seed: u64, intrinsic: bool) -> String {
    let mut rng = Rng(seed);
    let len = rng.below(5) + 1;
    let items: Vec<String> = (0..len).map(|_| int(&mut rng)).collect();
    let index = rng.below(len + 2) as i64 - 1;
    let f = rng.below(4);
    let update = if intrinsic {
        format!("list_update<I64>(items, {index}, f{f})")
    } else {
        format!("list_set<I64>(items, {index}, f{f}(items[{index}]))")
    };
    program(
        FOUR_FUNCTIONS,
        &format!(
            "  const items = [{}]\n  print(show({update}))",
            items.join(", ")
        ),
    )
}

/// The program for one generated map case.
fn map_case(seed: u64, intrinsic: bool) -> String {
    let mut rng = Rng(seed);
    let mut sets = String::new();
    for k in 0..4 {
        if rng.below(3) != 0 {
            let v = int(&mut rng);
            sets.push_str(&format!("  m = map_set<Text, I64>(m, \"k{k}\", {v})\n"));
        }
    }
    let key = rng.below(5);
    let default = int(&mut rng);
    let f = rng.below(4);
    let update = if intrinsic {
        format!("map_update<Text, I64>(m, \"k{key}\", {default}, f{f})")
    } else {
        format!(
            "map_set<Text, I64>(m, \"k{key}\", f{f}(map_get_or<Text, I64>(m, \"k{key}\", {default})))"
        )
    };
    program(
        FOUR_FUNCTIONS,
        &format!(
            "  var m = map_empty<Text, I64>()\n{sets}  print(show_map({update}))\n  print(text_join(map_keys<Text, I64>({update}), \",\"))"
        ),
    )
}

/// What a run printed and the message it stopped with, if any. The positions differ
/// between the two forms because the source differs.
fn result_of(src: &str) -> (String, Option<String>) {
    let o = run(src);
    (o.output, o.failure.map(|f| f.message))
}

#[test]
fn list_update_matches_its_definition_on_generated_cases() {
    let mut stopped = 0;
    for seed in 0..200 {
        let a = result_of(&list_case(seed, true));
        let b = result_of(&list_case(seed, false));
        assert_eq!(a, b, "seed {seed}");
        stopped += a.1.is_some() as usize;
    }
    assert!(stopped > 10, "only {stopped} cases were out of range");
}

#[test]
fn map_update_matches_its_definition_on_generated_cases() {
    for seed in 0..200 {
        let a = result_of(&map_case(seed, true));
        let b = result_of(&map_case(seed, false));
        assert_eq!(a, b, "seed {seed}");
        assert_eq!(a.1, None, "seed {seed}");
    }
}

// Test 12: the take and put instructions against the plain form.

#[test]
fn the_instructions_and_the_plain_form_give_the_same_results_and_errors() {
    for (name, src) in all_programs() {
        let fast = run_in_mode(&src, true);
        let plain = run_in_mode(&src, false);
        assert_eq!(fast, plain, "{name}");
    }
}

#[test]
fn the_instructions_and_the_plain_form_agree_on_generated_cases() {
    for seed in 0..40 {
        for src in [list_case(seed, true), map_case(seed, true)] {
            assert_eq!(
                run_in_mode(&src, true),
                run_in_mode(&src, false),
                "seed {seed}"
            );
        }
    }
}

// Tests 13 to 15: speed, counted in the bytes a run allocates.

/// The most bytes a pass of the speed tests may allocate. A pass allocates under 200
/// bytes when nothing is copied; a copy of the list of 1,000 records or of the map of 100
/// keys allocates over a kilobyte.
const PER_PASS: u64 = 1000;

/// Runs the program `make` writes for `n` passes, with the output it expects, at two
/// sizes. A copy of the changed element on each pass allocates its list again, so the
/// bytes would grow with the square of the passes; a copy of the list or map that holds
/// the elements allocates more than `PER_PASS` bytes a pass.
fn in_place(make: impl Fn(u64) -> (String, String)) {
    assert_linear("bytes allocated", 75_000, |n| {
        let (src, expected) = make(n);
        let (out, bytes) = counting::allocated_by(|| output(&src));
        assert_eq!(out, expected);
        assert!(
            bytes < PER_PASS * n,
            "{n} passes allocated {bytes} bytes, more than {PER_PASS} a pass"
        );
        bytes
    });
}

const REC: &str = "type Rec = record {
  id: I64
  hist: List<I64>
}

type Shelf = record {
  recs: List<Rec>
  count: I64
}

type Book = record {
  entries: Map<Text, List<I64>>
  count: I64
}

";

#[test]
fn list_update_appends_to_a_record_in_a_list_without_copying_it() {
    in_place(|n| {
        let src = program(
            REC,
            &format!(
                r#"  var recs: List<Rec> = []
  var i = 0
  while i < 1000 {{
    recs = list_push<Rec>(recs, Rec {{ id: i, hist: [] }})
    i = i + 1
  }}
  var n = 0
  while n < {n} {{
    const at = n % 1000
    const v = n
    recs = list_update<Rec>(recs, at, fn(r: Rec) -> Rec {{
      return Rec {{ ..r, hist: list_push<I64>(r.hist, v) }}
    }})
    n = n + 1
  }}
  print(text_of_int(list_fold<Rec, I64>(recs, 0, fn(acc: I64, r2: Rec) -> I64 {{ return acc + list_length<I64>(r2.hist) }})))"#
            ),
        );
        (src, format!("{n}\n"))
    });
}

#[test]
fn map_update_appends_to_the_list_of_a_key_without_copying_it() {
    in_place(|n| {
        let src = program(
            REC,
            &format!(
                r#"  var m = map_empty<Text, List<I64>>()
  var n = 0
  while n < {n} {{
    const key = "k" + text_of_int(n % 100)
    const v = n
    m = map_update<Text, List<I64>>(m, key, [], fn(l: List<I64>) -> List<I64> {{ return list_push<I64>(l, v) }})
    n = n + 1
  }}
  var total = 0
  for k in map_keys<Text, List<I64>>(m) {{
    total = total + list_length<I64>(map_get_or<Text, List<I64>>(m, k, []))
  }}
  print(text_of_int(map_size<Text, List<I64>>(m)) + " " + text_of_int(total))"#
            ),
        );
        (src, format!("100 {n}\n"))
    });
}

#[test]
fn list_update_on_a_list_in_a_record_field_does_not_copy_it() {
    in_place(|n| {
        let src = program(
            REC,
            &format!(
                r#"  var recs: List<Rec> = []
  var i = 0
  while i < 1000 {{
    recs = list_push<Rec>(recs, Rec {{ id: i, hist: [] }})
    i = i + 1
  }}
  var h = Shelf {{ recs: recs, count: 0 }}
  var n = 0
  while n < {n} {{
    const at = n % 1000
    const v = n
    h = Shelf {{ ..h, recs: list_update<Rec>(h.recs, at, fn(r: Rec) -> Rec {{
      return Rec {{ ..r, hist: list_push<I64>(r.hist, v) }}
    }}) }}
    n = n + 1
  }}
  print(text_of_int(list_fold<Rec, I64>(h.recs, 0, fn(acc: I64, r2: Rec) -> I64 {{ return acc + list_length<I64>(r2.hist) }})))"#
            ),
        );
        (src, format!("{n}\n"))
    });
}

#[test]
fn map_update_on_a_map_in_a_record_field_does_not_copy_it() {
    in_place(|n| {
        let src = program(
            REC,
            &format!(
                r#"  var b = Book {{ entries: map_empty<Text, List<I64>>(), count: 0 }}
  var n = 0
  while n < {n} {{
    const key = "k" + text_of_int(n % 100)
    const v = n
    b = Book {{ ..b, entries: map_update<Text, List<I64>>(b.entries, key, [], fn(l: List<I64>) -> List<I64> {{ return list_push<I64>(l, v) }}) }}
    n = n + 1
  }}
  var total = 0
  for k in map_keys<Text, List<I64>>(b.entries) {{
    total = total + list_length<I64>(map_get_or<Text, List<I64>>(b.entries, k, []))
  }}
  print(text_of_int(map_size<Text, List<I64>>(b.entries)) + " " + text_of_int(total))"#
            ),
        );
        (src, format!("100 {n}\n"))
    });
}
