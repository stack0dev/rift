//! Primes up to 5 million in a list of Bools, as `bench/lang/rift/sieve.rift`. The list
//! is built by pushing, as the Rift and Go programs do.

fn main() {
    let n: usize = 5_000_000;
    let mut composite: Vec<bool> = Vec::new();
    for _ in 0..=n {
        composite.push(false);
    }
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
