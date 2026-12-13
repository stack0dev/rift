#[allow(dead_code)]
#[path = "../rs/json.rs"]
mod json;

use json::Json;

fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let mut count = 0;
    let mut total = 0;
    for line in text.lines() {
        let Json::Object(fields) = json::parse(line).unwrap() else {
            panic!("bad object")
        };
        let Some((_, Json::Int(id))) = fields.iter().find(|(k, _)| k == "id") else {
            panic!("bad id")
        };
        total += id;
        count += 1;
    }
    println!("{count} {total}");
}
