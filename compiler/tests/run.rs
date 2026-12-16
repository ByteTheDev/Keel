//! End-to-end tests: compile programs to native code, run them, compare their output.
//!
//! * `tests/run/NAME.kl` — expected stdout in `NAME.out`. Header comments set the rest:
//!   `// mode: test` (build with the sibling `NAME.test.kl` and run the tests),
//!   `// exit: N` (expected exit code, default 0), `// stderr: text` (must appear in stderr;
//!   repeatable).
//! * `../examples/NAME.kl` with `tests/examples_out/NAME.out` — the examples, with optional
//!   `NAME.args` (one line; `{root}` is the repository root) and `NAME.stdin`.
//!
//! With `KEEL_SANITIZE=1` (or `thread`) every program is built with sanitizers and any
//! sanitizer report fails the test.
use keel::diag::Diags;
use keel::driver;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

struct Case {
    name: String,
    src: PathBuf,
    tests: bool,
    args: Vec<String>,
    stdin: String,
    out: String,
    exit: i32,
    stderr: Vec<String>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

fn run_cases() -> Vec<Case> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/run");
    let mut v = vec![];
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let n = p.file_name().unwrap().to_string_lossy().to_string();
        if !n.ends_with(".kl") || n.ends_with(".test.kl") {
            continue;
        }
        let src = std::fs::read_to_string(&p).unwrap();
        let mut c = Case {
            name: format!("run/{}", n),
            src: p.clone(),
            tests: false,
            args: vec![],
            stdin: String::new(),
            out: std::fs::read_to_string(p.with_extension("out")).unwrap_or_else(|_| panic!("missing {}", p.with_extension("out").display())),
            exit: 0,
            stderr: vec![],
        };
        for line in src.lines().take_while(|l| l.starts_with("//")) {
            let l = line.trim_start_matches("//").trim_start();
            if let Some(x) = l.strip_prefix("mode: ") {
                c.tests = x.trim() == "test";
            } else if let Some(x) = l.strip_prefix("exit: ") {
                c.exit = x.trim().parse().unwrap();
            } else if let Some(x) = l.strip_prefix("stderr: ") {
                c.stderr.push(x.to_string());
            }
        }
        v.push(c);
    }
    v
}

fn example_cases() -> Vec<Case> {
    let r = root();
    let dir = r.join("compiler/tests/examples_out");
    let mut v = vec![];
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().map(|x| x != "out").unwrap_or(true) {
            continue;
        }
        let stem = p.file_stem().unwrap().to_string_lossy().to_string();
        let args = std::fs::read_to_string(p.with_extension("args"))
            .map(|s| s.replace("{root}", &r.display().to_string()).split_whitespace().map(String::from).collect())
            .unwrap_or_default();
        v.push(Case {
            name: format!("examples/{}.kl", stem),
            src: r.join(format!("examples/{}.kl", stem)),
            tests: false,
            args,
            stdin: std::fs::read_to_string(p.with_extension("stdin")).unwrap_or_default(),
            out: std::fs::read_to_string(&p).unwrap(),
            exit: 0,
            stderr: vec![],
        });
    }
    v
}

fn work_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("keel-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_case(c: &Case) -> Result<(), String> {
    // Inputs carry bare file names, as `keel run NAME.kl` from the file's directory shows them.
    let fname = c.src.file_name().unwrap().to_string_lossy().to_string();
    let mut inputs = driver::inputs_for(&c.src.display().to_string(), c.tests)?;
    inputs[0].path = fname.clone();
    if inputs.len() > 1 {
        inputs[1].path = format!("{}.test.kl", fname.trim_end_matches(".kl"));
    }
    let mut diags = Diags::default();
    let checked = driver::check(&inputs, &mut diags);
    if diags.has_errors() {
        let msgs: Vec<String> = diags.sorted().iter().map(|d| d.render(&checked.program.sm)).collect();
        return Err(format!("diagnostics:\n{}", msgs.join("\n")));
    }
    let (csrc, db) = driver::emit_c(&checked, c.tests);
    let dir = work_dir();
    let exe = dir.join("prog");
    driver::compile_c(&csrc, db, &exe)?;
    let mut child = Command::new(&exe)
        .args(&c.args)
        .current_dir(c.src.parent().unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child.stdin.take().unwrap().write_all(c.stdin.as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&dir);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let mut errs = vec![];
    if stdout != c.out {
        errs.push(format!("stdout differs\n--- expected\n{}--- got\n{}", c.out, stdout));
    }
    let code = out.status.code().unwrap_or(-1);
    if code != c.exit {
        errs.push(format!("exit code {} (expected {})", code, c.exit));
    }
    for s in &c.stderr {
        if !stderr.contains(s.as_str()) {
            errs.push(format!("stderr lacks '{}'", s));
        }
    }
    for bad in ["ERROR: AddressSanitizer", "ERROR: LeakSanitizer", "runtime error:", "WARNING: ThreadSanitizer"] {
        if stderr.contains(bad) {
            errs.push(format!("sanitizer report:\n{}", stderr));
            break;
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(format!("{}\nstderr:\n{}", errs.join("\n"), stderr))
    }
}

fn run_all(cases: Vec<Case>) {
    let n = cases.len();
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(vec![]);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= n {
                    break;
                }
                if let Err(e) = run_case(&cases[i]) {
                    failures.lock().unwrap().push(format!("{}: {}", cases[i].name, e));
                }
            });
        }
    });
    let f = failures.into_inner().unwrap();
    assert!(f.is_empty(), "{} of {} failed:\n\n{}", f.len(), n, f.join("\n\n"));
}

#[test]
fn run_programs() {
    run_all(run_cases());
}

#[test]
fn run_examples() {
    run_all(example_cases());
}
