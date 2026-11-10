//! Tests for defects found in the list review.

mod common;

use common::*;
use rift::compile::Op;
use rift::host::LiveHost;
use rift::value::Value;
use rift::vm::{self, Limits};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// Count allocation bytes on this test thread. Exclude parsing and checking.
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

fn checked(src: &str) -> rift::store::Workspace {
    let ws = build(&[("t.rift", src)]);
    assert!(ws.errors().is_empty(), "{:#?}", normalized(&ws));
    ws
}

fn allocations(n: usize, body: &str) -> usize {
    let src = format!(
        "module t\n\ntype Wrap = nominal List<I64>\ntype Box = record {{ value: List<I64> }}\n\nfunction main() -> I64\n{{\n  var items: List<I64> = []\n  var i = 0\n  while i < {n} {{\n    {body}\n    items = list_push<I64>(items, i)\n    i = i + 1\n  }}\n  return list_length<I64>(items)\n}}\n"
    );
    let ws = checked(&src);
    let main = ws.lookup("t", "main").unwrap();
    ws.chunk(main).unwrap();
    let mut host = LiveHost::new(Vec::new(), false);
    COUNT.with(|c| c.set(Some(0)));
    let result = vm::run(&ws, main, vec![], &mut host, Limits::default());
    let bytes = COUNT.with(|c| c.replace(None).unwrap());
    assert_eq!(result.unwrap(), Value::Int(n as i64));
    bytes
}

fn assert_linear(body: &str) {
    let small = allocations(1_000, body);
    let large = allocations(2_000, body);
    assert!(
        large < small * 3,
        "allocation bytes: n=1000: {small}; n=2000: {large}"
    );
}

#[test]
fn block_aliases_release_nested_lists() {
    for body in [
        "if true { const alias = items }",
        "if false {} else if true { const alias = Some(items) }",
        "if true { const alias = Wrap(items) }",
        "if true { const alias = Box { value: items } }",
        "while true { const alias = items\n break }",
        "for x in [items, items] { const alias = x\n continue }",
        "for x in [items] { const alias = x\n break }",
    ] {
        assert_linear(body);
    }
}

#[test]
fn inner_loop_exit_keeps_outer_bindings_live() {
    let ws = checked(
        r#"module t
function main() -> I64
{
 var total = 0
 for item in [[1], [2]] {
  match Some(item) {
   Some(value) => {
    for other in [[9], [8]] {
     if other[0] == 9 { continue }
     break
    }
    total = total + value[0] + item[0]
   }
   None => {}
  }
 }
 return total
}
"#,
    );
    let mut host = LiveHost::new(vec![], false);
    assert_eq!(
        vm::run(
            &ws,
            ws.lookup("t", "main").unwrap(),
            vec![],
            &mut host,
            Limits::default()
        )
        .unwrap(),
        Value::Int(6)
    );
}

#[test]
fn integer_match_loop_stays_within_instruction_budget() {
    // The compiler before CHANGE.diff compiled this loop body to more instructions.
    // Count the instructions of one pass in the compiled function, so the test does not
    // depend on the step limit or on host load.
    let ws = checked(
        r#"module t
function main() -> I64
{
 var i = 0
 var sum = 0
 while i < 1000 {
  match Some(i) {
   Some(value) => { sum = sum + value }
   None => {}
  }
  i = i + 1
 }
 return sum
}
"#,
    );
    let main = ws.lookup("t", "main").unwrap();
    let chunk = ws.chunk(main).unwrap();
    // The loop starts at the target of its one backward jump and ends at the jump.
    let backward: Vec<(usize, usize)> = chunk
        .code
        .iter()
        .enumerate()
        .filter_map(|(at, op)| match *op {
            // Where native code exists, a number loop closes with `JumpNative`.
            Op::Jump(target) | Op::JumpNative(target) if target as usize <= at => {
                Some((target as usize, at))
            }
            _ => None,
        })
        .collect();
    assert_eq!(backward.len(), 1, "{:#?}", chunk.code);
    let (start, end) = backward[0];
    let pass = end - start + 1;
    assert!(pass <= 16, "one pass runs {pass} instructions");
    let mut host = LiveHost::new(vec![], false);
    let result = vm::run(
        &ws,
        main,
        vec![],
        &mut host,
        Limits {
            max_steps: None,
            ..Limits::default()
        },
    );
    assert_eq!(result, Ok(Value::Int(499_500)));
}
