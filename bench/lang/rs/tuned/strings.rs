use std::fmt::Write;

fn main() {
    let mut text = String::with_capacity(12_000_000);
    for i in 0..1_000_000i64 {
        write!(text, "line {i};").unwrap();
    }
    let mut found = 0;
    for j in 0..1000i64 {
        let needle = format!("line {};", j * 997);
        if text.contains(&needle) {
            found += 1;
        }
    }
    let upper = text[..1000].to_uppercase();
    println!("{} {} {}", text.len(), found, &upper[..6]);
}
