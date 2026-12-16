// Worker pool: N threads take jobs from a channel and send results back on another.
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

struct Job {
    id: i64,
    n: i64,
}

struct Out {
    id: i64,
    primes: i64,
}

fn count_primes(n: i64) -> i64 {
    let mut count = 0;
    for i in 2..n {
        let mut prime = true;
        let mut j = 2;
        while j * j <= i {
            if i % j == 0 {
                prime = false;
                break;
            }
            j += 1;
        }
        if prime {
            count += 1;
        }
    }
    count
}

fn worker(jobs: Arc<Mutex<mpsc::Receiver<Job>>>, out: mpsc::SyncSender<Out>) -> i64 {
    let mut done = 0;
    loop {
        let job = match jobs.lock().unwrap().recv() {
            Ok(j) => j,
            Err(_) => break,
        };
        out.send(Out {
            id: job.id,
            primes: count_primes(job.n),
        })
        .unwrap();
        done += 1;
    }
    done
}

fn main() {
    let (job_tx, job_rx) = mpsc::sync_channel::<Job>(16);
    let (out_tx, out_rx) = mpsc::sync_channel::<Out>(64);
    let job_rx = Arc::new(Mutex::new(job_rx));
    let mut workers = Vec::new();
    for _ in 0..4 {
        let rx = Arc::clone(&job_rx);
        let tx = out_tx.clone();
        workers.push(thread::spawn(move || worker(rx, tx)));
    }
    for i in 0..20 {
        job_tx
            .send(Job {
                id: i,
                n: 1000 * (i + 1),
            })
            .unwrap();
    }
    drop(job_tx);
    let mut results: Vec<Out> = Vec::new();
    for _ in 0..20 {
        results.push(out_rx.recv().unwrap());
    }
    let mut handled = 0;
    for t in workers {
        handled += t.join().unwrap();
    }
    assert_eq!(handled, 20);
    results.sort_by_key(|r| r.id);
    for r in &results {
        println!("job {}: {} primes", r.id, r.primes);
    }
}
