use std::collections::BTreeMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::thread;

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let lines: Arc<Vec<String>> = Arc::new(text.lines().map(String::from).collect());
    let counts: Arc<Mutex<BTreeMap<String, i64>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let handles: Vec<_> = (0..4)
        .map(|w| {
            let (lines, counts) = (Arc::clone(&lines), Arc::clone(&counts));
            thread::spawn(move || {
                for line in lines.iter().skip(w).step_by(4) {
                    for word in line.split_whitespace() {
                        *counts.lock().unwrap().entry(word.to_string()).or_insert(0) += 1;
                    }
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    for (w, n) in counts.lock().unwrap().iter() {
        println!("{} {}", w, n);
    }
}
