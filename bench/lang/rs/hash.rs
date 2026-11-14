// The hash benchmark: the same program as bench/lang/rift/hash.rift, standard library
// only. SHA-256 is written out with shifts, as the Rift program writes it.

const SIZE: usize = 16777216;

fn buffer() -> Vec<u8> {
    let mut b = Vec::new();
    for i in 0..SIZE {
        b.push((i * 31 + (i >> 8)) as u8);
    }
    b
}

fn fnv1a(b: &[u8]) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for &x in b {
        h = (h ^ x as u64).wrapping_mul(1099511628211);
    }
    h
}

const K: [u32; 64] = [1116352408, 1899447441, 3049323471, 3921009573, 961987163, 1508970993, 2453635748, 2870763221, 3624381080, 310598401, 607225278, 1426881987, 1925078388, 2162078206, 2614888103, 3248222580, 3835390401, 4022224774, 264347078, 604807628, 770255983, 1249150122, 1555081692, 1996064986, 2554220882, 2821834349, 2952996808, 3210313671, 3336571891, 3584528711, 113926993, 338241895, 666307205, 773529912, 1294757372, 1396182291, 1695183700, 1986661051, 2177026350, 2456956037, 2730485921, 2820302411, 3259730800, 3345764771, 3516065817, 3600352804, 4094571909, 275423344, 430227734, 506948616, 659060556, 883997877, 958139571, 1322822218, 1537002063, 1747873779, 1955562222, 2024104815, 2227730452, 2361852424, 2428436474, 2756734187, 3204031479, 3329325298];

/// One block of `data` from `at`. `w` holds the eight words of the state, then the 64
/// words of the message schedule.
fn compress(w: &mut [u32; 72], data: &[u8], at: usize) {
    let mut t = 0;
    while t < 16 {
        let p = at + 4 * t;
        w[8 + t] = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
        t += 1;
    }
    while t < 64 {
        let x = w[t - 7];
        let y = w[t + 6];
        let s0 = ((x >> 7) | (x << 25)) ^ ((x >> 18) | (x << 14)) ^ (x >> 3);
        let s1 = ((y >> 17) | (y << 15)) ^ ((y >> 19) | (y << 13)) ^ (y >> 10);
        w[8 + t] = w[t - 8].wrapping_add(s0).wrapping_add(w[t + 1]).wrapping_add(s1);
        t += 1;
    }
    let (mut a, mut b, mut c, mut d) = (w[0], w[1], w[2], w[3]);
    let (mut e, mut f, mut g, mut h) = (w[4], w[5], w[6], w[7]);
    for t in 0..64 {
        let big1 = ((e >> 6) | (e << 26)) ^ ((e >> 11) | (e << 21)) ^ ((e >> 25) | (e << 7));
        let choose = (e & f) ^ (!e & g);
        let t1 = h
            .wrapping_add(big1)
            .wrapping_add(choose)
            .wrapping_add(K[t])
            .wrapping_add(w[8 + t]);
        let big0 = ((a >> 2) | (a << 30)) ^ ((a >> 13) | (a << 19)) ^ ((a >> 22) | (a << 10));
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let t2 = big0.wrapping_add(majority);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (i, x) in [a, b, c, d, e, f, g, h].into_iter().enumerate() {
        w[i] = w[i].wrapping_add(x);
    }
}

fn sha256(data: &[u8]) -> Vec<u8> {
    let mut s = [0u32; 72];
    s[..8].copy_from_slice(&[1779033703, 3144134277, 1013904242, 2773480762, 1359893119, 2600822924, 528734635, 1541459225]);
    let n = data.len();
    let whole = n / 64 * 64;
    let mut at = 0;
    while at < whole {
        compress(&mut s, data, at);
        at += 64;
    }
    let mut tail = data[whole..].to_vec();
    tail.push(128);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&((n * 8) as u64).to_be_bytes());
    at = 0;
    while at < tail.len() {
        compress(&mut s, &tail, at);
        at += 64;
    }
    s[..8].iter().flat_map(|w| w.to_be_bytes()).collect()
}

fn main() {
    let part = std::env::args().nth(1).unwrap_or_else(|| "all".to_string());
    let b = buffer();
    if part == "build" {
        println!("build {}", b.len());
    }
    if part == "fnv" || part == "all" {
        println!("fnv {:016x}", fnv1a(&b));
    }
    if part == "sha" || part == "all" {
        let hex: String = sha256(&b).iter().map(|x| format!("{x:02x}")).collect();
        println!("sha {hex}");
    }
}
