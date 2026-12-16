use std::io::Read;

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let n: usize = s.trim().parse().unwrap();
    let mut a = vec![0i64; n * n];
    let mut b = vec![0i64; n * n];
    let mut c = vec![0i64; n * n];
    for i in 0..n {
        for j in 0..n {
            a[i * n + j] = ((31 * i + 17 * j) % 10) as i64;
            b[i * n + j] = ((7 * i + 13 * j) % 10) as i64;
        }
    }
    for i in 0..n {
        for k in 0..n {
            let x = a[i * n + k];
            for j in 0..n {
                c[i * n + j] += x * b[k * n + j];
            }
        }
    }
    let sum: i64 = c.iter().sum();
    let trace: i64 = (0..n).map(|i| c[i * n + i]).sum();
    println!("{} {}", sum, trace);
}
