//! Tests for the Thin and record update review.
mod common;

use common::{build, diags_of};
use rift::host::LiveHost;
use rift::thin::Thin;
use rift::value::{Fields, Value};
use rift::vm::{self, Limits};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

// Track the allocation that contains one test element. Other tests can allocate.
struct TrackingAllocator;
static WATCH: AtomicUsize = AtomicUsize::new(0);
#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;
unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let watched = WATCH.load(Ordering::SeqCst);
        if watched >= ptr as usize && watched - (ptr as usize) < layout.size() {
            WATCH.store(0, Ordering::SeqCst);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn run(items: &str) -> String {
    let src = format!("module t\n\n{items}");
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    )
    .unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

#[test]
fn review_shared_record_nan_is_not_equal() {
    // The Rust value API compares records, although Rift source rejects `==` on records.
    let a = Value::Record(Fields::from(vec![Value::F64(f64::NAN)]));
    let shared = a.clone();
    let separate = Value::Record(Fields::from(vec![Value::F64(f64::NAN)]));
    assert_ne!(a, separate);
    assert_ne!(a, shared, "sharing must not change field equality");
}

#[test]
fn review_thin_frees_allocation_when_element_drop_panics() {
    struct Panics(u8);
    impl Drop for Panics {
        fn drop(&mut self) {
            panic!("element destructor: {}", self.0);
        }
    }
    let thin = Thin::new(false, [Panics(1)]);
    WATCH.store(thin.as_slice().as_ptr() as usize, Ordering::SeqCst);
    let result = std::panic::catch_unwind(|| drop(thin));
    let remaining = WATCH.swap(0, Ordering::SeqCst);
    assert!(result.is_err());
    assert_eq!(
        remaining, 0,
        "Thin leaked its allocation after an element destructor panicked"
    );
}

#[test]
fn review_updates_preserve_all_shared_records() {
    assert_eq!(
        run(r#"
type Item = record { x: I64, y: I64 }
function main() -> Unit effects { io } {
  const a = Item { x: 1, y: 2 }
  const saved = a
  const xs = [a]
  const m = map_set<Text, Item>(map_empty<Text, Item>(), "a", a)
  const f = fn() -> I64 { return a.x }
  const b = Item { ..a, y: a.x, x: a.y }
  print(text_of_int(saved.x) + text_of_int(xs[0].x) + text_of_int(f()))
  match map_get<Text, Item>(m, "a") {
    Some(old) => {
      const changed = Item { ..old, x: 9 }
      print(text_of_int(old.x) + text_of_int(changed.x))
    }
    None => print("missing")
  }
  print(text_of_int(b.x) + text_of_int(b.y))
}
"#),
        "111\n19\n21\n"
    );
}

#[test]
fn review_thin_aligned_and_zero_sized_elements() {
    #[repr(align(4096))]
    struct Aligned(u8);
    #[repr(align(4096))]
    struct Zero;
    let mut t = Thin::new(true, [Aligned(7), Aligned(9)]);
    assert_eq!(t.as_slice().as_ptr() as usize % 4096, 0);
    t.get_mut().unwrap()[0].0 = 3;
    assert_eq!(t.as_slice()[0].0, 3);
    assert_eq!(t.as_slice()[1].0, 9);
    let z = Thin::new(true, [Zero, Zero]);
    assert_eq!(z.as_slice().len(), 2);
    assert_eq!(z.as_slice().as_ptr() as usize % 4096, 0);
    assert!(z.flag());
    let empty = Thin::<Aligned>::new(false, []);
    assert_eq!(empty.as_slice().as_ptr() as usize % 4096, 0);
}

#[test]
fn review_deep_shared_values_drop_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut v = Value::Unit;
            for _ in 0..100_000 {
                v = Value::Record(Fields::from(vec![v]));
            }
            let copy = v.clone();
            drop(v);
            drop(copy);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn review_thin_rejects_wrong_iterator_lengths_and_drops_items() {
    use std::sync::Arc;
    struct Count(Arc<AtomicUsize>);
    impl Drop for Count {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    struct Wrong {
        values: std::vec::IntoIter<Count>,
        claimed: usize,
    }
    impl Iterator for Wrong {
        type Item = Count;
        fn next(&mut self) -> Option<Count> {
            self.values.next()
        }
        fn size_hint(&self) -> (usize, Option<usize>) {
            (self.claimed, Some(self.claimed))
        }
    }
    impl ExactSizeIterator for Wrong {}
    for (actual, claimed) in [(2, 3), (3, 2), (1, 0)] {
        let count = Arc::new(AtomicUsize::new(0));
        let values = (0..actual)
            .map(|_| Count(count.clone()))
            .collect::<Vec<_>>()
            .into_iter();
        assert!(std::panic::catch_unwind(|| Thin::new(false, Wrong { values, claimed })).is_err());
        assert_eq!(count.load(Ordering::SeqCst), actual);
    }
}

#[test]
fn review_thin_rejects_lengths_with_flag_bit() {
    struct Huge(usize);
    impl Iterator for Huge {
        type Item = ();
        fn next(&mut self) -> Option<()> {
            panic!("must reject length before iteration")
        }
        fn size_hint(&self) -> (usize, Option<usize>) {
            (self.0, Some(self.0))
        }
    }
    impl ExactSizeIterator for Huge {}
    for len in [1usize << (usize::BITS - 1), usize::MAX] {
        let panic = std::panic::catch_unwind(|| Thin::new(false, Huge(len))).unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"array too large"));
    }
}
