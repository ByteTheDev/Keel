use std::thread;

fn main() {
    let mut n = 0;
    thread::scope(|s| {
        s.spawn(|| for _ in 0..50000000 { n += 1 });
        s.spawn(|| for _ in 0..50000000 { n += 1 });
    });
    println!("{}", if n == 100000000 { "ok" } else { "BUG" });
}
