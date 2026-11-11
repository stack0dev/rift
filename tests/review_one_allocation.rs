//! Plan 065: a text, a record, and a case are each built with one allocation, and
//! freeing a value allocates a work list only when it frees a nested container.
//!
//! This test binary counts the allocations of each thread (`common/counting.rs`).

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use counting::made_by;
use rift::value::{Fields, Items, Value};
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
fn text_split_makes_one_allocation_per_part_and_one_for_the_list() {
    for s in ["a", "a,b", ",", "é,日本,,x", "a,é b,c,d,e,f,g,h,i,j"] {
        let (v, made) = made_by(|| rift::text::split(s, s.is_ascii(), ",").unwrap());
        let want: Vec<&str> = s.split(',').collect();
        let parts: Vec<Value> = v.as_list().iter().collect();
        assert_eq!(parts.len(), want.len());
        for (p, w) in parts.iter().zip(&want) {
            assert_text(p, w);
        }
        assert_eq!(made, want.len() as u64 + 1, "{s:?}");
    }
}

#[test]
fn text_join_makes_one_allocation() {
    for sep in ["", ",", " é "] {
        for n in 0..4 {
            let parts: Vec<&str> = TEXTS.iter().copied().cycle().skip(n).take(n).collect();
            let list = Items::from(parts.iter().map(|p| Value::text(p)).collect::<Vec<_>>());
            let (v, made) = made_by(|| rift::text::join(list.values(), sep));
            assert_text(&v, &parts.join(sep));
            assert_eq!(made, 1, "{parts:?} joined with {sep:?}");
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
fn each_text_built_in_and_map_get_make_one_allocation_per_text_or_case() {
    // `map_get_or` calls `map_get`, which makes `Some(v)`. `lower` gets text that is not
    // ASCII, which goes through a `String`, and `replace` builds a `String`.
    let want = [
        ("concat", 1.0),
        ("of_int", 1.0),
        ("slice", 1.0),
        ("split", 5.0),
        ("join", 1.0),
        ("trim", 1.0),
        ("replace", 2.0),
        ("upper", 1.0),
        ("lower", 2.0),
        ("chars", 8.0),
        ("of_codes", 1.0),
        ("of_f64", 1.0),
        ("of_f64_fixed", 1.0),
        ("some_case", 1.0),
    ];
    assert_eq!(per_call(Native::Typed), want);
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
fn dropping_a_shallow_tree_makes_no_allocation_and_a_deep_one_allocates_one_work_list() {
    // The bound: a drop allocates its work list, once, only when it frees a record or a
    // case that holds a record, a case, a list of values, a map, or a function value, or
    // when what it frees holds a list of values, a map, or a function value.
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
    assert_eq!(
        made, 1,
        "a tree of nodes three deep needs the work list once"
    );
    let twelve = tree(12);
    let ((), made) = made_by(|| drop(twelve));
    assert_eq!(made, 1);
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
    k = k + map_get_or<Text, I64>(m, a, 0)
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
