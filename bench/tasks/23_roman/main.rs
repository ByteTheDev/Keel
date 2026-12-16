use std::io::BufRead;

const TABLE: [(u32, &str); 13] = [
    (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"),
    (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
];

fn to_roman(mut n: u32) -> String {
    let mut out = String::new();
    for (v, s) in TABLE {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    out
}

fn from_roman(s: &str) -> Option<u32> {
    let (mut n, mut rest) = (0, s);
    for (v, sym) in TABLE {
        while let Some(r) = rest.strip_prefix(sym) {
            n += v;
            rest = r;
        }
    }
    if !rest.is_empty() || n == 0 || n > 3999 || to_roman(n) != s {
        return None;
    }
    Some(n)
}

fn main() {
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        match line.parse::<i64>() {
            Ok(n) if (1..=3999).contains(&n) => println!("{}", to_roman(n as u32)),
            Ok(_) => println!("error"),
            Err(_) => match from_roman(&line) {
                Some(n) => println!("{}", n),
                None => println!("error"),
            },
        }
    }
}
