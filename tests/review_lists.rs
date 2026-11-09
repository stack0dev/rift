//! Tests for defects found in the list review.

mod common;

use common::*;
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

#[test]
fn branch_jumps_make_the_following_statement_unreachable() {
    let mut missing = Vec::new();
    for branches in [
        "if flag {\n      break\n    } else {\n      continue\n    }",
        "match item {\n      Some(_) => break\n      None => continue\n    }",
    ] {
        let src = format!(
            "module t\n\nfunction main(flag: Bool, item: Option<I64>) -> Unit\n{{\n  for _ in [1] {{\n    {branches}\n    const _ = 42\n  }}\n}}\n"
        );
        if !codes(&src).contains(&"RET002") {
            missing.push(src);
        }
    }
    assert!(missing.is_empty(), "missing RET002: {missing:#?}");
}

#[test]
fn hidden_for_slots_must_not_wrap() {
    // Each loop needs two hidden slots. No named locals are needed.
    let src = format!(
        "module t\n\nfunction main() -> Unit\n{{\n{}}}\n",
        "  for _ in [0] {\n  }\n".repeat(32_768)
    );
    let ws = build(&[("t.rift", &src)]);
    // A size diagnostic is also a valid result. A clean check must be safe to run.
    if !ws.errors().is_empty() {
        return;
    }
    let mut host = LiveHost::new(Vec::new(), false);
    assert_eq!(
        vm::run(
            &ws,
            ws.lookup("t", "main").unwrap(),
            vec![],
            &mut host,
            Limits::default()
        )
        .unwrap(),
        Value::Unit
    );
}

fn growth_allocations(n: usize, loop_body: &str) -> usize {
    let src = format!(
        "module t\n\nfunction main() -> I64\n{{\n  var items: List<I64> = []\n  var i = 0\n  while i < {n} {{\n    for _ in items {{\n      {loop_body}\n    }}\n    items = list_push<I64>(items, i)\n    i = i + 1\n  }}\n  return list_length<I64>(items)\n}}\n"
    );
    let ws = checked(&src);
    let main = ws.lookup("t", "main").unwrap();
    ws.chunk(main).unwrap();
    let mut host = LiveHost::new(Vec::new(), false);
    COUNT.with(|c| c.set(Some(0)));
    let result = vm::run(&ws, main, vec![], &mut host, Limits::default());
    let allocated = COUNT.with(|c| c.replace(None).unwrap());
    assert_eq!(result.unwrap(), Value::Int(n as i64));
    allocated
}

#[test]
fn finished_for_loop_does_not_force_quadratic_pushes() {
    // Each inner loop exits at once. Doubling the push count should use O(n) bytes.
    let small = growth_allocations(1_000, "break");
    let large = growth_allocations(2_000, "break");
    assert!(
        large < small * 3,
        "allocation bytes: n=1000: {small}; n=2000: {large}"
    );
}
