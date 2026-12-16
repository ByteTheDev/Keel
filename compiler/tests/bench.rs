//! The Keel solutions of the 30-task benchmark (bench/tasks) must keep producing their expected
//! output. The Rust and Go solutions are checked by bench/run.py, which needs those toolchains.
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn benchmark_keel_solutions() {
    let tasks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bench/tasks");
    let out = std::env::temp_dir().join(format!("keel-bench-test-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    let mut names: Vec<_> = std::fs::read_dir(&tasks).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    names.sort();
    assert_eq!(names.len(), 30);
    let mut failures = vec![];
    for d in names {
        let name = d.file_name().unwrap().to_string_lossy().to_string();
        let exe = out.join(&name);
        let b = Command::new(env!("CARGO_BIN_EXE_keel")).arg("build").arg(d.join("main.kl")).arg("-o").arg(&exe).output().unwrap();
        if !b.status.success() {
            failures.push(format!("{}: build failed: {}", name, String::from_utf8_lossy(&b.stderr)));
            continue;
        }
        let args: Vec<String> = std::fs::read_to_string(d.join("args.txt")).unwrap_or_default().split_whitespace().map(String::from).collect();
        let input = std::fs::read(d.join("input.txt")).unwrap_or_default();
        let mut child = Command::new(&exe).args(&args).current_dir(&d).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let feeder = std::thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(&input);
        });
        let o = child.wait_with_output().unwrap();
        feeder.join().unwrap();
        let expected = std::fs::read(d.join("expected.txt")).unwrap();
        let status: i32 = std::fs::read_to_string(d.join("expected_status.txt")).map(|s| s.trim().parse().unwrap()).unwrap_or(0);
        if o.stdout != expected || o.status.code() != Some(status) {
            failures.push(format!("{}: wrong output or status {:?}\n{}", name, o.status.code(), String::from_utf8_lossy(&o.stderr)));
        }
    }
    let _ = std::fs::remove_dir_all(&out);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
