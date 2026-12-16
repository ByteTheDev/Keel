use std::io::BufRead;

fn check(line: &str) -> String {
    let b = line.as_bytes();
    let mut stack: Vec<usize> = Vec::new();
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => stack.push(i),
            b')' | b']' | b'}' => {
                let open = stack.pop().map(|j| b[j]);
                let ok = matches!((open, c), (Some(b'('), b')') | (Some(b'['), b']') | (Some(b'{'), b'}'));
                if !ok {
                    return format!("col {}: unexpected {}", i + 1, c as char);
                }
            }
            _ => {}
        }
    }
    match stack.pop() {
        Some(j) => format!("col {}: unclosed {}", j + 1, b[j] as char),
        None => "ok".to_string(),
    }
}

fn main() {
    for line in std::io::stdin().lock().lines() {
        println!("{}", check(&line.unwrap()));
    }
}
