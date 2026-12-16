use std::io::BufRead;

fn encode(s: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        let j = i + s[i..].iter().take_while(|&&c| c == s[i]).count();
        out.push_str(&format!("{}{}", j - i, s[i] as char));
        i = j;
    }
    out
}

fn decode(s: &[u8]) -> Option<String> {
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        let j = i + s[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if j == i || j == s.len() {
            return None;
        }
        let n: usize = std::str::from_utf8(&s[i..j]).ok()?.parse().ok()?;
        if n == 0 {
            return None;
        }
        out.push_str(&(s[j] as char).to_string().repeat(n));
        i = j + 1;
    }
    Some(out)
}

fn main() {
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let res = if let Some(t) = line.strip_prefix("e ") {
            Some(encode(t.as_bytes()))
        } else if let Some(c) = line.strip_prefix("d ") {
            decode(c.as_bytes())
        } else {
            None
        };
        println!("{}", res.unwrap_or_else(|| "error".to_string()));
    }
}
