// wc: counts lines, words and bytes of a file, or of stdin when no file is given.
use std::io::Read;

struct Counts {
    lines: i64,
    words: i64,
    bytes: i64,
}

fn count(text: &str) -> Counts {
    let mut c = Counts {
        lines: 0,
        words: 0,
        bytes: text.len() as i64,
    };
    let mut in_word = false;
    for b in text.bytes() {
        if b == b'\n' {
            c.lines += 1;
        }
        if b.is_ascii_whitespace() {
            in_word = false;
        } else if !in_word {
            in_word = true;
            c.words += 1;
        }
    }
    c
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let text = if args.len() > 1 {
        std::fs::read_to_string(&args[1])?
    } else {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    };
    let c = count(&text);
    println!("{} {} {}", c.lines, c.words, c.bytes);
    Ok(())
}
