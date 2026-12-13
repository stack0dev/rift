fn main() {
    let mut prev: Vec<usize> = (0..=1024).collect();
    let mut next = prev.clone();
    let (mut count, mut hits, mut seed) = (0, 0, 42_usize);
    for _ in 0..1_000_000 {
        seed = seed * 48271 % 2147483647;
        let key = 1 + seed % 1024;
        if next[key] != key {
            hits += 1;
            next[prev[key]] = next[key];
            prev[next[key]] = prev[key];
        } else if count == 256 {
            let tail = prev[0];
            next[prev[tail]] = 0;
            prev[0] = prev[tail];
            next[tail] = tail;
        } else {
            count += 1;
        }
        next[key] = next[0];
        prev[next[0]] = key;
        next[0] = key;
        prev[key] = 0;
    }
    println!("{hits} {} {}", prev[0], next[0]);
}
