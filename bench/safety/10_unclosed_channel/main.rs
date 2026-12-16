use std::sync::mpsc;
use std::thread;

fn main() {
    let (tx, rx) = mpsc::sync_channel::<i64>(8);
    thread::spawn(move || {
        for i in 0..3 {
            tx.send(i).unwrap();
        }
    });
    let n: i64 = rx.iter().sum();
    println!("{}", if n == 3 { "ok" } else { "BUG" });
}
