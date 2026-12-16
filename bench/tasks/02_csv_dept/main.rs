use std::collections::BTreeMap;
use std::io::Read;

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let mut depts: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for (i, line) in text.lines().enumerate().skip(1) {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split(',').collect();
        let salary = if f.len() == 3 { f[2].parse::<i64>().ok() } else { None };
        match salary {
            None => println!("line {}: bad row", i + 1),
            Some(s) => {
                let d = depts.entry(f[1].to_string()).or_insert((0, 0));
                d.0 += 1;
                d.1 += s;
            }
        }
    }
    for (name, (count, total)) in &depts {
        println!("{} {} {} {}", name, count, total, total / count);
    }
}
