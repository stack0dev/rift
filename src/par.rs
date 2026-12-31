use std::panic::resume_unwind;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{Builder, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

/// The stack of a checker or daemon thread. Nesting limits in the parser keep recursion
/// far below this; the size is a margin.
pub const STACK_BYTES: usize = 16 << 20;

/// Starts up to `n` threads that run `work`, and fewer when the system refuses one. The
/// caller runs `work` too, which takes items until none is left, so every item is done
/// with any number of helpers.
fn start_helpers<'scope, R: Send + 'scope>(
    s: &'scope Scope<'scope, '_>,
    n: usize,
    work: &'scope (impl Fn() -> R + Sync),
) -> Vec<ScopedJoinHandle<'scope, R>> {
    (0..n)
        .map_while(|_| {
            #[cfg(test)]
            if tests::REFUSE.get() {
                return None;
            }
            Builder::new()
                .stack_size(STACK_BYTES)
                .spawn_scoped(s, work)
                .ok()
        })
        .collect()
}

/// Runs `a` on a thread of its own while the caller runs `b`, or both on the caller when
/// the system refuses the thread, and returns the results of both.
pub fn both<A: Send, B>(a: impl Fn() -> A + Sync, b: impl FnOnce() -> B) -> (A, B) {
    std::thread::scope(|s| {
        let helper = start_helpers(s, 1, &a).pop();
        let from_b = b();
        let from_a = match helper {
            Some(helper) => helper.join().unwrap_or_else(|e| resume_unwind(e)),
            None => a(),
        };
        (from_a, from_b)
    })
}

/// Maps `f` over `items` on up to `threads` scoped threads, keeping input order.
pub fn par_map<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    f: impl Fn(usize, &T) -> R + Sync,
) -> Vec<R> {
    if threads <= 1 || items.len() < 256 {
        return items.iter().enumerate().map(|(i, x)| f(i, x)).collect();
    }
    let chunks = par_map_chunks(items, threads, 256, 64, || (), |_, i, x| f(i, x));
    let mut out = Vec::with_capacity(items.len());
    for chunk in chunks {
        out.extend(chunk);
    }
    out
}

/// How long `par_map_slow` works alone. Starting a thread takes about 20 microseconds.
const ALONE: Duration = Duration::from_micros(100);

/// How many threads `par_map_slow` starts after `ALONE`, and how long it works with them
/// before it starts the others. A check has several short steps of this kind, and the
/// system time of a thread for each core in each of them is more than the threads save.
const FIRST_HELPERS: usize = 7;
const WITH_FIRST: Duration = Duration::from_millis(1);

/// The work that one of the first helpers is started for. Its start, its stack, and its
/// end take about 100 microseconds of processor time, and the caller goes on meanwhile.
/// With a helper for each 150 microseconds, `rift check` of `examples/kv` took 15% more
/// processor time than with this, and ended no sooner.
const WORK_OF_A_HELPER: Duration = Duration::from_micros(500);

/// How many of the first helpers are worth a thread for the `left` items after `done`
/// items, which took `alone`. At least one, because an item left can take much longer than
/// those before it, and with no helper the items after it would wait for its end.
fn first_helpers(alone: Duration, done: usize, left: usize) -> usize {
    let work = alone.as_nanos() * left as u128 / done.max(1) as u128;
    let worth = work / WORK_OF_A_HELPER.as_nanos();
    worth.clamp(1, FIRST_HELPERS as u128) as usize
}

/// Maps `f` over `items`, keeping input order, for an `f` whose time varies by item from a
/// microsecond to many milliseconds: running a definition's examples, or proving its
/// sites. The calling thread starts alone and calls up to `threads - 1` others only for
/// the items left after `ALONE`, first as many as the time so far says they are worth
/// (`first_helpers`), so work shorter than that costs no thread. Items that take longer than those
/// before them get the others after `WITH_FIRST`.
pub fn par_map_slow<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    f: impl Fn(usize, &T) -> R + Sync,
) -> Vec<R> {
    let start = Instant::now();
    let mut out = Vec::with_capacity(items.len());
    for (i, x) in items.iter().enumerate() {
        if threads > 1 && items.len() - i > 1 && start.elapsed() >= ALONE {
            break;
        }
        out.push(f(i, x));
    }
    let done = out.len();
    let left = items.len() - done;
    if left == 0 {
        return out;
    }
    let worth = first_helpers(start.elapsed(), done, left);
    let next = AtomicUsize::new(done);
    let take = || {
        let i = next.fetch_add(1, Ordering::Relaxed);
        items.get(i).map(|x| (i, f(i, x)))
    };
    let work = || std::iter::from_fn(take).collect::<Vec<_>>();
    let mut found: Vec<Option<R>> = Vec::new();
    found.resize_with(left, || None);
    std::thread::scope(|s| {
        let helpers = threads.min(left) - 1;
        let first = helpers.min(worth);
        let mut started = start_helpers(s, first, &work);
        let mut others = helpers - first;
        let start = Instant::now();
        while let Some((i, r)) = take() {
            found[i - done] = Some(r);
            if others > 0 && start.elapsed() >= WITH_FIRST {
                started.extend(start_helpers(s, std::mem::take(&mut others), &work));
            }
        }
        for helper in started {
            let results = helper.join().unwrap_or_else(|e| resume_unwind(e));
            for (i, r) in results {
                found[i - done] = Some(r);
            }
        }
    });
    out.extend(found.into_iter().map(|r| r.expect("each item was taken")));
    out
}

/// Maps `f` over `items` on up to `threads` scoped threads once `items.len() >= min_items`,
/// capping workers so each gets at least `min_per_thread` items and using dynamic tile
/// claiming so fast cores absorb load from slower cores. Returns one `Vec<R>` per tile in
/// input order.
pub fn par_map_chunks<T: Sync, S, R: Send>(
    items: &[T],
    threads: usize,
    min_items: usize,
    min_per_thread: usize,
    init: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> R + Sync,
) -> Vec<Vec<R>> {
    let workers = if threads <= 1 || items.len() < min_items {
        1
    } else {
        threads.min(items.len() / min_per_thread.max(1)).max(1)
    };
    if workers <= 1 {
        let mut scratch = init();
        let mut out = Vec::with_capacity(items.len());
        for (i, x) in items.iter().enumerate() {
            out.push(f(&mut scratch, i, x));
        }
        return vec![out];
    }
    let n_tiles = (workers * 4).min(items.len());
    let tile_size = items.len().div_ceil(n_tiles);
    let n_tiles = items.len().div_ceil(tile_size);
    let next = AtomicUsize::new(0);
    let out: Vec<Mutex<Vec<R>>> = (0..n_tiles).map(|_| Mutex::new(Vec::new())).collect();
    let work = || {
        let mut scratch = init();
        loop {
            let ti = next.fetch_add(1, Ordering::Relaxed);
            if ti >= n_tiles {
                break;
            }
            let base = ti * tile_size;
            let end = (base + tile_size).min(items.len());
            let mut local = Vec::with_capacity(end - base);
            for (j, x) in items[base..end].iter().enumerate() {
                local.push(f(&mut scratch, base + j, x));
            }
            *out[ti].lock().unwrap_or_else(|e| e.into_inner()) = local;
        }
    };
    std::thread::scope(|s| {
        start_helpers(s, workers - 1, &work);
        work();
    });
    out.into_iter()
        .map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
        .collect()
}

/// Mutates every element of `items` in place on up to `threads` scoped threads using
/// dynamic tile claiming, returning one summary `R` per worker.
pub fn par_chunks_mut<T: Send, R: Send + Default>(
    items: &mut [T],
    threads: usize,
    min_per_thread: usize,
    f: impl Fn(usize, &mut [T], &mut R) + Sync,
) -> Vec<R> {
    let workers = if threads <= 1 || items.len() < 256 {
        1
    } else {
        threads.min(items.len() / min_per_thread.max(1)).max(1)
    };
    if workers <= 1 {
        let mut acc = R::default();
        f(0, items, &mut acc);
        return vec![acc];
    }
    let n_tiles = (workers * 4).min(items.len());
    let tile_size = items.len().div_ceil(n_tiles);
    let queue = Mutex::new((0usize, items.chunks_mut(tile_size)));
    let run_worker = || {
        let mut acc = R::default();
        loop {
            let next = {
                let mut g = queue.lock().unwrap_or_else(|e| e.into_inner());
                let slice = g.1.next();
                match slice {
                    Some(s) => {
                        let base = g.0;
                        g.0 += s.len();
                        Some((base, s))
                    }
                    None => None,
                }
            };
            let Some((base, slice)) = next else { break };
            f(base, slice, &mut acc);
        }
        acc
    };
    let mut results = Vec::with_capacity(workers);
    std::thread::scope(|s| {
        let handles = start_helpers(s, workers - 1, &run_worker);
        results.push(run_worker());
        for h in handles {
            results.push(h.join().expect("checker thread panicked"));
        }
    });
    results
}

/// Mutates two equal-length slices in place on up to `threads` scoped threads using
/// dynamic tile claiming.
pub fn par_zip2_mut<A: Send, B: Send>(
    a: &mut [A],
    b: &mut [B],
    threads: usize,
    min_per_thread: usize,
    f: impl Fn(usize, &mut [A], &mut [B]) + Sync,
) {
    assert_eq!(a.len(), b.len());
    let workers = if threads <= 1 || a.len() < 256 {
        1
    } else {
        threads.min(a.len() / min_per_thread.max(1)).max(1)
    };
    if workers <= 1 {
        f(0, a, b);
        return;
    }
    let n_tiles = (workers * 4).min(a.len());
    let tile_size = a.len().div_ceil(n_tiles);
    let queue = Mutex::new((0usize, a.chunks_mut(tile_size), b.chunks_mut(tile_size)));
    let run_worker = || loop {
        let next = {
            let mut g = queue.lock().unwrap_or_else(|e| e.into_inner());
            match (g.1.next(), g.2.next()) {
                (Some(ca), Some(cb)) => {
                    let base = g.0;
                    g.0 += ca.len();
                    Some((base, ca, cb))
                }
                _ => None,
            }
        };
        let Some((base, ca, cb)) = next else { break };
        f(base, ca, cb);
    };
    std::thread::scope(|s| {
        start_helpers(s, workers - 1, &run_worker);
        run_worker();
    });
}

/// The bytes of source that parsing, or checking the bodies in it, gives each thread at
/// least. Either takes about 10 ns a byte, so this is about 0.6 ms of work.
const SOURCE_PER_THREAD: usize = 64 << 10;

/// How many of `threads` threads work on `bytes` bytes of source.
pub fn threads_for_source(bytes: usize, threads: usize) -> usize {
    threads.min(bytes / SOURCE_PER_THREAD).max(1)
}

pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// Whether the system refuses each thread that this one starts.
        pub(super) static REFUSE: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn the_calling_thread_does_every_item_when_the_system_refuses_a_thread() {
        REFUSE.set(true);
        let items: Vec<usize> = (0..1000).collect();
        let expected: Vec<usize> = (1..1001).collect();
        let slow = par_map_slow(&items[..20], 4, |_, &x| {
            std::thread::sleep(ALONE);
            x + 1
        });
        assert_eq!(slow, expected[..20]);
        assert_eq!(par_map(&items, 4, |_, &x| x + 1), expected);

        let mut a = items.clone();
        let counts = par_chunks_mut(&mut a, 4, 1, |_, chunk, n: &mut usize| {
            chunk.iter_mut().for_each(|x| *x += 1);
            *n += chunk.len();
        });
        assert_eq!((&a, counts), (&expected, vec![1000]));

        let (mut a, mut b) = (items.clone(), items);
        par_zip2_mut(&mut a, &mut b, 4, 1, |_, a, b| {
            a.iter_mut().chain(b).for_each(|x| *x += 1);
        });
        assert_eq!((&a, &b), (&expected, &expected));
    }

    #[test]
    fn the_first_helpers_are_as_many_as_the_work_left_is_worth() {
        let us = Duration::from_micros;
        // 10 items of 40 microseconds are left, then 13, then 100.
        assert_eq!(first_helpers(us(120), 3, 10), 1);
        assert_eq!(first_helpers(us(120), 3, 26), 2);
        assert_eq!(first_helpers(us(120), 3, 100), FIRST_HELPERS);
        // The time passed before the first item.
        assert_eq!(first_helpers(us(200), 0, 5), 2);
    }

    #[test]
    fn items_that_take_longer_than_the_first_ones_get_helpers_too() {
        let ids = par_map_slow(&[0, 1, 40, 40, 40, 40], 4, |_, &ms| {
            std::thread::sleep(ALONE + Duration::from_millis(ms));
            std::thread::current().id()
        });
        let others = ids.iter().filter(|id| **id != ids[0]).count();
        assert!(others > 0, "the calling thread did every item");
    }

    #[test]
    fn both_works_are_done_when_the_system_refuses_the_thread() {
        for refuse in [false, true] {
            REFUSE.set(refuse);
            let caller = std::thread::current().id();
            let (a, b) = both(|| std::thread::current().id(), || 2);
            assert_eq!((a == caller, b), (refuse, 2));
        }
    }
}
