fn main() {
    let n = 500_000;
    let mut seen = vec![false; n];
    let mut edges = Vec::with_capacity(n);
    let mut seed = 7123_usize;
    let mut next = || {
        seed = seed * 48271 % 2147483647;
        seed % n
    };
    for i in 0..n {
        edges.push([(i + 1) % n, next(), next()]);
    }
    let mut queue = Vec::with_capacity(n);
    queue.push(0);
    seen[0] = true;
    let (mut head, mut total) = (0, 0);
    while head < queue.len() {
        let node = queue[head];
        total = (total * 31 + node) % 1_000_000_007;
        for to in edges[node] {
            if !seen[to] {
                seen[to] = true;
                queue.push(to);
            }
        }
        head += 1;
    }
    println!("{head} {total}");
}
