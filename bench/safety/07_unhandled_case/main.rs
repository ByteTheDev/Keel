enum Status {
    Paid,
    Shipped,
    Refunded,
}

fn label(s: Status) -> &'static str {
    match s {
        Status::Paid => "paid",
        Status::Shipped => "shipped",
    }
}

fn main() {
    println!("{}", if label(Status::Refunded).is_empty() { "BUG" } else { "ok" });
}
