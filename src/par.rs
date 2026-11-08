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
            s.spawn(move || {
                for (j, (x, slot)) in input.iter().zip(output.iter_mut()).enumerate() {
                    *slot = Some(f(ci * chunk + j, x));
                }
            });
        }
    });
    out.into_iter()
        .map(|r| r.expect("every slot is filled"))
        .collect()
}

pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}
