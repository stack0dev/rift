// The Rust version of rift/tree.rift: a tree 12 levels deep where each node starts
// an OS thread for each half and waits for both. Each of the 4,096 leaves is a loop
// of 250,000 steps. It has no setting for the number of threads.

fn work(seed: i64, n: i64) -> i64 {
    let mut total = seed;
    let mut i = 0;
    while i < n {
        total = (total + i * 7) % 1000000007;
        i += 1;
    }
    total
}

fn sum(seed: i64, depth: i64, n: i64) -> i64 {
    if depth == 0 {
        return work(seed, n);
    }
    std::thread::scope(|s| {
        let left = s.spawn(|| sum(seed * 2, depth - 1, n));
        let right = s.spawn(|| sum(seed * 2 + 1, depth - 1, n));
        (left.join().unwrap() + right.join().unwrap()) % 1000000007
    })
}

fn main() {
    println!("{}", sum(1, 12, 250000));
}
