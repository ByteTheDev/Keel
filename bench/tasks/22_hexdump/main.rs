use std::fmt::Write as _;
use std::io::{Read, Write};

fn main() {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data).unwrap();
    let mut out = String::new();
    for (k, chunk) in data.chunks(16).enumerate() {
        write!(out, "{:08x}", k * 16).unwrap();
        for i in 0..16 {
            match chunk.get(i) {
                Some(b) => write!(out, " {:02x}", b).unwrap(),
                None => out.push_str("   "),
            }
        }
        out.push_str("  |");
        for &c in chunk {
            out.push(if (32..=126).contains(&c) { c as char } else { '.' });
        }
        out.push_str("|\n");
    }
    writeln!(out, "{:08x}", data.len()).unwrap();
    std::io::stdout().write_all(out.as_bytes()).unwrap();
}
