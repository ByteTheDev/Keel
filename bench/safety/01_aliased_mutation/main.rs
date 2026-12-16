fn main() {
    let a = vec![1, 2, 3];
    let mut b = a;
    b[0] = 9;
    println!("{}", if a[0] == 9 { "BUG" } else { "ok" });
}
