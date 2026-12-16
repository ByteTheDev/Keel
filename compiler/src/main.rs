//! The `keel` command.
use keel::diag::Diags;
use keel::driver::{self, Checked};
use std::process::exit;

const USAGE: &str = "usage: keel <command> [path] [flags]
  build [path] [-o out]      compile to a native executable
  run [path] [args...]       compile and run
  test [path]                compile and run the tests in *.test.kl (with contracts)
  check [path] [--json]      report diagnostics only
  fmt [paths...] [--check]   format files in place (--check: list unformatted files, exit 1)
  audit [path] [--json]      list every unsafe block, extern fn and +unsafe function
  iface [path] [--check]     write x.kli interface files (--check: exit 1 if any is stale)
  emit-c [path] [--test]     print the generated C
path is a .kl file or a project directory (sources in dir/src, or dir); default '.'";

/// Parsed command line: positional arguments and flags.
struct Args {
    cmd: String,
    pos: Vec<String>,
    json: bool,
    check: bool,
    test: bool,
    out: Option<String>,
}

fn parse_args() -> Args {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() || matches!(raw[0].as_str(), "-h" | "--help" | "help") {
        println!("{}", USAGE);
        exit(if raw.is_empty() { 2 } else { 0 })
    }
    let mut a = Args { cmd: raw[0].clone(), pos: vec![], json: false, check: false, test: false, out: None };
    let mut i = 1;
    // `run` passes everything after the program path to the program unchanged
    if a.cmd == "run" {
        if i < raw.len() && is_program_path(&raw[i]) {
            a.pos.push(raw[i].clone());
            i += 1;
        } else {
            a.pos.push(".".into());
        }
        if i < raw.len() && raw[i] == "--" {
            i += 1;
        }
        a.pos.extend(raw[i..].iter().cloned());
        return a;
    }
    while i < raw.len() {
        match raw[i].as_str() {
            "--json" => a.json = true,
            "--check" => a.check = true,
            "--test" => a.test = true,
            "-o" => {
                i += 1;
                a.out = raw.get(i).cloned();
            }
            f if f.starts_with('-') => {
                eprintln!("error: unknown flag {}\n{}", f, USAGE);
                exit(2)
            }
            p => a.pos.push(p.to_string()),
        }
        i += 1;
    }
    a
}

/// A .kl file, or a directory with .kl sources.
fn is_program_path(p: &str) -> bool {
    let path = std::path::Path::new(p);
    (path.is_file() && p.ends_with(".kl")) || path.is_dir()
}

fn fail_input(e: &str, json: bool) -> ! {
    // project-level diagnostics (E505) come back as rendered one-line diagnostics
    if let Some(rest) = e.strip_prefix("E5") {
        let code = format!("E5{}", &rest[..2]);
        let body = &rest[3..];
        if json {
            let (loc, msg) = body.split_once(' ').unwrap_or((body, ""));
            let mut parts = loc.rsplitn(3, ':');
            let col = parts.next().unwrap_or("1");
            let line = parts.next().unwrap_or("1");
            let file = parts.next().unwrap_or("");
            println!("{{\"code\":\"{}\",\"file\":{},\"line\":{},\"col\":{},\"msg\":{},\"why\":null,\"fix\":null}}", code, jstr(file), line, col, jstr(msg));
        } else {
            eprintln!("{}", e);
        }
        exit(1)
    }
    eprintln!("error: {}", e);
    exit(2)
}

fn jstr(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn front(path: &str, tests: bool, json: bool, need_main: bool) -> Checked {
    front_opts(path, tests, json, need_main, true)
}

fn front_opts(path: &str, tests: bool, json: bool, need_main: bool, ifaces: bool) -> Checked {
    let inputs = driver::inputs_for(path, tests).unwrap_or_else(|e| fail_input(&e, json));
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
    // a project keeps its interface files current
    if ifaces && std::path::Path::new(path).is_dir() {
        if let Err(e) = write_ifaces(&c, false) {
            eprintln!("error: {}", e);
            exit(2)
        }
    }
    c
}

/// Writes (or with `check`, compares) the .kli file of every user source file. Returns the
/// stale files.
fn write_ifaces(c: &Checked, check: bool) -> Result<Vec<String>, String> {
    let mut stale = vec![];
    for (fid, f) in c.program.sm.files.iter().enumerate() {
        if f.is_std || f.is_test {
            continue;
        }
        let kli = format!("{}.kli", f.path.trim_end_matches(".kl"));
        let text = keel::iface::interface(&c.program, fid as u32);
        let old = std::fs::read_to_string(&kli).unwrap_or_default();
        if old != text {
            stale.push(kli.clone());
            if !check {
                std::fs::write(&kli, &text).map_err(|e| format!("cannot write {}: {}", kli, e))?;
            }
        }
    }
    Ok(stale)
}

fn build(path: &str, tests: bool, out: &std::path::Path) {
    let c = front(path, tests, false, !tests);
    let (src, db) = driver::emit_c(&c, tests);
    if let Err(e) = driver::compile_c(&src, db, out) {
        eprintln!("error: {}", e);
        exit(3)
    }
}

/// The program's name: the file stem, or the project directory's name.
fn program_name(path: &str) -> String {
    let p = std::path::Path::new(path);
    let p = if p.is_dir() { p.canonicalize().unwrap_or_else(|_| p.to_path_buf()) } else { p.to_path_buf() };
    let name = if p.is_dir() { p.file_name() } else { p.file_stem() };
    name.map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "main".into())
}

fn temp_exe(path: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("keel-run-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir.join(program_name(path))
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

/// Every .kl file named by the paths (directories are searched recursively).
fn kl_files(paths: &[String]) -> Vec<String> {
    fn walk(p: &std::path::Path, out: &mut Vec<String>) {
        if p.is_dir() {
            let mut es: Vec<_> = std::fs::read_dir(p).map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).collect()).unwrap_or_default();
            es.sort();
            for e in es {
                let name = e.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if !name.starts_with('.') && name != "target" {
                    walk(&e, out);
                }
            }
        } else if p.extension().map_or(false, |e| e == "kl") {
            out.push(p.display().to_string());
        }
    }
    let mut out = vec![];
    for p in paths {
        walk(std::path::Path::new(p), &mut out);
    }
    out
}

fn fmt_cmd(a: &Args) {
    let paths = if a.pos.is_empty() { vec![".".to_string()] } else { a.pos.clone() };
    let files = kl_files(&paths);
    let mut bad = 0;
    let mut changed = 0;
    for f in &files {
        let src = match std::fs::read_to_string(f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read {}: {}", f, e);
                bad += 1;
                continue;
            }
        };
        // only well-formed files are formatted
        let mut diags = Diags::default();
        let mut sm = keel::span::SourceMap::default();
        let fid = sm.add(keel::span::SourceFile::new(f, src.clone(), "main", false, false));
        keel::parser::parse_file(&src, fid, "main", true, &keel::parser::IdGen::new(), &mut diags);
        if diags.has_errors() {
            for d in diags.sorted() {
                eprintln!("{}", d.render(&sm));
            }
            bad += 1;
            continue;
        }
        match keel::fmt::format(&src) {
            Some(out) if out == src => {}
            Some(out) => {
                changed += 1;
                if a.check {
                    println!("{}", f);
                } else if let Err(e) = std::fs::write(f, out) {
                    eprintln!("error: cannot write {}: {}", f, e);
                    bad += 1;
                }
            }
            None => {
                eprintln!("error: {}: the formatter could not format this file safely (please report it)", f);
                bad += 1;
            }
        }
    }
    if bad > 0 || (a.check && changed > 0) {
        exit(1)
    }
}

fn main() {
    let a = parse_args();
    let path = a.pos.first().cloned().unwrap_or_else(|| ".".into());
    let path = path.as_str();
    match a.cmd.as_str() {
        "build" => {
            let out = a.out.clone().unwrap_or_else(|| {
                if std::path::Path::new(path).is_dir() {
                    std::path::Path::new(path).join(program_name(path)).display().to_string()
                } else {
                    path.trim_end_matches(".kl").to_string()
                }
            });
            build(path, false, std::path::Path::new(&out));
        }
        "run" => {
            let exe = temp_exe(path);
            build(path, false, &exe);
            run_exe(&exe, &a.pos[1..])
        }
        "test" => {
            let exe = temp_exe(path);
            build(path, true, &exe);
            run_exe(&exe, &a.pos[1.min(a.pos.len())..])
        }
        "check" => {
            front(path, true, a.json, false);
        }
        "fmt" => fmt_cmd(&a),
        "audit" => {
            let c = front_opts(path, false, false, false, false);
            let items = keel::audit::audit(&c.program, &c.info);
            for it in &items {
                if a.json {
                    println!("{}", it.render_json(&c.program.sm));
                } else {
                    println!("{}", it.render(&c.program.sm));
                }
            }
            if !a.json {
                eprintln!("{} unsafe item{}", items.len(), if items.len() == 1 { "" } else { "s" });
            }
        }
        "iface" => {
            let c = front_opts(path, false, false, false, false);
            match write_ifaces(&c, a.check) {
                Ok(stale) => {
                    for s in &stale {
                        println!("{}", s);
                    }
                    if a.check && !stale.is_empty() {
                        exit(1)
                    }
                }
                Err(e) => {
                    eprintln!("error: {}", e);
                    exit(2)
                }
            }
        }
        "emit-c" => {
            let c = front_opts(path, a.test, false, false, false);
            print!("{}", driver::emit_c(&c, a.test).0);
        }
        _ => {
            eprintln!("{}", USAGE);
            exit(2)
        }
    }
}
