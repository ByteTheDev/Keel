use std::collections::HashMap;

struct User {
    name: String,
}

fn main() {
    let users: HashMap<String, User> = HashMap::new();
    let u = users.get("ann");
    println!("{}", u.name);
}
