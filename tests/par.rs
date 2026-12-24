//! `par::par_map_slow`: the order of its results and the threads it uses.

mod common;

use rift::par::par_map_slow;
use std::collections::HashSet;
use std::sync::Mutex;
use std::thread::{self, ThreadId};
use std::time::Duration;

/// Longer than `par_map_slow` works alone.
const SLOW: Duration = Duration::from_millis(2);

#[test]
fn slow_items_run_once_each_on_several_threads_and_keep_their_order() {
    let threads = Mutex::new(HashSet::new());
    let items: Vec<usize> = (0..40).collect();
    let out = common::bounded("the threads of `par_map_slow`", || {
        par_map_slow(&items, 4, |i, &x| {
            threads.lock().unwrap().insert(thread::current().id());
            thread::sleep(SLOW);
            (i, x * 2)
        })
    });
    let expected: Vec<(usize, usize)> = items.iter().map(|&x| (x, x * 2)).collect();
    assert_eq!(out, expected);
    assert!(threads.lock().unwrap().len() > 1);
}

#[test]
fn one_thread_or_one_item_starts_no_other() {
    let me = thread::current().id();
    for (n, threads) in [(5, 1), (1, 4), (0, 4)] {
        let out: Vec<ThreadId> = common::bounded("the threads of `par_map_slow`", || {
            par_map_slow(&vec![(); n], threads, |_, ()| {
                thread::sleep(SLOW);
                thread::current().id()
            })
        });
        assert_eq!(out, vec![me; n]);
    }
}
