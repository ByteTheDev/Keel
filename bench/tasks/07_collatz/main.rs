use std::io::Read;

fn steps(mut n: u64) -> u64 {
    let mut k = 0;
    while n != 1 {
        n = if n % 2 == 0 { n / 2 } else { 3 * n + 1 };
        k += 1;
    }
    k
}

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let limit: u64 = s.trim().parse().unwrap();
    let (mut best, mut best_steps) = (1, 0);
    for start in 1..limit {
        let k = steps(start);
        if k > best_steps {
            best = start;
            best_steps = k;
        }
    }
    println!("{} {}", best, best_steps);
}
