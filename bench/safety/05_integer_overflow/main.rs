fn main() {
    let mut balance: i64 = i64::MAX;
    balance += std::env::args().count() as i64;
    println!("{}", if balance < 0 { "BUG" } else { "ok" });
}
