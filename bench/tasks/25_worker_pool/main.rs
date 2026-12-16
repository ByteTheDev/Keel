use std::io::{Read, Write};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

fn hash(s: &str, rounds: u64) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for _ in 0..rounds {
        for &b in s.as_bytes() {
            h = (h ^ b as u64).wrapping_mul(1099511628211);
        }
    }
    h
}

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let mut it = text.lines();
    let rounds: u64 = it.next().unwrap().parse().unwrap();
    let lines: Vec<String> = it.map(String::from).collect();
    let (job_tx, job_rx) = mpsc::sync_channel::<(usize, String)>(64);
    let job_rx = Arc::new(Mutex::new(job_rx));
    let (res_tx, res_rx) = mpsc::sync_channel::<(usize, u64)>(64);
    for _ in 0..4 {
        let (rx, tx) = (Arc::clone(&job_rx), res_tx.clone());
        thread::spawn(move || loop {
            let job = rx.lock().unwrap().recv();
            match job {
                Ok((i, s)) => tx.send((i, hash(&s, rounds))).unwrap(),
                Err(_) => break,
            }
        });
    }
    drop(res_tx);
    let feed = lines.clone();
    thread::spawn(move || {
        for job in feed.into_iter().enumerate() {
            job_tx.send(job).unwrap();
        }
    });
    let mut hashes = vec![0u64; lines.len()];
    for (i, h) in res_rx {
        hashes[i] = h;
    }
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for (h, l) in hashes.iter().zip(&lines) {
        writeln!(out, "{} {}", h, l).unwrap();
    }
}
