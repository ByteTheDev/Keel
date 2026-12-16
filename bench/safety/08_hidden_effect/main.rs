fn price(qty: i64) -> i64 {
    println!("audit: priced {}", qty);
    qty * 3
}

fn main() {
    println!("{}", if price(2) == 6 { "BUG" } else { "BUG" });
}
