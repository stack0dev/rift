//! Build 1,000,000 words and count them in a `HashMap`, as
//! `bench/lang/rift/wordfreq.rift`.

use std::collections::HashMap;

fn main() {
    let syllables = ["ka", "lo", "mi", "ne", "su", "ta", "ri", "po"];
    let mut text = String::with_capacity(7_000_000);
    let mut seed: i64 = 12345;
    for _ in 0..1_000_000 {
        seed = seed * 48271 % 2147483647;
        let a = syllables[(seed % 8) as usize];
        let b = syllables[((seed / 8) % 8) as usize];
        let c = syllables[((seed / 64) % 8) as usize];
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(a);
        text.push_str(b);
        text.push_str(c);
    }
    let mut counts: HashMap<&str, i64> = HashMap::new();
    for w in text.split(' ') {
        *counts.entry(w).or_insert(0) += 1;
    }
    let mut best = 0;
    for &v in counts.values() {
        best = best.max(v);
    }
    println!("{} {}", counts.len(), best);
}
