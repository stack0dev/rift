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

/// How long `par_map_slow` works alone. Starting a thread takes tens of microseconds.
const ALONE: Duration = Duration::from_millis(1);

/// Maps `f` over `items`, keeping input order, for an `f` whose time varies by item from a
/// microsecond to many milliseconds: running a definition's examples, or proving its
/// sites. The calling thread starts alone and calls up to `threads - 1` others only for
/// the items left after `ALONE`, so short work costs no thread.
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
    if done < items.len() {
        let rest = &items[done..];
        let chunks = par_map_chunks(rest, threads, 0, 1, || (), |_, i, x| f(done + i, x));
        out.extend(chunks.into_iter().flatten());
    }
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
}
