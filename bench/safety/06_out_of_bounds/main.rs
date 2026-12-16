fn main() {
    let v = vec![10, 20, 30];
    let i = std::env::args().count() + 2;
    println!("{}", if v[i] == 0 { "BUG" } else { "BUG" });
}
