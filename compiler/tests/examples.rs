//! Front-end checks over every example program.
use keel::diag::Diags;
use keel::driver::{load, Input};
use std::fs;
use std::path::Path;

fn example_inputs(name: &str) -> Vec<Input> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples");
    let mut v = vec![];
    let main = dir.join(format!("{}.kl", name));
    v.push(Input::new(&format!("examples/{}.kl", name), &fs::read_to_string(&main).unwrap(), "main", false));
    let test = dir.join(format!("{}.test.kl", name));
    if test.exists() {
        v.push(Input::new(&format!("examples/{}.test.kl", name), &fs::read_to_string(&test).unwrap(), "main", true));
    }
    v
}

pub fn example_names() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".kl") && !n.ends_with(".test.kl"))
        .map(|n| n.trim_end_matches(".kl").to_string())
        .collect();
    names.sort();
    names
}

#[test]
fn examples_resolve() {
    let mut failures = vec![];
    for name in example_names() {
        let mut diags = Diags::default();
        let p = load(&example_inputs(&name), &mut diags);
        let info = keel::typeck::check(&p, &mut diags);
        keel::effects::check(&p, &info, &mut diags);
        keel::ownck::check(&p, &info, &mut diags);
        for d in diags.sorted() {
            failures.push(d.render(&p.sm));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
