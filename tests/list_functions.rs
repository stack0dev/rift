//! list_sort, list_contains, list_index_of, list_reverse, list_insert, list_remove,
//! list_slice, and list_range.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::{run_entry, workspace};
use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

fn run_src(src: &str) -> Result<String, String> {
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

fn main_src(body: &str) -> String {
    format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

fn run(body: &str) -> String {
    run_src(&main_src(body)).unwrap()
}

fn ints(expr: &str) -> String {
    format!(
        "  if true {{\n    var shown: List<Text> = []\n    for n in {expr} {{\n      shown = list_push<Text>(shown, text_of_int(n))\n    }}\n    print(text_join(shown, \",\"))\n  }}"
    )
}

#[test]
fn sort_orders_by_the_element_type() {
    let out = run(&[
        ints("list_sort<I64>([3, -1, 2, -10, 2])"),
        r#"  print(text_join(list_sort<Text>(["b", "B", "a", "é", ""]), ","))"#.into(),
        "  for f in list_sort<F64>([2.5, -0.0, 0.0, -1.0, 1.0 / 0.0, 0.0 / 0.0]) {\n    print(text_of_f64(f))\n  }".into(),
        "  for b in list_sort<Bool>([true, false, true]) {\n    if b {\n      print(\"t\")\n    } else {\n      print(\"f\")\n    }\n  }".into(),
    ]
    .join("\n"));
    assert_eq!(
        out,
        "-10,-1,2,2,3\n,B,a,b,é\n-1.0\n-0.0\n0.0\n2.5\ninf\nNaN\nf\nt\nt\n"
    );
}

#[test]
fn unsigned_and_nominal_elements_sort_by_their_own_order() {
    // 18446744073709551615 is stored as the bit pattern of -1.
    let src = "module t\n\ntype Score = nominal U64\n\nfunction main() -> Unit\neffects { io }\n{\n  const big: List<U64> = list_sort<U64>([18446744073709551615, 1, 0])\n  if big[0] == 0 && big[2] == 18446744073709551615 {\n    print(\"unsigned\")\n  }\n  const scores = list_sort<Score>([Score(18446744073709551615), Score(5)])\n  if scores[0] == Score(5) {\n    print(\"nominal\")\n  }\n}\n";
    assert_eq!(run_src(src).unwrap(), "unsigned\nnominal\n");
}

#[test]
fn sort_leaves_the_input_alone() {
    let src = "module t\n\ntype Name = nominal Text\n\nfunction main() -> Unit\neffects { io }\n{\n  const names = [Name(\"b\"), Name(\"a\")]\n  const sorted = list_sort<Name>(names)\n  print(names[0].value + sorted[0].value)\n}\n";
    assert_eq!(run_src(src).unwrap(), "ba\n");
}

#[test]
fn search_reverse_insert_remove_and_range() {
    let out = run(&[
        r#"  if list_contains<Text>(["a", "b"], "b") && !list_contains<Text>([], "b") {
    print("contains")
  }
  match list_index_of<I64>([5, 6, 6], 6) {
    Some(i) => print(text_of_int(i))
    None => print("none")
  }
  match list_index_of<I64>([5], 7) {
    Some(i) => print(text_of_int(i))
    None => print("none")
  }"#
        .to_string(),
        ints("list_reverse<I64>([1, 2, 3])"),
        ints("list_insert<I64>(list_insert<I64>([1, 3], 1, 2), 3, 4)"),
        ints("list_remove<I64>([1, 2, 3], 0)"),
        ints("list_range(-2, 3)"),
        ints("list_range(5, 2)"),
    ]
    .join("\n"));
    assert_eq!(
        out,
        "contains\n1\nnone\n3,2,1\n1,2,3,4\n2,3\n-2,-1,0,1,2\n\n"
    );
}

#[test]
fn bad_positions_stop_the_program() {
    let cases = [
        (
            "  const _ = list_insert<I64>([1], 2, 0)",
            "list_insert at 2 is outside the list (length 1)",
        ),
        (
            "  const _ = list_insert<I64>([1], -1, 0)",
            "list_insert at -1 is outside the list (length 1)",
        ),
        (
            "  const _ = list_remove<I64>([], 0)",
            "index 0 is outside the list (length 0)",
        ),
        (
            "  const _ = list_range(0, 9223372036854775807)",
            "list_range from 0 to 9223372036854775807 needs more memory than there is",
        ),
    ];
    for (body, want) in cases {
        assert_eq!(run_src(&main_src(body)).unwrap_err(), want, "{body}");
    }
}

#[test]
fn type_arguments_are_checked() {
    let cases = [
        // A record has no order.
        "type P = record {\n  x: I64\n}\n\nfunction f(ps: List<P>) -> List<P> {\n  return list_sort<P>(ps)\n}\n",
        // A list has no order.
        "function f(xs: List<List<I64>>) -> List<List<I64>> {\n  return list_sort<List<I64>>(xs)\n}\n",
        // A type parameter says nothing about its values.
        "function f<T>(xs: List<T>) -> List<T> {\n  return list_sort<T>(xs)\n}\n",
        "function f<T>(xs: List<T>, x: T) -> Bool {\n  return list_contains<T>(xs, x)\n}\n",
        // A record that holds a function value cannot be compared with `==` (plan 092:
        // a record of numbers can).
        "type P = record {\n  x: fn(I64) -> I64\n}\n\nfunction f(ps: List<P>, p: P) -> Bool {\n  return list_contains<P>(ps, p)\n}\n",
    ];
    for body in cases {
        let ws = build(&[("t.rift", &format!("module t\n\n{body}"))]);
        let codes: Vec<_> = diags_of(&ws).iter().map(|d| d.code).collect();
        assert_eq!(codes, ["TYP014"], "{body}");
    }
}

#[test]
fn sorting_a_million_elements_is_fast() {
    // The sort runs in the standard library, where nothing counts its comparisons, so
    // the test reads the CPU time of this thread. A quadratic sort takes 16 times as long
    // at four times the size; this one takes about 4.5 times.
    assert_cpu_linear("CPU time", 250_000, 8, |n| {
        let out = run(&format!(
            "  var xs: List<I64> = []\n  var i = 0\n  while i < {n} {{\n    xs = list_push<I64>(xs, (i * 7919) % 1000003)\n    i = i + 1\n  }}\n  const sorted = list_sort<I64>(xs)\n  print(text_of_int(sorted[0]) + \" \" + text_of_int(sorted[{n} - 1]))"
        ));
        let largest = (0..n).map(|i| i * 7919 % 1000003).max().unwrap();
        assert_eq!(out, format!("0 {largest}\n"));
    });
}

#[test]
fn integer_and_map_helpers() {
    let out = run(
        r#"  print(text_of_int(int_min(3, -2)) + " " + text_of_int(int_max(3, -2)) + " " + text_of_int(int_abs(-7)))
  for r in [int_add_checked(9223372036854775807, 1), int_sub_checked(-9223372036854775807, 2), int_mul_checked(4294967296, 4294967296), int_div_checked(1, 0), int_div_checked(-9223372036854775807 - 1, -1), int_rem_checked(5, 0), int_rem_checked(-9223372036854775807 - 1, -1), int_add_checked(2, 3), int_rem_checked(7, -3)] {
    match r {
      Some(n) => print(text_of_int(n))
      None => print("none")
    }
  }
  const m = map_set<Text, I64>(map_empty<Text, I64>(), "a", 1)
  print(text_of_int(map_get_or<Text, I64>(m, "a", 0) + map_get_or<Text, I64>(m, "b", 40)))"#,
    );
    assert_eq!(
        out,
        "-2 3 7\nnone\nnone\nnone\nnone\nnone\nnone\nnone\n5\n1\n41\n"
    );
    assert_eq!(
        run_src(&main_src("  const _ = int_abs(-9223372036854775807 - 1)")).unwrap_err(),
        "integer overflow: the result of `-` does not fit in I64"
    );
}

fn person_src(body: &str) -> String {
    format!(
        "module t\n\ntype Person = record {{\n  name: Text\n  age: I64\n}}\n\nfunction by_age(a: Person, b: Person) -> Bool\n{{\n  return a.age < b.age\n}}\n\nfunction name_of(p: Person) -> Text\n{{\n  return p.name\n}}\n\nfunction names(people: List<Person>) -> Text\n{{\n  return text_join(list_map<Person, Text>(people, name_of), \",\")\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n"
    )
}

#[test]
fn list_sort_by_sorts_records() {
    let out = run_src(&person_src(
        r#"  const people = [Person { name: "ada", age: 36 }, Person { name: "bob", age: 12 }, Person { name: "cy", age: 70 }, Person { name: "di", age: 5 }, Person { name: "ed", age: 41 }]
  print(names(list_sort_by<Person>(people, by_age)))"#,
    ))
    .unwrap();
    assert_eq!(out, "di,bob,ada,ed,cy\n");
}

#[test]
fn list_sort_by_is_stable() {
    let out = run_src(&person_src(
        r#"  const people = [Person { name: "a", age: 3 }, Person { name: "b", age: 1 }, Person { name: "c", age: 3 }, Person { name: "d", age: 2 }, Person { name: "e", age: 3 }, Person { name: "f", age: 1 }, Person { name: "g", age: 2 }]
  print(names(list_sort_by<Person>(people, by_age)))"#,
    ))
    .unwrap();
    assert_eq!(out, "b,f,d,g,a,c,e\n");
}

#[test]
fn list_sort_by_handles_small_and_sorted_lists() {
    let out = run(&[
        "  const less = fn(a: I64, b: I64) -> Bool { return a < b }\n  const empty: List<I64> = []"
            .to_string(),
        ints("list_sort_by<I64>(empty, less)"),
        ints("list_sort_by<I64>([7], less)"),
        ints("list_sort_by<I64>([1, 2, 3, 4, 5], less)"),
        ints("list_sort_by<I64>([5, 4, 3, 2, 1], less)"),
    ]
    .join("\n"));
    assert_eq!(out, "\n7\n1,2,3,4,5\n1,2,3,4,5\n");
}

#[test]
fn list_sort_by_agrees_with_list_sort() {
    let out = run(r#"  var xs: List<I64> = []
  for i in list_range(0, 1000) {
    xs = list_push<I64>(xs, (i * 7919) % 1009)
  }
  const by = list_sort_by<I64>(xs, fn(a: I64, b: I64) -> Bool { return a < b })
  if by == list_sort<I64>(xs) {
    print("same")
  } else {
    print("different")
  }"#);
    assert_eq!(out, "same\n");
}

#[test]
fn list_sort_by_is_not_quadratic() {
    // `list_sort_by` is Rift code, so its steps count its loops and its calls of `less`,
    // and the bytes count the lists it builds. A merge sort's steps grow by about 4.5
    // times at four times the size; a quadratic sort's by 16 times.
    let sort = |n: u64| {
        let src = main_src(&format!(
            r#"  var xs: List<I64> = []
  for i in list_range(0, {n}) {{
    xs = list_push<I64>(xs, (i * 7919) % 1009)
  }}
  const sorted = list_sort_by<I64>(xs, fn(a: I64, b: I64) -> Bool {{ return a < b }})
  print(text_of_int(sorted[0]) + " " + text_of_int(sorted[{n} - 1]))"#
        ));
        let ws = build(&[("t.rift", &src)]);
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let main = ws.lookup("t", "main").unwrap();
        let ((r, stats), bytes) = counting::allocated_by(|| {
            vm::run_with_stats(&ws, main, Vec::new(), &mut host, Limits::default())
        });
        r.unwrap();
        drop(host);
        assert_eq!(String::from_utf8(out).unwrap(), "0 1008\n");
        (stats.steps, bytes)
    };
    assert_linear("steps", 50_000, |n| sort(n).0);
    assert_linear("bytes allocated", 50_000, |n| sort(n).1);
}

#[test]
fn list_sort_by_in_a_generic_function() {
    let out = run_src(
        r#"module t

function sorted_desc<T>(items: List<T>, less: fn(T, T) -> Bool) -> List<T>
effects { ..less }
{
  return list_reverse<T>(list_sort_by<T>(items, less))
}

function main() -> Unit
effects { io }
{
  const numbers = sorted_desc<I64>([3, 1, 2], fn(a: I64, b: I64) -> Bool { return a < b })
  print(text_join(list_map<I64, Text>(numbers, text_of_int), ","))
  const words = sorted_desc<Text>(["pear", "apple", "fig"], fn(a: Text, b: Text) -> Bool { return a < b })
  print(text_join(words, ","))
}
"#,
    )
    .unwrap();
    assert_eq!(out, "3,2,1\npear,fig,apple\n");
}

#[test]
fn list_sort_by_with_an_effect() {
    let out = run_src(
        r#"module t

function noisy(a: I64, b: I64) -> Bool
effects { io }
{
  print(".")
  return a < b
}

function main() -> Unit
effects { io }
{
  const sorted = list_sort_by<I64>([3, 1, 2], noisy)
  print(text_join(list_map<I64, Text>(sorted, text_of_int), ","))
}
"#,
    )
    .unwrap();
    assert!(out.contains('.'), "{out}");
    assert!(out.ends_with("1,2,3\n"), "{out}");
    let found = codes(
        r#"module t

function noisy(a: I64, b: I64) -> Bool
effects { io }
{
  print(".")
  return a < b
}

function quiet() -> List<I64>
{
  return list_sort_by<I64>([3, 1, 2], noisy)
}
"#,
    );
    assert!(found.contains(&"EFF001"), "{found:?}");
}

#[test]
fn list_index_by_min_by_and_max_by() {
    let out = run_src(&person_src(
        r#"  const people = [Person { name: "a", age: 5 }, Person { name: "b", age: 2 }, Person { name: "c", age: 9 }, Person { name: "d", age: 2 }, Person { name: "e", age: 9 }]
  const nobody: List<Person> = []
  match list_index_by<Person>(people, fn(p: Person) -> Bool { return p.age == 9 }) {
    Some(i) => print(text_of_int(i))
    None => print("none")
  }
  match list_index_by<Person>(people, fn(p: Person) -> Bool { return p.age == 100 }) {
    Some(i) => print(text_of_int(i))
    None => print("none")
  }
  match list_min_by<Person>(nobody, by_age) {
    Some(p) => print(p.name)
    None => print("none")
  }
  match list_max_by<Person>(nobody, by_age) {
    Some(p) => print(p.name)
    None => print("none")
  }
  match list_min_by<Person>(people, by_age) {
    Some(p) => print(p.name)
    None => print("none")
  }
  match list_max_by<Person>(people, by_age) {
    Some(p) => print(p.name)
    None => print("none")
  }"#,
    ))
    .unwrap();
    assert_eq!(out, "2\nnone\nnone\nnone\nb\ne\n");
}

#[test]
fn list_slice_gives_the_same_elements_from_a_list_it_changes_and_from_one_it_copies() {
    let ws = workspace(&[("t.rift", include_str!("common/list_slices.rift"))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (off, _) = run_entry(&ws, main, Vec::new(), Native::Off, None);
    assert!(off.result.is_ok(), "{:?}", off.result);
    assert_eq!(off.output.lines().count(), 7);
    assert!(!off.output.contains("different"), "{}", off.output);
    for mode in [Native::Tir, Native::Typed] {
        assert_eq!(
            off,
            run_entry(&ws, main, Vec::new(), mode, None).0,
            "{mode:?}"
        );
    }
}

#[test]
fn list_slice_agrees_and_leaks_nothing_at_every_step_limit() {
    let src = main_src(
        r#"  var names = ["a", "b", "c", "d", "e", "f"]
  const kept = names
  names = list_slice<Text>(names, 1, 6)
  while list_length<Text>(names) > 1 {
    names = list_slice<Text>(names, 0, list_length<Text>(names) - 1)
    print(text_join(names, ""))
  }
  const numbers = list_slice<I64>([1, 2, 3, 4, 5, 6, 7, 8, 9], 3, 5)
  print(text_of_int(numbers[0] + numbers[1]) + text_join(kept, ""))
  const _ = list_slice<Text>(names, 1, 3)"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let whole = run_entry(&ws, main, Vec::new(), Native::Off, None).0;
    let error = &whole.result.as_ref().unwrap_err().message;
    assert_eq!(
        error,
        "list_slice from 1 to 3 is outside the list (length 1)"
    );
    for limit in (1..=whole.steps + 1).map(Some).chain([None]) {
        let off = run_entry(&ws, main, Vec::new(), Native::Off, limit).0;
        for mode in [Native::Tir, Native::Typed] {
            let run = || run_entry(&ws, main, Vec::new(), mode, limit).0;
            assert_eq!(off, run(), "{mode:?} at limit {limit:?}");
            drop(run());
            let before = counting::live();
            drop(run());
            assert_eq!(
                counting::live(),
                before,
                "{mode:?} at limit {limit:?} leaks"
            );
        }
    }
}

/// The bytes each mode allocates to take the elements of a list of `n` off its end or its
/// front one at a time.
fn bytes_to_empty(items: &str, rest: &str, n: u64, mode: Native) -> u64 {
    let src = main_src(&format!(
        "  var xs = list_map(list_range(0, {n}), {items})\n  var passes = 0\n  while list_length(xs) > 0 {{\n    xs = list_slice(xs, {rest})\n    passes = passes + 1\n  }}\n  print(text_of_int(passes))"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let ((o, _), bytes) = counting::allocated_by(|| run_entry(&ws, main, Vec::new(), mode, None));
    assert_eq!(o.output, format!("{n}\n"));
    bytes
}

#[test]
fn a_loop_that_shortens_a_list_with_list_slice_does_not_copy_it() {
    const NUMBERS: &str = "fn(i: I64) -> I64 { return i }";
    const TEXTS: &str = "text_of_int";
    for mode in MODES {
        for items in [NUMBERS, TEXTS] {
            // A copy on each pass would allocate the square of the length.
            assert_linear("bytes off the end", 2_000, |n| {
                bytes_to_empty(items, "0, list_length(xs) - 1", n, mode)
            });
            assert_linear("bytes off the front", 2_000, |n| {
                bytes_to_empty(items, "1, list_length(xs)", n, mode)
            });
        }
    }
}
