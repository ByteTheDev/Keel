use std::sync::{Arc, Mutex};
use std::thread;

fn main() {
    let a = Arc::new(Mutex::new(1));
    let b = Arc::new(Mutex::new(2));
    let (a1, b1) = (Arc::clone(&a), Arc::clone(&b));
    thread::spawn(move || {
        let mut x = a1.lock().unwrap();
        let y = b1.lock().unwrap();
        *x += *y;
    })
    .join()
    .unwrap();
    let (a2, b2) = (Arc::clone(&a), Arc::clone(&b));
    thread::spawn(move || {
        let mut y = b2.lock().unwrap();
        let x = a2.lock().unwrap();
        *y += *x;
    })
    .join()
    .unwrap();
    println!("BUG");
}
