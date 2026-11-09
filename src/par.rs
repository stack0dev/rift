/// The stack of a checker or daemon thread. Nesting limits in the parser keep recursion
/// far below this; the size is a margin.
pub const STACK_BYTES: usize = 16 << 20;

/// Maps `f` over `items` on up to `threads` scoped threads, keeping input order.
pub fn par_map<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    f: impl Fn(usize, &T) -> R + Sync,
) -> Vec<R> {
    if threads <= 1 || items.len() < 256 {
        return items.iter().enumerate().map(|(i, x)| f(i, x)).collect();
    }
    let chunk = items.len().div_ceil(threads);
    let mut out: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    std::thread::scope(|s| {
        for (ci, (input, output)) in items.chunks(chunk).zip(out.chunks_mut(chunk)).enumerate() {
            let f = &f;
            std::thread::Builder::new()
                .stack_size(STACK_BYTES)
                .spawn_scoped(s, move || {
                    for (j, (x, slot)) in input.iter().zip(output.iter_mut()).enumerate() {
                        *slot = Some(f(ci * chunk + j, x));
                    }
                })
                .expect("cannot start a checker thread");
        }
    });
    out.into_iter()
        .map(|r| r.expect("every slot is filled"))
        .collect()
}

pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}
