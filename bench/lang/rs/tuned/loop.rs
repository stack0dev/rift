fn main() {
    // The full nonnegative sum fits in i64.
    let mut total = 0_i64;
    for i in 0..100_000_000_i64 {
        total += i * 7;
    }
    println!("{}", total % 1_000_000_007);
}
