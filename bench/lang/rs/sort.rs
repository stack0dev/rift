//! Sort 1 million integers, as `bench/lang/rift/sort.rift`. `sort` is the standard
//! library's stable sort, like Rift's `list_sort`.

fn main() {
    let mut xs: Vec<i64> = Vec::new();
    let mut seed: i64 = 42;
    for _ in 0..1_000_000 {
        seed = seed * 48271 % 2147483647;
        xs.push(seed % 1_000_000);
    }
    xs.sort();
    let mut check: i64 = 0;
    let mut j = 0;
    while j < 1_000_000 {
        check = (check * 31 + xs[j]) % 1_000_000_007;
        j += 1000;
    }
    println!("{} {} {}", xs[0], xs[999_999], check);
}
