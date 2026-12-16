// Persistent binary search tree with O(1) snapshots (Rc-shared nodes, copy on write).
use std::rc::Rc;

enum Tree {
    Leaf,
    Node(Rc<Tree>, i64, Rc<Tree>),
}

use Tree::{Leaf, Node};

fn insert(t: &Rc<Tree>, x: i64) -> Rc<Tree> {
    match &**t {
        Leaf => Rc::new(Node(Rc::new(Leaf), x, Rc::new(Leaf))),
        Node(l, v, r) => {
            if x < *v {
                Rc::new(Node(insert(l, x), *v, Rc::clone(r)))
            } else if x > *v {
                Rc::new(Node(Rc::clone(l), *v, insert(r, x)))
            } else {
                Rc::clone(t)
            }
        }
    }
}

fn contains(t: &Tree, x: i64) -> bool {
    match t {
        Leaf => false,
        Node(l, v, r) => {
            if x == *v {
                true
            } else if x < *v {
                contains(l, x)
            } else {
                contains(r, x)
            }
        }
    }
}

fn walk(t: &Tree, out: &mut Vec<i64>) {
    match t {
        Leaf => {}
        Node(l, v, r) => {
            walk(l, out);
            out.push(*v);
            walk(r, out);
        }
    }
}

fn depth(t: &Tree) -> i64 {
    match t {
        Leaf => 0,
        Node(l, _, r) => 1 + depth(l).max(depth(r)),
    }
}

fn main() {
    let mut t = Rc::new(Leaf);
    for x in [50, 30, 70, 20, 40, 60, 80, 30] {
        t = insert(&t, x);
    }
    let snapshot = Rc::clone(&t);
    t = insert(&t, 65);
    let mut out = Vec::new();
    walk(&t, &mut out);
    println!("sorted: {:?}", out);
    println!(
        "depth {}, has 65: {}, snapshot has 65: {}",
        depth(&t),
        contains(&t, 65),
        contains(&snapshot, 65)
    );
}
