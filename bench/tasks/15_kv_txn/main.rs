use std::collections::HashMap;
use std::io::BufRead;

fn main() {
    let mut db: HashMap<String, String> = HashMap::new();
    let mut saved: Vec<HashMap<String, String>> = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let f: Vec<&str> = line.split(' ').collect();
        match f[0] {
            "SET" => {
                db.insert(f[1].to_string(), f[2].to_string());
            }
            "GET" => println!("{}", db.get(f[1]).map_or("NULL", |v| v.as_str())),
            "DEL" => {
                db.remove(f[1]);
            }
            "COUNT" => println!("{}", db.values().filter(|v| *v == f[1]).count()),
            "BEGIN" => saved.push(db.clone()),
            "ROLLBACK" => match saved.pop() {
                Some(old) => db = old,
                None => println!("NO TRANSACTION"),
            },
            "COMMIT" => {
                if saved.is_empty() {
                    println!("NO TRANSACTION");
                }
                saved.clear();
            }
            _ => {}
        }
    }
}
