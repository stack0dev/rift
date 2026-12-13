fn main() {
    let data = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let width = 1024;
    let mut total = 0_u64;
    for y in 1..data.len() / width - 1 {
        for x in 1..width - 1 {
            let mut sum = 0_u64;
            for row in y - 1..=y + 1 {
                let p = row * width + x;
                sum += u64::from(data[p - 1]) + u64::from(data[p]) + u64::from(data[p + 1]);
            }
            total += sum / 9;
        }
    }
    println!("{total}");
}
