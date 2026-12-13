fn main() {
    let mut total = 0_i64;
    for i in 0..100_000_000_i64 {
        // The increment is smaller than the modulus, so subtract at most once.
        total += i * 7;
        if total >= 1_000_000_007 {
            total -= 1_000_000_007;
        }
    }
    println!("{total}");
}
