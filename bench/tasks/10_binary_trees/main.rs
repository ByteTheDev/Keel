use std::io::Read;

enum Tree {
    Leaf,
    Node(Box<Tree>, Box<Tree>),
}

fn make(d: u32) -> Tree {
    if d == 0 {
        return Tree::Node(Box::new(Tree::Leaf), Box::new(Tree::Leaf));
    }
    Tree::Node(Box::new(make(d - 1)), Box::new(make(d - 1)))
}

fn count(t: &Tree) -> u64 {
    match t {
        Tree::Leaf => 0,
        Tree::Node(l, r) => 1 + count(l) + count(r),
    }
}

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let max: u32 = s.trim().parse().unwrap();
    println!("stretch {} nodes {}", max + 1, count(&make(max + 1)));
    let long = make(max);
    for d in (4..=max).step_by(2) {
        let iters = 1u64 << (max - d + 4);
        let total: u64 = (0..iters).map(|_| count(&make(d))).sum();
        println!("{} trees depth {} nodes {}", iters, d, total);
    }
    println!("long-lived {} nodes {}", max, count(&long));
}
