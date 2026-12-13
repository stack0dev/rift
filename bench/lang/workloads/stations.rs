use std::collections::HashMap;

fn main() {
    let mut cities: HashMap<String, (i64, i64, i64, i64)> = HashMap::new();
    for path in std::env::args().skip(1) {
        let data = std::fs::read_to_string(path).unwrap();
        for line in data.lines() {
            let (key, raw) = line.split_once(';').unwrap();
            let t = raw.replace('.', "").parse::<i64>().unwrap();
            let Some(stats) = cities.get_mut(key) else {
                cities.insert(key.to_owned(), (1, t, t, t));
                continue;
            };
            stats.0 += 1;
            stats.1 += t;
            stats.2 = stats.2.min(t);
            stats.3 = stats.3.max(t);
        }
    }
    let mut rows: Vec<_> = cities.into_iter().collect();
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (key, (n, total, lo, hi)) in rows {
        println!("{key} {n} {total} {lo} {hi}");
    }
}
