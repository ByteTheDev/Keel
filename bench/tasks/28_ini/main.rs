use std::collections::BTreeMap;
use std::io::Read;

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut section = String::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if !name.trim().is_empty() {
                section = name.trim().to_string();
                continue;
            }
        }
        match line.split_once('=') {
            Some((k, v)) if !k.trim().is_empty() => {
                let key = k.trim();
                let full = if section.is_empty() { key.to_string() } else { format!("{}.{}", section, key) };
                values.insert(full, v.trim().to_string());
            }
            _ => println!("line {}: syntax error", i + 1),
        }
    }
    for (k, v) in &values {
        println!("{}={}", k, v);
    }
}
