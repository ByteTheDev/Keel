use std::collections::HashMap;
use std::io::Read;

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let mut counts: HashMap<&str, i64> = HashMap::new();
    for l in text.lines() {
        *counts.entry(l).or_insert(0) += 1;
    }
    let mut es: Vec<(&str, i64)> = counts.into_iter().collect();
    es.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    for (l, n) in es {
        println!("{} {}", n, l);
    }
}
