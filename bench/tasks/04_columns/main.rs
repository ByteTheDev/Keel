use std::io::Read;

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let rows: Vec<Vec<&str>> = text
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .filter(|r| !r.is_empty())
        .collect();
    let mut widths: Vec<usize> = Vec::new();
    for r in &rows {
        for (i, f) in r.iter().enumerate() {
            if i == widths.len() {
                widths.push(0);
            }
            widths[i] = widths[i].max(f.len());
        }
    }
    for r in &rows {
        let mut out = String::new();
        for (i, f) in r.iter().enumerate() {
            if i + 1 == r.len() {
                out.push_str(f);
            } else {
                out.push_str(&format!("{:<w$}  ", f, w = widths[i]));
            }
        }
        println!("{}", out);
    }
}
