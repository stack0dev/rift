//! Tests for the independent map review.
mod common;

use common::*;
use rift::host::LiveHost;
use rift::value::Value;
use rift::vm::{self, Limits};

/// The review found that `Map<Key, I64>` with `Key = nominal F64` checks clean in a
/// signature. Interfaces are resolved without reading other interfaces, so a nominal
/// key is checked where a map is created; the guide says so. No map with such a key
/// can exist: creating one is an error.
#[test]
fn nominal_map_keys_are_checked_where_a_map_is_created() {
    for inner in ["F64", "List<I64>", "Option<I64>"] {
        let src = format!(
            "module t\ntype Key = nominal {inner}\nfunction size(m: Map<Key, I64>) -> I64 {{\n return map_size<Key, I64>(m)\n}}\nfunction make() -> Map<Key, I64> {{\n return map_empty<Key, I64>()\n}}\n"
        );
        let ws = build(&[("t.rift", &src)]);
        let found: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| d.code == "TYP013")
            .collect();
        assert_eq!(found.len(), 1, "{inner}: {:?}", normalized(&ws));
        assert_eq!(found[0].symbol.as_deref(), Some("make"), "{inner}");
    }
}

#[test]
fn nominal_key_edits_match_cold_checks() {
    for (before, after) in [("I64", "F64"), ("F64", "I64")] {
        let src = format!(
            "module t\ntype Inner = nominal {before}\ntype Key = nominal Inner\nfunction make() -> Map<Key, I64> {{\n return map_empty<Key, I64>()\n}}\n"
        );
        let mut ws = build(&[("t.rift", &src)]);
        let id = ws.lookup("t", "Inner").unwrap();
        ws.replace_def(id, format!("type Inner = nominal {after}\n"));
        assert_eq!(normalized(&ws), normalized(&cold_rebuild(&ws)));
        assert_eq!(
            diags_of(&ws).iter().any(|d| d.code == "TYP013"),
            after == "F64"
        );
    }
}

#[test]
fn maps_with_nan_values_are_not_equal() {
    let src = "module t\nfunction main() -> Bool {\n const m = map_set<I64, F64>(map_empty<I64, F64>(), 1, 0.0 / 0.0)\n return m == m\n}\n";
    let ws = build(&[("t.rift", src)]);
    assert!(ws.errors().is_empty(), "{:?}", normalized(&ws));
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
        Value::Bool(false)
    );
}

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

fn growth_allocations(n: usize, update: &str) -> usize {
    let src = format!(
        "module t\nfunction main() -> I64 {{\n var m = map_empty<I64, I64>()\n var i = 0\n while i < {n} {{\n  {update}\n  i = i + 1\n }}\n return map_size<I64, I64>(m)\n}}\n"
    );
    let ws = build(&[("t.rift", &src)]);
    assert!(ws.errors().is_empty(), "{:?}", normalized(&ws));
    let main = ws.lookup("t", "main").unwrap();
    ws.chunk(main).unwrap();
    let mut host = LiveHost::new(Vec::new(), false);
    COUNT.with(|c| c.set(Some(0)));
    let result = vm::run(&ws, main, vec![], &mut host, Limits::default());
    let bytes = COUNT.with(|c| c.replace(None).unwrap());
    assert_eq!(result.unwrap(), Value::Int(n as i64));
    bytes
}

#[test]
fn map_update_with_size_read_has_linear_allocation_growth() {
    let control = "m = map_set<I64, I64>(m, i, i)";
    let small_control = growth_allocations(1000, control);
    let large_control = growth_allocations(2000, control);
    assert!(large_control < small_control * 3);
    let update = "m = map_set<I64, I64>(m, i, map_size<I64, I64>(m))";
    let small = growth_allocations(1000, update);
    let large = growth_allocations(2000, update);
    assert!(
        large < small * 3,
        "allocated bytes: n=1000: {small}; n=2000: {large}; control: {small_control}, {large_control}"
    );
}
