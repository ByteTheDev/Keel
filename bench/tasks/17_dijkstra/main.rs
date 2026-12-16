use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{Read, Write};

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let mut nums = text.split_ascii_whitespace().map(|s| s.parse::<usize>().unwrap());
    let n = nums.next().unwrap();
    let m = nums.next().unwrap();
    let mut adj: Vec<Vec<(usize, u64)>> = vec![Vec::new(); n];
    for _ in 0..m {
        let (u, v, w) = (nums.next().unwrap(), nums.next().unwrap(), nums.next().unwrap() as u64);
        adj[u].push((v, w));
        adj[v].push((u, w));
    }
    let mut dist: Vec<Option<u64>> = vec![None; n];
    dist[0] = Some(0);
    let mut heap = BinaryHeap::from([Reverse((0u64, 0usize))]);
    while let Some(Reverse((d, v))) = heap.pop() {
        if dist[v].map_or(false, |best| d > best) {
            continue;
        }
        for &(to, w) in &adj[v] {
            let nd = d + w;
            if dist[to].map_or(true, |best| nd < best) {
                dist[to] = Some(nd);
                heap.push(Reverse((nd, to)));
            }
        }
    }
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut total = 0;
    for d in &dist {
        match d {
            Some(d) => {
                writeln!(out, "{}", d).unwrap();
                total += d;
            }
            None => writeln!(out, "INF").unwrap(),
        }
    }
    writeln!(out, "total {}", total).unwrap();
}
