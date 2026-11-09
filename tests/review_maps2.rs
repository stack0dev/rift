//! Allocation regressions from the second map review.
mod common;

use common::*;
use rift::host::LiveHost;
use rift::value::Value;
use rift::vm::{self, Limits};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountAlloc;
thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}
fn count(size: usize) {
    let _ = COUNT.try_with(|c| {
        if let Some(n) = c.get() {
            c.set(Some(n + size));
        }
    });
}
unsafe impl GlobalAlloc for CountAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: CountAlloc = CountAlloc;

const HELPERS: &str = r#"
function unwrap(v: Option<I64>) -> I64 {
 match v {
  Some(n) => return n
  None => return 0
 }
}
function update_list(x: List<I64>) -> List<I64> {
 return list_set<I64>(x, 0, list_length<I64>(x))
}
function update_map(x: Map<I64, I64>, i: I64) -> Map<I64, I64> {
 return map_set<I64, I64>(x, i, unwrap(map_get<I64, I64>(x, i)) + 1)
}
"#;

fn allocations(n: usize, map: bool, update: &str) -> usize {
    let (init, grow, result) = if map {
        (
            "map_empty<I64, I64>()",
            "map_set<I64, I64>(x, i, 0)",
            "map_size<I64, I64>(x)",
        )
    } else {
        ("[0]", "list_push<I64>(x, 0)", "list_length<I64>(x) - 1")
    };
    let src = format!(
        "module t\n{HELPERS}\nfunction main() -> I64 {{\n var x = {init}\n var i = 0\n while i < {n} {{\n x = {grow}\n i = i + 1\n }}\n i = 0\n while i < {n} {{\n {update}\n i = i + 1\n }}\n return {result}\n}}\n"
    );
    let ws = build(&[("t.rift", &src)]);
    assert!(ws.errors().is_empty(), "{:?}", normalized(&ws));
    // Exclude compilation from the measured allocation count.
    for name in ["main", "unwrap", "update_list", "update_map"] {
        ws.chunk(ws.lookup("t", name).unwrap()).unwrap();
    }
    let mut host = LiveHost::new(Vec::new(), false);
    COUNT.with(|c| c.set(Some(0)));
    let result = vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        vec![],
        &mut host,
        Limits::default(),
    );
    let bytes = COUNT.with(|c| c.replace(None).unwrap());
    assert_eq!(result.unwrap(), Value::Int(n as i64));
    bytes
}

fn assert_linear(map: bool, update: &str) {
    let small = allocations(1000, map, update);
    let large = allocations(2000, map, update);
    assert!(
        large < small * 3,
        "allocated bytes: n=1000: {small}; n=2000: {large}"
    );
}

#[test]
fn direct_list_set_with_length_read_is_linear() {
    assert_linear(false, "x = list_set<I64>(x, 0, list_length<I64>(x))");
}

#[test]
fn direct_map_set_with_get_read_is_linear() {
    assert_linear(
        true,
        "x = map_set<I64, I64>(x, i, unwrap(map_get<I64, I64>(x, i)) + 1)",
    );
}

#[test]
fn returned_list_set_with_length_read_is_linear() {
    assert_linear(false, "x = update_list(x)");
}

#[test]
fn returned_map_set_with_get_read_is_linear() {
    assert_linear(true, "x = update_map(x, i)");
}

#[test]
fn nested_list_set_with_length_read_is_linear() {
    assert_linear(
        false,
        "x = list_set<I64>(list_set<I64>(x, 0, list_length<I64>(x)), 1, i)",
    );
}

#[test]
fn nested_map_set_with_get_read_is_linear() {
    assert_linear(
        true,
        "x = map_set<I64, I64>(map_set<I64, I64>(x, i, unwrap(map_get<I64, I64>(x, i)) + 1), i, 2)",
    );
}

fn run_src(src: &str) -> Result<Value, vm::Trap> {
    let ws = build(&[("t.rift", src)]);
    assert!(ws.errors().is_empty(), "{:?}", normalized(&ws));
    let mut host = LiveHost::new(Vec::new(), false);
    vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        vec![],
        &mut host,
        Limits::default(),
    )
}

#[test]
fn record_arguments_and_contracts_keep_old_values() {
    let src = r#"module t
type Pair = record {
 before: List<I64>
 count: I64
}
function change(x: List<I64>, p: Pair) -> List<I64>
requires x == p.before
ensures x == p.before
ensures result[0] == p.count
{
 return list_set<I64>(x, 0, p.count)
}
function main() -> I64 {
 var x = [9, 8]
 const saved = x
 x = change(x, Pair { count: list_length<I64>(x), before: x })
 return x[0] * 10 + saved[0]
}
"#;
    assert_eq!(run_src(src).unwrap(), Value::Int(29));
}

#[test]
fn callee_traps_stop_before_caller_ensures_or_later_reads() {
    for failure in ["requires false", "ensures false"] {
        let src = format!(
            "module t\nfunction fail(x: List<I64>) -> List<I64>\n{failure}\n{{\n return x\n}}\nfunction caller(x: List<I64>) -> List<I64>\nensures false\n{{\n var y = x\n y = fail(y)\n return list_set<I64>(y, 0, x[0])\n}}\nfunction main() -> List<I64> {{\n return caller([1])\n}}\n"
        );
        assert_eq!(
            run_src(&src).unwrap_err().message,
            format!("`{failure}` failed")
        );
    }
}

#[test]
fn parameters_loop_variables_and_match_bindings_reject_assignment() {
    for body in [
        "function f(x: List<I64>) -> Unit {\n x = list_set<I64>(x, 0, 1)\n}",
        "function f() -> Unit {\n for x in [[1]] {\n x = list_set<I64>(x, 0, 1)\n }\n}",
        "function f() -> Unit {\n match Some([1]) {\n Some(x) => { x = list_set<I64>(x, 0, 1) }\n None => {}\n }\n}",
    ] {
        assert!(codes(&format!("module t\n{body}\n")).contains(&"TYP009"));
    }
}

#[test]
fn variant_and_nominal_constructors_keep_their_arguments() {
    let src = r#"module t
type Tree = union {
 Leaf
 Node(Tree, Tree)
}
type Number = nominal I64
function main() -> I64 {
 var x = Tree.Leaf
 x = Tree.Node(x, x)
 var n = Number(4)
 n = Number(n.value + 1)
 match x {
  Tree.Node(a, b) => {
   match a {
    Tree.Leaf => {
     match b {
      Tree.Leaf => return n.value
      Tree.Node(_, _) => return -1
     }
    }
    Tree.Node(_, _) => return -2
   }
  }
  Tree.Leaf => return -3
 }
}
"#;
    assert_eq!(run_src(src).unwrap(), Value::Int(5));
}
