//! The `keel` command.
use keel::diag::Diags;
use keel::driver::{self, Checked};
use std::process::exit;

const USAGE: &str = "usage: keel <command> [args]
  build <file.kl> [-o out]   compile to a native executable
  run <file.kl> [args...]    compile and run
  test <file.kl>             compile and run the tests in <file>.test.kl
  check <file.kl> [--json]   report diagnostics only
  emit-c <file.kl> [--test]  print the generated C";

fn front(path: &str, tests: bool, json: bool) -> Checked {
    front_with(path, tests, json, false)
}

fn front_with(path: &str, tests: bool, json: bool, need_main: bool) -> Checked {
    let inputs = driver::inputs_for(path, tests).unwrap_or_else(|e| {
        eprintln!("error: {}", e);
        exit(2)
    });
    let mut diags = Diags::default();
    let c = driver::check(&inputs, &mut diags);
    if need_main && !diags.has_errors() {
        driver::require_main(&c, &mut diags);
    }
    let ds = diags.sorted();
    for d in &ds {
        if json {
            println!("{}", d.render_json(&c.program.sm));
        } else {
            eprintln!("{}", d.render(&c.program.sm));
        }
    }
    if diags.has_errors() {
        exit(1)
    }
    c
}

fn build(path: &str, tests: bool, out: &std::path::Path) {
    let c = front_with(path, tests, false, !tests);
    let (src, db) = driver::emit_c(&c, tests);
    if let Err(e) = driver::compile_c(&src, db, out) {
        eprintln!("error: {}", e);
        exit(3)
    }
}

fn temp_exe(path: &str) -> std::path::PathBuf {
    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "main".into());
    let dir = std::env::temp_dir().join(format!("keel-run-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir.join(stem)
}

fn run_exe(exe: &std::path::Path, args: &[String]) -> ! {
    let st = std::process::Command::new(exe).args(args).status();
    if let Some(d) = exe.parent() {
        let _ = std::fs::remove_dir_all(d);
    }
    match st {
        Ok(s) => exit(s.code().unwrap_or(101)),
        Err(e) => {
            eprintln!("error: cannot run {}: {}", exe.display(), e);
            exit(3)
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("{}", USAGE);
        exit(2)
    }
    // run/test pass everything after the file to the program; elsewhere flags may come first.
    let path = if matches!(args[0].as_str(), "run" | "test") {
        args[1].as_str()
    } else {
        let mut skip = false;
        let found = args[1..].iter().find(|a| {
            let s = std::mem::replace(&mut skip, a.as_str() == "-o");
            !s && !a.starts_with('-')
        });
        match found {
            Some(p) => p.as_str(),
            None => {
                eprintln!("{}", USAGE);
                exit(2)
            }
        }
    };
    match args[0].as_str() {
        "build" => {
            let out = match args.iter().position(|a| a == "-o") {
                Some(i) if i + 1 < args.len() => args[i + 1].clone(),
                _ => path.trim_end_matches(".kl").to_string(),
            };
            build(path, false, std::path::Path::new(&out));
        }
        "run" => {
            let exe = temp_exe(path);
            build(path, false, &exe);
            run_exe(&exe, &args[2..])
        }
        "test" => {
            let exe = temp_exe(path);
            build(path, true, &exe);
            run_exe(&exe, &args[2..])
        }
        "check" => {
            let json = args.iter().any(|a| a == "--json");
            front(path, true, json);
        }
        "emit-c" => {
            let tests = args.iter().any(|a| a == "--test");
            let c = front(path, tests, false);
            print!("{}", driver::emit_c(&c, tests).0);
        }
        _ => {
            eprintln!("{}", USAGE);
            exit(2)
        }
    }
}
