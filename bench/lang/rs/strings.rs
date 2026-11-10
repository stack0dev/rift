//! Build a 12 MB text from pieces, then search and slice it, as
//! `bench/lang/rift/strings.rift`. The text is ASCII, so byte lengths and byte slices
//! equal Rift's character counts and slices.

fn main() {
    let mut parts: Vec<String> = Vec::new();
    for i in 0..1_000_000i64 {
        parts.push(format!("line {i};"));
    }
    let text = parts.concat();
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
