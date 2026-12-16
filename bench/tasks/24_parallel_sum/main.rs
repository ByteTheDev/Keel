use std::io::Read;
use std::thread;

fn part(lo: u64, hi: u64) -> u64 {
    (lo..hi).fold(0, |s, i| (s + i * i % 1000003) % 1000000007)
}

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let f: Vec<u64> = s.split_whitespace().map(|x| x.parse().unwrap()).collect();
    let (n, k) = (f[0], f[1]);
    let handles: Vec<_> = (0..k).map(|w| thread::spawn(move || part(n * w / k, n * (w + 1) / k))).collect();
    let total = handles.into_iter().fold(0, |t, h| (t + h.join().unwrap()) % 1000000007);
    println!("{}", total);
}
