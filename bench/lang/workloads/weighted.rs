fn main() {
    let data = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    assert_eq!(data.len(), 8_388_608);
    let mut total = 0_i64;
    for (i, &byte) in data.iter().enumerate() {
        total += (i as i64 + 1) * i64::from(byte);
    }
    println!("{}", total % 1_000_000_007);
}
