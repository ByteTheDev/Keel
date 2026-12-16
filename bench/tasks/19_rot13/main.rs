use std::io::{Read, Write};

fn rot(c: u8) -> u8 {
    match c {
        b'a'..=b'z' => (c - b'a' + 13) % 26 + b'a',
        b'A'..=b'Z' => (c - b'A' + 13) % 26 + b'A',
        _ => c,
    }
}

fn main() {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data).unwrap();
    let out: Vec<u8> = data.iter().map(|&c| rot(c)).collect();
    std::io::stdout().write_all(&out).unwrap();
}
