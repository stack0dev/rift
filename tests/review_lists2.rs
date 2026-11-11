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

fn allocations(n: usize, body: &str) -> usize {
    let src = format!(
        "module t\n\nfunction main() -> I64\n{{\n  var items: List<I64> = []\n  var i = 0\n  while i < {n} {{\n    {body}\n    items = list_push<I64>(items, i)\n    i = i + 1\n  }}\n  return list_length<I64>(items)\n}}\n"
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
fn finished_for_binding_releases_its_list() {
    // The list slot is cleared, but the out-of-scope loop variable still owns items.
    assert_linear("for item in [items] {\n      const _ = list_length<I64>(item)\n    }");
}

#[test]
fn finished_match_binding_releases_its_list() {
    assert_linear(
        "match Some(items) {\n      Some(item) => { const _ = list_length<I64>(item) }\n      None => {}\n    }",
    );
}

#[test]
fn break_from_match_releases_its_binding() {
    assert_linear(
        "while true {\n      match Some(items) {\n        Some(item) => {\n          const _ = list_length<I64>(item)\n          break\n        }\n        None => break\n      }\n    }",
    );
}

#[test]
fn continue_from_match_releases_its_binding() {
    assert_linear(
        "for _ in [0] {\n      match Some(items) {\n        Some(item) => {\n          const _ = list_length<I64>(item)\n          continue\n        }\n        None => continue\n      }\n    }",
    );
}

#[test]
fn nested_hidden_slots_release_lists() {
    assert_linear(
        "for _ in [0] {\n      for _ in items { break }\n      match Some(items) {\n        Some(_) => continue\n        None => break\n      }\n    }",
    );
}

#[test]
fn exit_handles_wildcards_else_if_and_nested_loops() {
    for branch in [
        "if flag { break } else if flag { continue } else { return 1 }",
        "match item { Some(_) => break\n _ => continue }",
        "if flag { while flag { break }\n continue } else { break }",
    ] {
        let src = format!(
            "module t\nfunction f(flag: Bool, item: Option<I64>) -> I64\n{{\n while flag {{\n {branch}\n const _ = 0\n }}\n return 0\n}}\n"
        );
        assert!(codes(&src).contains(&"RET002"), "{src}\n{:?}", codes(&src));
    }
    for branch in [
        "if flag { return 1 } else if flag { return 2 } else { return 3 }",
        "match item { Some(_) => return 1\n _ => return 2 }",
        "while flag { if flag { break } else { continue } }\n return 1",
        "while flag { match item { Some(_) => break\n _ => continue } }\n return 1",
    ] {
        let src = format!(
            "module t\nfunction f(flag: Bool, item: Option<I64>) -> I64\n{{\n {branch}\n}}\n"
        );
        checked(&src);
    }
}

#[test]
fn record_takes_preserve_aliases_and_field_order() {
    let ws = checked(
        r#"module t

type Pair = record { first: List<I64>, second: List<I64> }

function main() -> I64
{
  var items = [7]
  var i = 0
  while i < 3 {
    const pair = Pair { second: items, first: [i] }
    items = list_push<I64>(items, i)
    if list_length<I64>(pair.second) != i + 1 { return -1 }
    if pair.first[0] != i { return -2 }
    i = i + 1
  }
  return list_length<I64>(items)
}
"#,
    );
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
        Value::Int(4)
    );
}

#[test]
fn return_through_ensures_releases_loop_and_match_slots() {
    let ws = checked(
        r#"module t

function make() -> List<I64>
ensures list_length<I64>(result) == 3
{
  for item in [[1, 2, 3]] {
    match Some(item) {
      Some(value) => return value
      None => continue
    }
  }
  return [0, 0, 0]
}

function main() -> List<I64>
{
  return make()
}
"#,
    );
    let mut host = LiveHost::new(Vec::new(), false);
    let value = vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        vec![],
        &mut host,
        Limits::default(),
    )
    .unwrap();
    let Value::List(mut items) = value else {
        panic!("expected a list")
    };
    let address = items.as_ptr();
    // view_mut copies a shared list. A completed call must leave no extra owner.
    let _ = items.view_mut();
    assert_eq!(items.as_ptr(), address);
    assert_eq!(items.len(), 3);
}
