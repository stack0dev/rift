fn main() {
    let n: usize = 5_000_000;
    let mut composite = vec![false; n + 1];
    let mut count: i64 = 0;
    for p in 2..=n {
        if !composite[p] {
            count += 1;
            let mut m = p * p;
            while m <= n {
                composite[m] = true;
                m += p;
            }
        }
    }
    println!("{count}");
}
