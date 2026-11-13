// The Rust version of rift/tasks.rift: 64 OS threads, each a loop of 16 million
// integer steps, joined in order. It has no setting for the number of threads.

fn work(seed: i64, n: i64) -> i64 {
    let mut total = seed;
    let mut i = 0;
    while i < n {
        total = (total + i * 7) % 1000000007;
        i += 1;
    }
    total
}

fn main() {
    let total = std::thread::scope(|s| {
        let handles: Vec<_> = (0..64)
            .map(|k| s.spawn(move || work(k, 16000000)))
            .collect();
        let mut total = 0;
        for h in handles {
            total = (total + h.join().unwrap()) % 1000000007;
        }
        total
    });
    println!("{total}");
}
