//! `keel fmt` on every canonical source in the repository: mangling a file's layout (no
//! indentation, a space between every pair of tokens, extra blank lines) and formatting it
//! must give the original back, and formatting must be idempotent.
use keel::diag::Diags;
use keel::lexer::{lex, T};

fn canonical_files() -> Vec<std::path::PathBuf> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut v = vec![];
    for dir in [root.join("../examples"), root.join("std"), root.join("tests/run")] {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "kl") {
                v.push(p);
            }
        }
    }
    v.sort();
    v
}

/// Same tokens and line breaks; every token separated by one space; no indentation; doubled
/// blank lines.
fn mangle(src: &str) -> String {
    let mut d = Diags::default();
    let lx = lex(src, 0, 0, &mut d);
    let mut out = String::new();
    let mut elems: Vec<(usize, usize)> = lx.tokens.iter().filter(|t| !matches!(t.t, T::Newline | T::Eof)).map(|t| (t.span.lo as usize, t.span.hi as usize)).collect();
    elems.extend(lx.comments.iter().map(|c| (c.span.lo as usize, c.span.hi as usize)));
    elems.sort();
    let mut last_end = 0;
    for (lo, hi) in elems {
        let gap = &src[last_end..lo];
        let nl = gap.matches('\n').count();
        if last_end > 0 {
            if nl > 0 {
                for _ in 0..nl {
                    out.push('\n');
                }
                if nl > 1 {
                    out.push('\n');
                }
            } else if !(lo == last_end && &src[lo..hi] == "!") {
                // a postfix `x!` (unwrap) stays attached
                out.push(' ');
            }
        }
        out.push_str(&src[lo..hi]);
        last_end = hi;
    }
    out.push('\n');
    out
}

#[test]
fn repository_sources_are_canonical() {
    let mut bad = vec![];
    for p in canonical_files() {
        let src = std::fs::read_to_string(&p).unwrap();
        match keel::fmt::format(&src) {
            Some(out) if out == src => {}
            Some(_) => bad.push(format!("{}: not canonical", p.display())),
            None => bad.push(format!("{}: formatter refused", p.display())),
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn mangled_sources_format_back() {
    let mut bad = vec![];
    for p in canonical_files() {
        let src = std::fs::read_to_string(&p).unwrap();
        let m = mangle(&src);
        match keel::fmt::format(&m) {
            Some(out) if out == src => {
                if keel::fmt::format(&out).as_deref() != Some(out.as_str()) {
                    bad.push(format!("{}: not idempotent", p.display()));
                }
            }
            Some(out) => {
                let first = src.lines().zip(out.lines()).enumerate().find(|(_, (a, b))| a != b);
                bad.push(format!("{}: differs at {:?}", p.display(), first.map(|(i, (a, b))| (i + 1, a.to_string(), b.to_string()))));
            }
            None => bad.push(format!("{}: formatter refused the mangled file", p.display())),
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
