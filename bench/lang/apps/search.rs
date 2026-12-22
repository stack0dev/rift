// BM25 for the benchmark's printable ASCII documents and queries.
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead};

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
}

fn main() {
    let data = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let lines: Vec<_> = data.lines().collect();
    let lower = data.to_ascii_lowercase();
    let mut index = HashMap::<_, Vec<_>>::new();
    let mut total = 0;
    for (i, line) in lower.lines().enumerate() {
        let mut counts = HashMap::new();
        let mut length = 0;
        for word in words(line) {
            *counts.entry(word).or_insert(0) += 1;
            length += 1;
        }
        total += length;
        for (word, tf) in counts {
            index
                .entry(word)
                .or_default()
                .push((i, tf as f64, length as f64));
        }
    }
    let n = lines.len() as f64;
    let avg = total as f64 / n;
    for query in io::stdin().lock().lines() {
        let query = query.unwrap().to_ascii_lowercase();
        let mut seen = HashSet::new();
        let mut scores = HashMap::new();
        for word in words(&query).filter(|w| seen.insert(*w)) {
            let Some(rows) = index.get(word) else {
                continue;
            };
            let df = rows.len() as f64;
            let weight = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            for &(line, tf, length) in rows {
                let norm = 1.2 * (0.25 + 0.75 * length / avg);
                *scores.entry(line).or_insert(0.0) += weight * tf * 2.2 / (tf + norm);
            }
        }
        let mut hits: Vec<_> = scores.into_iter().collect();
        let order = |a: &(usize, f64), b: &(usize, f64)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
        if hits.len() > 10 {
            hits.select_nth_unstable_by(10, order);
            hits.truncate(10);
        }
        hits.sort_unstable_by(order);
        let results: Vec<_> = hits
            .iter()
            .map(|&(i, score)| {
                // The corpus has no control characters. Escape quotes and backslashes.
                let text = lines[i].replace('\\', "\\\\").replace('"', "\\\"");
                format!(r#"{{"line":{},"score":{score},"text":"{text}"}}"#, i + 1)
            })
            .collect();
        println!("[{}]", results.join(","));
    }
}
