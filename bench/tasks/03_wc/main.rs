use std::io::Read;

fn main() {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data).unwrap();
    let is_space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 11 | 12);
    let lines = data.iter().filter(|&&c| c == b'\n').count();
    let words = data.split(|&c| is_space(c)).filter(|w| !w.is_empty()).count();
    println!("{} {} {}", lines, words, data.len());
}
