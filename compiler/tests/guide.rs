//! AGENT_GUIDE.md must stay correct: every ```keel block is a whole program that runs,
//! and every ```keel-test block passes `keel test` against the first program.
//! (Token budget: `node tools/tok/tok.mjs files AGENT_GUIDE.md` must stay under 1500.)
use std::path::Path;
use std::process::Command;

fn blocks(md: &str, lang: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Option<String> = None;
    for line in md.lines() {
        match &mut cur {
            None if line == format!("```{}", lang) => cur = Some(String::new()),
            Some(b) if line == "```" => {
                out.push(std::mem::take(b));
                cur = None;
            }
            Some(b) => {
                b.push_str(line);
                b.push('\n');
            }
            None => {}
        }
    }
    out
}

#[test]
fn guide_examples_run() {
    let md = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../AGENT_GUIDE.md")).unwrap();
    let progs = blocks(&md, "keel");
    let tests = blocks(&md, "keel-test");
    assert!(progs.len() >= 2 && tests.len() == 1);
    let words = md.split_whitespace().count();
    assert!(words < 815, "AGENT_GUIDE.md grew to {} words; re-measure its tokens", words);
    let dir = std::env::temp_dir().join(format!("keel-guide-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (i, p) in progs.iter().enumerate() {
        let f = dir.join(format!("g{}/main.kl", i));
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, p).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_keel")).arg("run").arg(&f).output().unwrap();
        assert!(o.status.success(), "guide block {} failed:\n{}{}", i, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }
    std::fs::write(dir.join("g0/main.test.kl"), &tests[0]).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_keel")).arg("test").arg(dir.join("g0")).output().unwrap();
    assert!(o.status.success(), "guide tests failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}
