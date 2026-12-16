use std::fmt::Display;
use std::io::BufRead;

struct Stack<T> {
    items: Vec<T>,
}

impl<T> Stack<T> {
    fn new() -> Self {
        Stack { items: Vec::new() }
    }
    fn push(&mut self, x: T) {
        self.items.push(x);
    }
    fn pop(&mut self) -> Option<T> {
        self.items.pop()
    }
    fn len(&self) -> usize {
        self.items.len()
    }
}

fn max<T: Ord>(s: &Stack<T>) -> Option<&T> {
    s.items.iter().max()
}

fn show<T: Display>(v: Option<T>) -> String {
    v.map_or("empty".to_string(), |x| x.to_string())
}

fn main() {
    let mut ints: Stack<i64> = Stack::new();
    let mut strs: Stack<String> = Stack::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let f: Vec<&str> = line.split(' ').collect();
        match (f[0], f[1]) {
            ("i", "push") => ints.push(f[2].parse().unwrap()),
            ("i", "pop") => println!("{}", show(ints.pop())),
            ("i", "max") => println!("{}", show(max(&ints))),
            ("i", "size") => println!("{}", ints.len()),
            ("s", "push") => strs.push(f[2].to_string()),
            ("s", "pop") => println!("{}", show(strs.pop())),
            ("s", "max") => println!("{}", show(max(&strs))),
            ("s", "size") => println!("{}", strs.len()),
            _ => {}
        }
    }
}
