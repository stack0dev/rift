fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let mut total = 0_u64;
    let mut count = 0;
    for c in text.replace("東京", "東京駅").chars() {
        total += u64::from(c);
        count += 1;
    }
    println!("{count} {total}");
}
