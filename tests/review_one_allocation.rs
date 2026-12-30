//! Plan 065: a text, a record, and a case are each built with one allocation. Plan 070:
//! freeing a value allocates a work list only when it frees a container more than
//! `DROP_DEPTH` containers deep.
//!
//! This test binary counts the allocations of each thread (`common/counting.rs`).

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use counting::made_by;
use rift::value::{Callee, Fields, Func, Items, Key, Map, Value};
use rift::vm::Native;

/// Texts of each kind: empty, ASCII, not ASCII, and mixed.
const TEXTS: [&str; 6] = ["", "a", "ab cd", "é", "日本", "a é b"];

fn text(v: &Value) -> (&str, bool) {
    v.as_text_ascii()
}

/// Checks that `v` is the text `want` and that its ASCII flag is right.
fn assert_text(v: &Value, want: &str) {
    let (s, ascii) = text(v);
    assert_eq!(s, want);
    assert_eq!(ascii, want.is_ascii(), "the ASCII flag of {want:?}");
}

#[test]
fn a_concatenation_makes_one_allocation() {
    for x in TEXTS {
        for y in TEXTS {
            let (a, b) = (Value::text(x), Value::text(y));
            let (v, made) = made_by(|| rift::vm::concat(&a, &b));
            assert_text(&v, &format!("{x}{y}"));
            assert_eq!(made, 1, "{x:?} + {y:?}");
        }
    }
}

#[test]
fn text_split_makes_one_allocation_for_the_list_and_one_per_part_that_is_not_the_whole_text() {
    for s in ["a", "a,b", ",", "é,日本,,x", "a,é b,c,d,e,f,g,h,i,j"] {
        let whole = Value::text(s);
        let (v, made) = made_by(|| rift::text::split(&whole, ",").unwrap());
        let want: Vec<&str> = s.split(',').collect();
        let parts: Vec<Value> = v.as_list().iter().collect();
        assert_eq!(parts.len(), want.len());
        for (p, w) in parts.iter().zip(&want) {
            assert_text(p, w);
        }
        let copied = want.iter().filter(|w| w.len() < s.len()).count();
        assert_eq!(made, copied as u64 + 1, "{s:?}");
    }
}

#[test]
fn large_splits_preserve_empty_fields_unicode_and_collisions() {
    // More short fields than cache slots guarantee collisions.
    let mut input = "a,é,日本,,a,é,0123456789abcdefg,".repeat(2500);
    for i in 0..4096 {
        input.push_str(&format!("{i},"));
    }
    for _ in 0..2 {
        let result = rift::text::split(&Value::text(&input), ",").unwrap();
        let fields = result.as_list().values();
        assert_eq!(fields.len(), input.split(',').count());
        for (field, expected) in fields.iter().zip(input.split(',')) {
            assert_text(field, expected);
        }
        input = input.chars().rev().collect();
    }

    let input = "a,".repeat(40_000);
    let input = Value::text(&input);
    let (result, made) = made_by(|| rift::text::split(&input, ",").unwrap());
    assert_eq!(result.as_list().len(), 40_001);
    assert!(made <= 4, "{made} allocations for two distinct fields");
}

#[test]
fn replacement_tracks_the_ascii_flag_of_the_output() {
    for (source, from, to) in [
        ("éé", "é", ""),
        ("🦀x🦀", "🦀", "ascii"),
        ("abc", "z", "é"),
        ("aaa", "aa", "ü"),
        ("éa日本", "a", "b"),
        ("", "x", "y"),
        ("ab\0c", "\0", "🦀"),
    ] {
        let result = rift::text::replace(&Value::text(source), from, to).unwrap();
        assert_text(&result, &source.replace(from, to));
    }
}

#[test]
fn text_join_makes_one_allocation_and_none_for_one_part() {
    for sep in ["", ",", " é "] {
        for n in 0..4 {
            let parts: Vec<&str> = TEXTS.iter().copied().cycle().skip(n).take(n).collect();
            let list = Items::from(parts.iter().map(|p| Value::text(p)).collect::<Vec<_>>());
            let (v, made) = made_by(|| rift::text::join(list.values(), sep));
            assert_text(&v, &parts.join(sep));
            assert_eq!(made, u64::from(n != 1), "{parts:?} joined with {sep:?}");
        }
    }
}

#[test]
fn a_case_or_a_record_with_values_makes_one_allocation_and_one_without_none() {
    let t = Value::text("held");
    let (v, made) = made_by(|| Value::variant(0, [Value::Int(1), t.clone()]));
    assert_eq!(
        v,
        Value::Variant(0, Some(Fields::from(vec![Value::Int(1), t.clone()])))
    );
    assert_eq!(made, 1);
    let (v, made) = made_by(|| Value::variant(3, []));
    assert_eq!(v, Value::Variant(3, None));
    assert_eq!(made, 0);
    let (v, made) = made_by(|| rift::vm::make_variant(2, [t.clone()]));
    assert_eq!(v, Value::Variant(2, Some(Fields::from(vec![t.clone()]))));
    assert_eq!(made, 1);
    let (v, made) = made_by(|| rift::vm::make_record([Value::Int(1), Value::Bool(true)]));
    assert_eq!(
        v,
        Value::Record(Fields::from(vec![Value::Int(1), Value::Bool(true)]))
    );
    assert_eq!(made, 1);
}

#[test]
fn a_list_literal_uses_one_allocation_in_each_mode() {
    let src = program(
        r#"
function numbers(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const values = [i, n, i]
    total = total + values[i % 3]
    i = i + 1
  }
  return total
}

function texts(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const values = ["abc", "世界", "d"]
    total = total + text_length(values[i % 3])
    i = i + 1
  }
  return total
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        for name in ["numbers", "texts"] {
            let f = ws.lookup("t", name).unwrap();
            let run = |n| {
                let args = vec![Value::Int(n)];
                let ((out, _), made) = made_by(|| run_entry(&ws, f, args, mode, None));
                assert!(out.result.is_ok(), "{name}: {:?}", out.result);
                made
            };
            run(10);
            let few = run(100);
            assert_eq!(run(1100) - few, 1000, "{mode:?} {name}");
        }
    }
}

#[test]
fn allocations_per_call_include_reuse_of_short_native_texts() {
    // `map_get` makes `Some(v)`; `map_get_or` makes nothing (plan 073). `lower` gets text that is not
    // ASCII, which goes through a `String`.
    // Native code reuses the previous concatenation. The extra 1,000
    // integers have two new widths, nine and ten decimal digits.
    let reuse = cfg!(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ));
    let temporary = if reuse { 0.0 } else { 1.0 };
    let want = [
        ("concat", temporary),
        ("of_int", if reuse { 0.002 } else { 1.0 }),
        ("slice", temporary),
        ("split", 5.0),
        ("join", 1.0),
        ("trim", temporary),
        ("replace", 1.0),
        ("upper", 1.0),
        ("lower", 2.0),
        ("chars", 8.0),
        ("of_codes", 1.0),
        ("of_f64", 1.0),
        ("of_f64_fixed", 1.0),
        ("some_case", 1.0),
        ("get_or", 0.0),
    ];
    assert_eq!(per_call(Native::Typed), want);
}

#[test]
fn temporary_texts_preserve_held_results_and_stops() {
    let src = program(
        r#"
function main() -> Unit
effects { io }
{
  var held: List<Text> = []
  for row in [" x;é", " é;y", " 1;2", " ;", "日;日", "z;é"] {
    const fields = text_split(row, ";")
    const left = text_trim(fields[0])
    const right = text_trim_set(fields[1], "é")
    const number = text_of_int(list_length<Text>(held))
    const value = left + number + right
    held = list_push<Text>(held, text_slice(value, 0, text_length(value)))
    held = list_push<Text>(held, fields[1])
    print(text_replace(row, ";", ""))
  }
  print(text_join(held, "|"))
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for new in [Native::Tir, Native::Typed] {
        let modes = Modes {
            base: Native::Off,
            new,
        };
        let out = agree_ws(modes, &ws, None, "retained text");
        assert!(out.result.is_ok());
        assert!(out.output.ends_with("x0|é|é2y|y|142|2|6||日8日|日|z10|é\n"));
        for steps in 1..=out.steps {
            agree_ws(modes, &ws, Some(steps), "stop during text reuse");
        }
    }
}

/// `trees`' node: the case `Node` with two subtrees, or `Leaf`.
fn node(l: Value, r: Value) -> Value {
    Value::variant(1, [l, r])
}

fn tree(depth: u32) -> Value {
    if depth == 0 {
        Value::variant(0, [])
    } else {
        node(tree(depth - 1), tree(depth - 1))
    }
}

#[test]
fn dropping_a_case_whose_values_are_held_elsewhere_makes_no_allocation() {
    // `trees`' `check` copies both subtrees out of a node, then drops the node.
    let (l, r) = (tree(4), tree(4));
    let n = node(l.clone(), r.clone());
    let ((), made) = made_by(|| drop(n));
    assert_eq!(made, 0);
    assert_eq!((l.count(), r.count()), (Some(1), Some(1)));
    let record = Value::Record(Fields::from(vec![l.clone(), Value::List(Items::default())]));
    let ((), made) = made_by(|| drop(record));
    assert_eq!(made, 0);
    assert_eq!(l.count(), Some(1));
}

#[test]
fn dropping_a_tree_within_the_depth_limit_makes_no_allocation_and_a_deeper_one_one_work_list() {
    // The bound: a drop allocates its work list, once, only when it frees a container
    // more than `DROP_DEPTH` containers deep (plan 070). Plan 065 allocated it for a tree
    // three deep.
    let leaf = || Value::variant(2, [Value::Int(1), Value::text("leaf")]);
    let shallow = Value::Record(Fields::from(vec![leaf(), leaf(), Value::text("t")]));
    let ((), made) = made_by(|| drop(shallow));
    assert_eq!(made, 0);
    let list = Value::List(Items::from(vec![leaf(), leaf(), leaf()]));
    let ((), made) = made_by(|| drop(list));
    assert_eq!(made, 0);
    let two = tree(2);
    let ((), made) = made_by(|| drop(two));
    assert_eq!(made, 0);
    let three = tree(3);
    let ((), made) = made_by(|| drop(three));
    assert_eq!(made, 0);
    let twelve = tree(12);
    let ((), made) = made_by(|| drop(twelve));
    assert_eq!(made, 0);
    let deep = chain(4 * DROP_DEPTH, |next, i| node(next, tree(i as u32 % 3)));
    let ((), made) = made_by(|| drop(deep));
    assert_eq!(
        made, 1,
        "a tree deeper than the limit needs the work list once"
    );
}

/// A chain `n` deep: each value holds the next, built by `link`.
fn chain(n: usize, mut link: impl FnMut(Value, i64) -> Value) -> Value {
    let mut v = Value::Unit;
    for i in 0..n {
        v = link(v, i as i64);
    }
    v
}

/// Runs `f` on a thread with a 256 KB stack.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

const DEEP: usize = 5_000_000;

#[test]
fn a_list_of_five_million_nested_cases_drops_on_a_small_stack() {
    on_small_stack(|| {
        let cases = chain(DEEP, |next, i| {
            Value::Variant(0, Some(Fields::from(vec![Value::Int(i), next])))
        });
        drop(Value::List(Items::from(vec![cases, Value::Int(1)])));
    });
}

#[test]
fn a_chain_of_records_five_million_deep_drops_on_a_small_stack() {
    on_small_stack(|| {
        let records = chain(DEEP, |next, i| {
            Value::Record(Fields::from(vec![next, Value::Int(i)]))
        });
        drop(records);
    });
}

#[test]
fn a_deep_chain_whose_links_are_also_held_elsewhere_drops_on_a_small_stack() {
    // Every link is held by the chain and by `held`. Dropping the chain first gives up
    // one reference per link; dropping `held` then frees each link with the next already
    // given up, from the end that is not the root.
    on_small_stack(|| {
        let mut held = Vec::with_capacity(DEEP / 5);
        let records = chain(DEEP / 5, |next, i| {
            let v = Value::Record(Fields::from(vec![next, Value::Int(i)]));
            held.push(v.clone());
            v
        });
        drop(records);
        drop(held);
    });
    on_small_stack(|| {
        let mut held = Vec::with_capacity(DEEP / 5);
        let records = chain(DEEP / 5, |next, i| {
            let v = Value::Record(Fields::from(vec![next, Value::Int(i)]));
            held.push(v.clone());
            v
        });
        // From the root: each link still has its other reference.
        while let Some(v) = held.pop() {
            drop(v);
        }
        drop(records);
    });
}

#[test]
fn two_threads_that_drop_the_same_deep_chain_at_once_both_finish_on_small_stacks() {
    // Each link is held by both threads; whichever gives up the last reference frees it.
    for _ in 0..4 {
        let mut held = Vec::with_capacity(200_000);
        let records = chain(200_000, |next, i| {
            let v = Value::Variant(1, Some(Fields::from(vec![Value::Int(i), next])));
            held.push(v.clone());
            v
        });
        let one = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || drop(records))
            .unwrap();
        let two = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || drop(held))
            .unwrap();
        one.join().unwrap();
        two.join().unwrap();
    }
}

// Plan 070: a drop frees `DROP_DEPTH` containers deep by recursion, with no allocation,
// and puts what is deeper on a work list.

const DROP_DEPTH: usize = rift::value::DROP_DEPTH as usize;

/// The shapes of a link of a chain: records, cases, lists, maps, function values, and
/// each of them in turn.
const SHAPES: [&str; 6] = ["records", "cases", "lists", "maps", "functions", "mixed"];

/// Link `i` of a chain of `SHAPES[shape]`: a container that holds `next` and a number.
fn link(shape: usize, i: i64, next: Value) -> Value {
    let shape = if shape == 5 { i as usize % 5 } else { shape };
    match shape {
        0 => Value::Record(Fields::from(vec![next, Value::Int(i)])),
        1 => Value::variant(1, [Value::Int(i), next]),
        2 => Value::List(Items::from(vec![next, Value::Int(i)])),
        3 => {
            let mut map = Map::default();
            let data = map.make_mut();
            data.insert(Key(Value::Int(0)), Value::Int(i));
            data.insert(Key(Value::Int(1)), next);
            Value::Map(map)
        }
        _ => Value::Func(Func::new(Callee::Named(0), vec![Value::Int(i), next])),
    }
}

/// Runs `f` on a thread with a 256 KB stack, and checks that it frees every allocation
/// it makes.
fn on_small_stack_without_leaks(name: &'static str, f: impl FnOnce() + Send + 'static) {
    on_small_stack(move || {
        let before = counting::live();
        f();
        assert_eq!(counting::live(), before, "{name}: allocations left");
    });
}

#[test]
fn a_balanced_tree_of_a_million_nodes_drops_with_no_allocation() {
    on_small_stack_without_leaks("tree", || {
        let t = tree(19);
        let ((), made) = made_by(|| drop(t));
        assert_eq!(made, 0);
    });
}

#[test]
fn a_chain_at_the_depth_limit_drops_with_no_allocation_and_one_past_it_with_one() {
    for (shape, name) in SHAPES.iter().enumerate() {
        on_small_stack_without_leaks(name, move || {
            let at = chain(DROP_DEPTH, |next, i| link(shape, i, next));
            let ((), made) = made_by(|| drop(at));
            assert_eq!(made, 0, "{name} at the limit");
            let past = chain(DROP_DEPTH + 1, |next, i| link(shape, i, next));
            let ((), made) = made_by(|| drop(past));
            assert_eq!(made, 1, "{name} one past the limit");
        });
    }
}

#[test]
fn a_chain_of_each_container_far_past_the_limit_drops_on_a_small_stack() {
    for (shape, name) in SHAPES.iter().enumerate() {
        // A map is three allocations, so fewer of them.
        let n = if shape == 3 { DEEP / 50 } else { DEEP / 5 };
        on_small_stack_without_leaks(name, move || {
            let deep = chain(n, |next, i| link(shape, i, next));
            let ((), made) = made_by(|| drop(deep));
            assert_eq!(made, 1, "{name}: one work list");
        });
    }
}

#[test]
fn a_function_value_that_captures_a_chain_five_million_deep_drops_on_a_small_stack() {
    on_small_stack_without_leaks("capture", || {
        let cases = chain(DEEP, |next, i| link(1, i, next));
        let f = Value::Func(Func::new(Callee::Named(0), vec![Value::Int(1), cases]));
        drop(f);
    });
}

/// A tree `depth` deep whose every node has `width` children: the deep one first or
/// last, the others leaves that are texts, cases, and short lists.
fn lopsided(depth: usize, width: usize, deep_first: bool) -> Value {
    let mut v = Value::variant(0, []);
    for i in 0..depth {
        let mut children: Vec<Value> = (0..width - 1)
            .map(|j| match j % 3 {
                0 => Value::text("leaf"),
                1 => Value::variant(2, [Value::Int(i as i64)]),
                _ => Value::List(Items::from(vec![Value::text("x"), Value::Unit])),
            })
            .collect();
        if deep_first {
            children.insert(0, v);
        } else {
            children.push(v);
        }
        v = Value::Record(Fields::from(children));
    }
    v
}

#[test]
fn a_tree_deep_on_its_first_or_last_child_drops_on_a_small_stack_without_leaks() {
    for deep_first in [true, false] {
        on_small_stack_without_leaks("lopsided", move || {
            // The records are `DROP_DEPTH - 1` deep, and the cases and lists of the
            // deepest at `DROP_DEPTH`.
            let at = lopsided(DROP_DEPTH - 1, 4, deep_first);
            let ((), made) = made_by(|| drop(at));
            assert_eq!(made, 0, "at the limit");
            drop(lopsided(DEEP / 10, 4, deep_first));
        });
    }
}

#[test]
fn maps_of_maps_and_lists_of_lists_past_the_limit_drop_on_a_small_stack_without_leaks() {
    on_small_stack_without_leaks("maps", || {
        let mut v = Value::Map(Map::default());
        for i in 0..DEEP as i64 / 50 {
            let mut map = Map::default();
            let data = map.make_mut();
            data.insert(Key(Value::text("next")), v);
            data.insert(Key(Value::Int(i)), Value::text("value"));
            v = Value::Map(map);
        }
        drop(v);
    });
    on_small_stack_without_leaks("lists", || {
        let mut v = Value::List(Items::default());
        for i in 0..DEEP as i64 / 5 {
            v = Value::List(Items::from(vec![Value::Int(i), v, Value::text("x")]));
        }
        drop(v);
    });
}

/// The source of `t`: one function per text built-in, each calling it `n` times.
const BUILT_INS: &str = "
function concat(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(a + b)
    i = i + 1
  }
  return k
}

function of_int(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_of_int(i * 1000003))
    i = i + 1
  }
  return k
}

function slice(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_slice(a, 1, 4))
    i = i + 1
  }
  return k
}

function split(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + list_length<Text>(text_split(a, \" \"))
    i = i + 1
  }
  return k
}

function join(n: I64, a: Text, b: Text) -> I64 {
  const parts = [a, b, a]
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_join(parts, \",\"))
    i = i + 1
  }
  return k
}

function trim(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_trim(a))
    i = i + 1
  }
  return k
}

function replace(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_replace(a, \"b\", \"xy\"))
    i = i + 1
  }
  return k
}

function upper(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_upper(a))
    i = i + 1
  }
  return k
}

function lower(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_lower(b))
    i = i + 1
  }
  return k
}

function chars(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + list_length<Text>(text_chars(a))
    i = i + 1
  }
  return k
}

function of_codes(n: I64, a: Text, b: Text) -> I64 {
  const codes = [97, 233, 98]
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_of_codes(codes))
    i = i + 1
  }
  return k
}

function of_f64(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_of_f64(f64_of_int(i) / 7.0))
    i = i + 1
  }
  return k
}

function of_f64_fixed(n: I64, a: Text, b: Text) -> I64 {
  var i = 0
  var k = 0
  while i < n {
    k = k + text_length(text_of_f64_fixed(f64_of_int(i) / 7.0, 3))
    i = i + 1
  }
  return k
}

function some_case(n: I64, a: Text, b: Text) -> I64 {
  const m = map_set<Text, I64>(map_empty<Text, I64>(), a, 1)
  var i = 0
  var k = 0
  while i < n {
    match map_get<Text, I64>(m, a) {
      Some(v) => k = k + v
      None => {
      }
    }
    i = i + 1
  }
  return k
}

function get_or(n: I64, a: Text, b: Text) -> I64 {
  const m = map_set<Text, I64>(map_empty<Text, I64>(), a, 1)
  var i = 0
  var k = 0
  while i < n {
    k = k + map_get_or<Text, I64>(m, a, 0) + map_get_or<Text, I64>(m, b, 0)
    i = i + 1
  }
  return k
}
";

/// The allocations one call of each function of `BUILT_INS` makes, in `native` mode:
/// the difference between 1,100 and 100 calls, divided by 1,000.
fn per_call(native: Native) -> Vec<(&'static str, f64)> {
    let ws = workspace(&[("t.rift", &program(BUILT_INS))]);
    let names = [
        "concat",
        "of_int",
        "slice",
        "split",
        "join",
        "trim",
        "replace",
        "upper",
        "lower",
        "chars",
        "of_codes",
        "of_f64",
        "of_f64_fixed",
        "some_case",
        "get_or",
    ];
    names
        .into_iter()
        .map(|name| {
            let f = ws.lookup("t", name).expect("the program defines it");
            let run = |n: i64| {
                let args = vec![Value::Int(n), Value::text(" ab cd "), Value::text("Éa")];
                made_by(|| {
                    let (o, _) = run_entry(&ws, f, args, native, None);
                    assert!(o.result.is_ok(), "{name}: {:?}", o.result);
                })
                .1
            };
            run(10);
            let (few, many) = (run(100), run(1100));
            (name, (many as f64 - few as f64) / 1000.0)
        })
        .collect()
}

#[test]
#[ignore = "prints the allocations per call of each text built-in, for plan 065's report"]
fn print_the_allocations_per_call_of_each_text_built_in() {
    for native in [Native::Typed, Native::Tir, Native::Off] {
        for (name, n) in per_call(native) {
            println!("{native:?} {name}: {n:.2}");
        }
    }
}
