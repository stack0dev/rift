use std::thread;

fn work(first: i64, count: i64) -> i64 {
    let mut total = 0;
    for seed in first..first + count {
        let mut x = seed;
        for _ in 0..250_000 {
            x = (x * 48271) % 2147483647;
        }
        total += x;
    }
    total
}

fn main() {
    let workers: i64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let count = 112 / workers;
    let total = thread::scope(|scope| {
        let jobs: Vec<_> = (0..workers)
            .map(|k| scope.spawn(move || work(1 + k * count, count)))
            .collect();
        jobs.into_iter().map(|job| job.join().unwrap()).sum::<i64>()
    });
    println!("{total}");
}
