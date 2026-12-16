use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

fn main() {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let mut deps: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else { continue };
        let name = name.trim();
        deps.entry(name).or_default();
        for d in rest.split_whitespace() {
            deps.entry(d).or_default();
            deps.get_mut(name).unwrap().insert(d);
        }
    }
    let mut done: BTreeSet<&str> = BTreeSet::new();
    let mut order = Vec::new();
    while let Some(&next) = deps
        .iter()
        .find(|(n, ds)| !done.contains(*n) && ds.iter().all(|d| done.contains(d)))
        .map(|(n, _)| n)
    {
        done.insert(next);
        order.push(next);
    }
    if order.len() == deps.len() {
        for n in order {
            println!("{}", n);
        }
    } else {
        let left: Vec<&str> = deps.keys().copied().filter(|n| !done.contains(n)).collect();
        println!("cycle among: {}", left.join(" "));
    }
}
