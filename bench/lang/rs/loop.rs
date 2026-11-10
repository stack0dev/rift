//! 100 million passes of integer arithmetic, as `bench/lang/rift/loop.rift`.

fn main() {
    let mut total: i64 = 0;
    let mut i: i64 = 0;
    while i < 100_000_000 {
        total = (total + i * 7) % 1_000_000_007;
        i += 1;
    }
    println!("{total}");
}
