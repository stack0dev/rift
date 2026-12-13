// Stream the known schema into a string. Keep the same general parser.
#[allow(dead_code)]
#[path = "../json.rs"]
mod json;

use std::fmt::Write;

fn main() {
    let mut text = String::with_capacity(8_000_000);
    text.push('[');
    for i in 0..100_000 {
        if i != 0 {
            text.push(',');
        }
        let price = f64::from(i % 1000) / 4.0;
        write!(
            text,
            r#"{{"id":{i},"name":"item {i}","price":{price:?},"tags":["a",{}]}}"#,
            i % 2 == 0
        )
        .unwrap();
    }
    text.push(']');
    json::print_totals(&text);
}
