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
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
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
            .map(|s| s.split_whitespace().map(|arg| match arg.strip_prefix("{root}/") {
                Some(rel) => r.join(rel).display().to_string(),
                None => arg.to_string(),
            }).collect())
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

/// Programs that were compiled as several units.
static SPLIT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Native,
    /// Native, split into translation units like a large program.
    Split,
    Wasi { size: bool },
}

fn run_case(c: &Case, target: Target) -> Result<(), String> {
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
    let (csrc, mut link) = driver::emit_c(&checked, c.tests);
    link.c_files = driver::c_sources_for(&c.src.display().to_string());
    let dir = work_dir();
    let exe = dir.join("prog");
    let mut command = match target {
        Target::Native => {
            driver::compile_c(&csrc, &link, &exe)?;
            Command::new(&exe)
        }
        Target::Split => {
            let (units, mut link) = driver::emit_split(&checked, c.tests);
            // programs made only of tiny functions still fit one unit
            SPLIT.fetch_add((units.len() > 1) as usize, Ordering::SeqCst);
            link.c_files = driver::c_sources_for(&c.src.display().to_string());
            driver::compile_any(&c.src.display().to_string(), &units, &link, &exe)?;
            Command::new(&exe)
        }
        Target::Wasi { size } => {
            driver::compile_wasm(&csrc, &link, &exe, size)?;
            let mut node = Command::new("node");
            node.arg("--no-warnings").arg(root().join("bench/workloads/wasi.cjs")).arg(&exe);
            node.env("WASI_PREOPEN", std::env::join_paths([&dir, &root()]).unwrap());
            node
        }
    };
    let mut child = command
        .args(&c.args)
        .env("KEEL_TEST_DIR", &dir)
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

fn run_all(cases: Vec<Case>, target: Target) {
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
                if let Err(e) = run_case(&cases[i], target) {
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
    run_all(run_cases(), Target::Native);
}

#[test]
fn run_examples() {
    run_all(example_cases(), Target::Native);
}

#[test]
fn run_split_programs() {
    run_all(run_cases(), Target::Split);
    assert!(SPLIT.load(Ordering::SeqCst) > 10);
}

#[test]
fn run_split_examples() {
    run_all(example_cases(), Target::Split);
}

/// The same programs as WebAssembly, for those that need no threads, processes or C code.
/// Needs Node and WASI_SDK_PATH; without the variable these two tests do nothing.
fn run_wasi(size: bool) {
    if std::env::var_os("WASI_SDK_PATH").is_none() {
        eprintln!("skipped: WASI_SDK_PATH is not set");
        return;
    }
    let native_only = |c: &Case| {
        let src = std::fs::read_to_string(&c.src).unwrap();
        c.tests || ["spawn", "Lock.new", "Lock<", "Chan", "extern", "http.", "tcp.", "db."].iter().any(|s| src.contains(s))
    };
    let cases: Vec<Case> = run_cases().into_iter().chain(example_cases()).filter(|c| !native_only(c)).collect();
    assert!(cases.len() > 20);
    run_all(cases, Target::Wasi { size });
}

#[test]
fn run_wasi_speed() {
    run_wasi(false);
}

#[test]
fn run_wasi_size() {
    run_wasi(true);
}

/// Sends one HTTP/1.1 request and returns (status line, body).
fn http(port: u16, method: &str, path: &str, body: &str) -> (String, String) {
    use std::io::Read;
    // the examples print their "listening" line just before binding: retry briefly
    let mut tries = 0;
    let mut s = loop {
        match std::net::TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => break s,
            Err(e) if tries < 100 => {
                let _ = e;
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => panic!("cannot connect to port {}: {}", port, e),
        }
    };
    s.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    let req = format!("{} {} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", method, path, body.len(), body);
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out.lines().next().unwrap_or("").to_string();
    let body = out.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

/// Builds an example server, starts it on a free port and waits for its first stdout line.
fn start_server(name: &str) -> (std::process::Child, u16, PathBuf) {
    use std::io::BufRead;
    let src = root().join(format!("examples/{}.kl", name));
    let inputs = driver::inputs_for(&src.display().to_string(), false).unwrap();
    let mut diags = Diags::default();
    let c = driver::check(&inputs, &mut diags);
    assert!(!diags.has_errors());
    let (csrc, link) = driver::emit_c(&c, false);
    let dir = work_dir();
    let exe = dir.join(name);
    driver::compile_c(&csrc, &link, &exe).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Command::new(&exe).env("PORT", port.to_string()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains(&port.to_string()), "unexpected first line: {}", line);
    (child, port, dir)
}

#[test]
fn run_http_examples() {
    let (mut hello, port, d1) = start_server("http_hello");
    let r1 = http(port, "GET", "/hello?name=ada", "");
    let r2 = http(port, "GET", "/hello", "");
    let r3 = http(port, "GET", "/nope", "");
    let _ = hello.kill();
    let _ = hello.wait();
    let _ = std::fs::remove_dir_all(d1);
    assert_eq!(r1, ("HTTP/1.1 200 OK".into(), "hello, ada! (request #1)\n".into()));
    assert_eq!(r2.1, "hello, world! (request #2)\n");
    assert!(r3.0.starts_with("HTTP/1.1 404"), "{:?}", r3);

    let (mut kv, port, d2) = start_server("http_kv");
    let a = http(port, "PUT", "/kv/a", "1");
    let b = http(port, "GET", "/kv/a", "");
    let st = http(port, "GET", "/stats", "");
    let del = http(port, "DELETE", "/kv/a", "");
    let gone = http(port, "GET", "/kv/a", "");
    let bad = http(port, "POST", "/kv/a", "");
    let _ = kv.kill();
    let _ = kv.wait();
    let _ = std::fs::remove_dir_all(d2);
    assert_eq!(a.1, "stored\n");
    assert_eq!(b.1, "1");
    assert_eq!(st.1, "{\"keys\":1,\"writes\":1}");
    assert_eq!(del.1, "deleted\n");
    assert!(gone.0.starts_with("HTTP/1.1 404"), "{:?}", gone);
    assert!(bad.0.starts_with("HTTP/1.1 405"), "{:?}", bad);
}
