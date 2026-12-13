fn main() {
    let data = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let start = i;
        let value = data[i];
        i += 1;
        while i < data.len() && i - start < 255 && data[i] == value {
            i += 1;
        }
        out.extend_from_slice(&[(i - start) as u8, value]);
    }
    let mut decoded = Vec::with_capacity(data.len());
    for pair in out.chunks_exact(2) {
        decoded.resize(decoded.len() + usize::from(pair[0]), pair[1]);
    }
    assert_eq!(decoded, data);
    println!("{}", out.len());
}
