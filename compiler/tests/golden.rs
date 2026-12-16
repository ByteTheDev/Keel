//! Golden diagnostics: one program per error code in `tests/golden/EXXX.kl` (plus an optional
//! sibling `EXXX.test.kl`). The rendered one-line diagnostics must equal `EXXX.expected`, and
//! the first diagnostic must carry the file's code. Header comments: `// module: m` sets the
//! module name; `// main` also requires an entry point (as `keel build` does); `// also: p.kl`
//! adds an empty source file `p.kl` of the same module (as a project with two such files).
//! `KEEL_BLESS=1 cargo test --test golden` rewrites the expected files.
use keel::diag::Diags;
use keel::driver::{self, Input};
use std::path::Path;

fn render(code: &str, dir: &Path, json: bool) -> String {
    let src = std::fs::read_to_string(dir.join(format!("{}.kl", code))).unwrap();
    let mut module = "main".to_string();
    let mut need_main = false;
    let mut also = vec![];
    for l in src.lines().take_while(|l| l.starts_with("//")) {
        let l = l.trim_start_matches("//").trim();
        if let Some(m) = l.strip_prefix("module: ") {
            module = m.trim().to_string();
        } else if let Some(p) = l.strip_prefix("also: ") {
            also.push(p.trim().to_string());
        } else if l == "main" {
            need_main = true;
        }
    }
    let mut inputs = vec![Input::new(&format!("{}.kl", code), &src, &module, false)];
    for p in &also {
        inputs.push(Input::new(p, "", &module, false));
    }
    if let Ok(t) = std::fs::read_to_string(dir.join(format!("{}.test.kl", code))) {
        inputs.push(Input::new(&format!("{}.test.kl", code), &t, &module, true));
    }
    let mut diags = Diags::default();
    let c = driver::check(&inputs, &mut diags);
    if need_main && !diags.has_errors() {
        driver::require_main(&c, &mut diags);
    }
    let mut out = String::new();
    for d in diags.sorted() {
        out.push_str(&if json { d.render_json(&c.program.sm) } else { d.render(&c.program.sm) });
        out.push('\n');
    }
    out
}

fn codes(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".kl") && !n.ends_with(".test.kl"))
        .map(|n| n.trim_end_matches(".kl").to_string())
        .collect();
    v.sort();
    v
}

#[test]
fn golden_diagnostics() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let bless = std::env::var("KEEL_BLESS").is_ok();
    let mut failures = vec![];
    for code in codes(&dir) {
        let got = render(&code, &dir, false);
        let first = got.split_whitespace().next().unwrap_or("");
        if first != code {
            failures.push(format!("{}: first diagnostic is '{}'\n{}", code, first, got));
        }
        let exp_path = dir.join(format!("{}.expected", code));
        if bless {
            std::fs::write(&exp_path, &got).unwrap();
            continue;
        }
        let exp = std::fs::read_to_string(&exp_path).unwrap_or_default();
        if exp != got {
            failures.push(format!("{}:\n--- expected\n{}--- got\n{}", code, exp, got));
        }
    }
    assert!(failures.is_empty(), "{} failures:\n\n{}", failures.len(), failures.join("\n"));
}

/// Every code in the specification's catalog has a golden file.
#[test]
fn every_code_has_a_golden_file() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let spec = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../SPEC.md")).unwrap();
    let have = codes(&dir);
    let mut missing = vec![];
    for line in spec.lines() {
        if let Some(rest) = line.strip_prefix("| E") {
            let code = format!("E{}", &rest[..3]);
            if !have.contains(&code) {
                missing.push(code);
            }
        }
    }
    assert!(missing.is_empty(), "codes without a golden file: {:?}", missing);
}

/// The JSON form is one object per line with the documented keys.
#[test]
fn json_shape() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    for code in ["E101", "E204", "E301", "E403"] {
        let j = render(code, &dir, true);
        let line = j.lines().next().unwrap();
        for key in ["\"code\":", "\"file\":", "\"line\":", "\"col\":", "\"msg\":", "\"why\":", "\"fix\":"] {
            assert!(line.contains(key), "{} lacks {}: {}", code, key, line);
        }
        assert!(line.starts_with(&format!("{{\"code\":\"{}\"", code)), "{}", line);
    }
}
