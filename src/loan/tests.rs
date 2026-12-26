use super::{BATCH, LOANS, SLOTS, Threaded, finish, held, settle};
use crate::items::Items;
use crate::thin::{One, Thin};
use crate::value::{Callee, Func, Key, Map, Value};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Counts its drops.
#[derive(Clone)]
struct Drops(Arc<AtomicUsize>);

impl Drop for Drops {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn threaded() -> Threaded {
    let t = Threaded::default();
    t.start();
    t
}

fn drops() -> (Arc<AtomicUsize>, Drops) {
    let n = Arc::new(AtomicUsize::new(0));
    (n.clone(), Drops(n))
}

#[test]
fn clones_and_drops_of_a_lent_value_leave_its_count_as_it_is() {
    let _threaded = threaded();
    let a: Thin<u32> = Thin::new(false, [1, 2]);
    let b = a.clone_lent();
    // The handle `a`, and the loan, one of whose references went to `b`.
    assert_eq!(a.count(), 1 + BATCH);
    let more: Vec<_> = (0..100).map(|_| a.clone()).collect();
    assert_eq!(a.count(), 1 + BATCH);
    drop(more);
    drop(b);
    assert_eq!(a.count(), 1 + BATCH);
    assert_eq!(held(), 1);
    settle();
    assert_eq!((a.count(), held()), (1, 0));
}

#[test]
fn a_value_with_a_loan_is_copied_before_a_change_and_changes_in_place_after_it() {
    let _threaded = threaded();
    let mut a: Thin<u32> = Thin::new(false, [1]);
    drop(a.clone_lent());
    assert!(a.get_mut().is_none());
    let mut one = One::new(5);
    drop(one.clone_lent());
    let before = one.as_ptr();
    *one.make_mut() += 1;
    assert_eq!(*one, 6);
    assert_ne!(one.as_ptr(), before);
    settle();
    a.get_mut().expect("the loan ended")[0] = 7;
    let before = one.as_ptr();
    *one.make_mut() += 1;
    assert_eq!((*one, one.as_ptr()), (7, before));
}

#[test]
fn the_last_handle_of_a_lent_value_leaves_the_free_to_the_loan() {
    let _threaded = threaded();
    let (n, d) = drops();
    let a = Thin::new(false, [d]);
    let b = a.clone_lent();
    a.release_each(|_| panic!("the loan has a reference"));
    b.release_each(|_| panic!("the loan has a reference"));
    assert_eq!(n.load(Ordering::SeqCst), 0);
    settle();
    assert_eq!(n.load(Ordering::SeqCst), 1);
}

#[test]
fn a_thread_that_ends_gives_back_its_loans() {
    let _threaded = threaded();
    let (n, d) = drops();
    let a = One::new(d);
    let on = a.clone();
    std::thread::spawn(move || drop(on.clone_lent()))
        .join()
        .unwrap();
    assert_eq!(a.count(), 1);
    drop(a);
    assert_eq!(n.load(Ordering::SeqCst), 1);
}

#[test]
fn a_call_on_a_thread_for_blocking_calls_leaves_no_loan() {
    let _threaded = threaded();
    let a: Thin<u32> = Thin::new(false, [1, 2]);
    let on = a.clone();
    crate::blocking::run_here(Box::new(move || {
        drop(on.clone_lent());
        assert_eq!(held(), 1);
    }));
    assert_eq!((a.count(), held()), (1, 0));
}

#[test]
fn a_value_lent_to_two_threads_is_freed_once_by_the_last_loan() {
    let _threaded = threaded();
    let (n, d) = drops();
    let a = Thin::new(false, [d]);
    let b = a.clone_lent();
    std::thread::spawn(move || {
        let c = b.clone_lent();
        drop((b, c));
        settle();
    })
    .join()
    .unwrap();
    drop(a);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    settle();
    assert_eq!(n.load(Ordering::SeqCst), 1);
}

#[test]
fn a_loan_with_one_reference_left_borrows_again() {
    let _threaded = threaded();
    let a: Thin<u8> = Thin::new(false, *b"abc");
    drop(a.clone_lent());
    // As after 2^40 - 1 clones whose handles other threads gave up.
    LOANS.with_borrow_mut(|t| {
        let loan = t.slots.iter_mut().flatten().next().unwrap();
        // SAFETY: `a` holds the allocation.
        unsafe { (*loan.count).fetch_sub(loan.left - 1, Ordering::Relaxed) };
        loan.left = 1;
    });
    assert_eq!(a.count(), 2);
    let b = a.clone();
    // The count is below `BATCH`, so the clone did not look for the loan.
    assert_eq!(a.count(), 3);
    let c = a.clone_lent();
    assert_eq!(a.count(), 3 + BATCH);
    settle();
    assert_eq!(a.count(), 3);
    drop((a, b, c));
}

#[test]
fn loans_that_lose_their_place_are_given_back_and_free_nothing_before_the_end() {
    let _threaded = threaded();
    let (n, d) = drops();
    let many = SLOTS * 2;
    // The even ones keep a handle, the odd ones have their loan alone.
    let kept: Vec<_> = (0..many)
        .filter_map(|i| {
            let a = Thin::new(false, [d.clone()]);
            drop(a.clone_lent());
            (i % 2 == 0).then_some(a)
        })
        .collect();
    assert_eq!(n.load(Ordering::SeqCst), 0);
    // More values than places: some of the even ones have no loan now.
    assert!(kept.iter().any(|a| a.count() == 1));
    settle();
    assert_eq!(held(), 0);
    assert_eq!(n.load(Ordering::SeqCst), many / 2);
    assert!(kept.iter().all(|a| a.count() == 1));
    drop(kept);
    assert_eq!(n.load(Ordering::SeqCst), many);
    finish();
    LOANS.with_borrow(|t| assert_eq!(t.slots.capacity(), 0));
}

#[test]
fn a_lent_container_drops_what_it_holds_when_its_loan_ends() {
    let _threaded = threaded();
    let inner = Value::text("inner");
    let holders: [fn(Value) -> Value; 4] = [
        |v| Value::List(Items::from(vec![v])),
        |v| Value::Record([v].into()),
        |v| {
            let mut map = Map::default();
            map.make_mut().insert(Key(Value::Int(1)), v);
            Value::Map(map)
        },
        |v| Value::Func(Func::new(Callee::Named(0), vec![v])),
    ];
    for holder in holders {
        let v = holder(inner.clone());
        assert_eq!(inner.count(), Some(2));
        let copy = v.clone_lent();
        drop((v, copy, inner.clone_lent()));
        assert!(inner.count().unwrap() > BATCH);
        settle();
        assert_eq!(inner.count(), Some(1));
    }
}

#[test]
fn a_deep_value_whose_every_part_is_lent_frees_when_its_loans_end() {
    let _threaded = threaded();
    let end = Value::text("end");
    let mut v = end.clone();
    for _ in 0..if cfg!(miri) { 200 } else { 100_000 } {
        v = Value::Record([v].into());
        drop(v.clone_lent());
    }
    drop(v);
    settle();
    assert_eq!(end.count(), Some(1));
}

#[test]
fn threads_that_clone_and_drop_the_same_values_free_each_once() {
    let _threaded = threaded();
    let (n, d) = drops();
    let shared: Vec<_> = (0..8).map(|_| Thin::new(false, [d.clone()])).collect();
    let passes = if cfg!(miri) { 60 } else { 200_000 };
    std::thread::scope(|s| {
        for t in 0..4 {
            let mine = shared.clone();
            s.spawn(move || {
                let mut kept = Vec::new();
                for i in 0..passes {
                    let v = &mine[(i * 7 + t) % mine.len()];
                    // Under Miri threads seldom collide, so some clones take the loan.
                    kept.push(if i % 13 == 0 {
                        v.clone_lent()
                    } else {
                        v.clone()
                    });
                    if kept.len() > 5 {
                        kept.swap_remove(i % 5);
                    }
                    if i % 50 == 0 {
                        settle();
                    }
                }
                drop((kept, mine));
                finish();
            });
        }
        drop(shared);
    });
    // This thread dropped its handles while the others ran, so it can have loans too.
    settle();
    assert_eq!(n.load(Ordering::SeqCst), 8);
}
