//! The `keel` command.
use keel::diag::Diags;
use keel::driver::{self, Checked};
use std::process::exit;

mod app;
mod dap;
mod pkg;
mod lsp;

const USAGE: &str = "usage: keel <command> [path] [flags]
  build [path] [-o out] [--size]  compile to native code (--size favors smaller binaries)
  build [path] [-o out] --freestanding  experimental x86_64 ELF kernel
  build [path] [-o out] --debug  keep debug information (-O0 -g; macOS writes <out>.dSYM)
  wasm [path] [-o out] [--size]   compile a WASI Preview 1 command
  run [path] [args...]       compile and run
  test [path]                compile and run the tests in *.test.kl (with contracts)
  check [path] [--json]      report diagnostics only
  fmt [paths...] [--compact] [--check]   format files in place (--check: list unformatted files, exit 1)
  audit [path] [--json]      list every unsafe block, extern fn and +unsafe function
  iface [path] [--check]     write x.kli interface files (--check: exit 1 if any is stale)
  emit-c [path] [--test] [--debug]   print the generated C (--debug: with #line directives)
  app <command> [dir]        native apps: new, run, build, test, check, render, package
  lsp [project]              serve editor requests over standard I/O
  debug                      debugger adapter for editors: DAP over stdin/stdout, built on lldb-dap
  pkg add|update|remove|list|verify   vendor packages from a directory or git
  guide [module|list]        show the agent guide or a standard module API
  version                    print the compiler version
path is a .kl file or a project directory (sources in dir/src, or dir); default '.'";

/// Parsed command line: positional arguments and flags.
struct Args {
    cmd: String,
    pos: Vec<String>,
    json: bool,
    check: bool,
    test: bool,
    size: bool,
    freestanding: bool,
    debug: bool,
    compact: bool,
    out: Option<String>,
}

fn parse_args() -> Args {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() || matches!(raw[0].as_str(), "-h" | "--help" | "help") {
        println!("{}", USAGE);
        exit(if raw.is_empty() { 2 } else { 0 })
    }
    if matches!(raw[0].as_str(), "-V" | "--version" | "version") {
        println!("keel {}", env!("CARGO_PKG_VERSION"));
        exit(0)
    }
    if raw[0] == "app" {
        app::main(&raw[1..])
    }
    let mut a = Args { cmd: raw[0].clone(), pos: vec![], json: false, check: false, test: false, size: false, freestanding: false, debug: false, compact: false, out: None };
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
            "--compact" if a.cmd == "fmt" => a.compact = true,
            "--freestanding" if a.cmd == "build" => a.freestanding = true,
            "--debug" if matches!(a.cmd.as_str(), "build" | "emit-c") => a.debug = true,
            "--json" => a.json = true,
            "--check" => a.check = true,
            "--size" if matches!(a.cmd.as_str(), "build" | "wasm") => a.size = true,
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
    if a.debug && (a.size || a.freestanding) {
        fail_input("--debug cannot be combined with --size or --freestanding");
    }
    a
}

/// A .kl file, or a directory with .kl sources.
fn is_program_path(p: &str) -> bool {
    let path = std::path::Path::new(p);
    (path.is_file() && p.ends_with(".kl")) || path.is_dir()
}

fn fail_input(e: &str) -> ! {
    eprintln!("error: {}", e);
    exit(2)
}

fn front(path: &str, tests: bool, json: bool, need_main: bool) -> Checked {
    front_opts(path, tests, json, need_main, true)
}

fn front_opts(path: &str, tests: bool, json: bool, need_main: bool, ifaces: bool) -> Checked {
    front_target(path, tests, json, need_main, ifaces, false)
}

fn front_target(path: &str, tests: bool, json: bool, need_main: bool, ifaces: bool, freestanding: bool) -> Checked {
    let inputs = driver::inputs_for(path, tests).unwrap_or_else(|e| fail_input(&e));
    let mut diags = Diags::default();
    let c = driver::check(&inputs, &mut diags);
    if freestanding && !diags.has_errors() {
        driver::require_kernel(&c, &mut diags);
    } else if need_main && !diags.has_errors() {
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

fn build(path: &str, args: &Args, out: &std::path::Path) {
    let tests = args.cmd == "test";
    let c = front_target(path, tests, false, !tests, true, args.freestanding);
    let c_files = driver::c_sources_for(path);
    let result = if args.freestanding {
        driver::compile_kernel(&c, c_files, out, args.size)
    } else if args.cmd == "wasm" || args.size {
        let (src, mut link) = driver::emit_c(&c, tests);
        link.c_files = c_files;
        if args.cmd == "wasm" {
            driver::compile_wasm(&src, &link, out, args.size)
        } else {
            driver::compile_with_size(&src, &link, out, true)
        }
    } else {
        let (units, mut link) = driver::emit_units(&c, tests);
        link.c_files = c_files;
        match args.cmd.as_str() {
            "run" => driver::compile_run(path, &units, &link, out),
            "build" => driver::compile_build(path, &units, &link, out),
            _ => driver::compile_any(path, &units, &link, out),
        }
    };
    std::mem::forget(c);
    if let Err(e) = result {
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
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    for attempt in 0..100 {
        let dir = std::env::temp_dir().join(format!("keel-run-{}-{}", std::process::id(), attempt));
        match builder.create(&dir) {
            Ok(()) => return driver::exe_path(&dir.join(program_name(path)).display().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => fail_input(&format!("cannot create {}: {}", dir.display(), e)),
        }
    }
    fail_input("cannot create temporary run directory")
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
        } else if p.extension().is_some_and(|e| e == "kl") {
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
        let format = if a.compact { keel::fmt::compact } else { keel::fmt::format };
        match format(&src) {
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

fn guide(args: &[String]) {
    let topic = match args {
        [] => return print!("{}", include_str!("../../AGENT_GUIDE.md")),
        [name] => name.as_str(),
        _ => fail_input("usage: keel guide [module|list]"),
    };
    if topic == "list" {
        for (name, _) in driver::STD_FILES { println!("{name}"); }
        return;
    }
    let Some((name, src)) = driver::STD_FILES.iter().find(|(name, _)| *name == topic) else {
        fail_input("unknown module, use keel guide list");
    };
    let mut diags = Diags::default();
    let parsed = keel::parser::parse_file(src, 0, name, true, &keel::parser::IdGen::new(), &mut diags);
    if diags.has_errors() { fail_input("could not parse the embedded standard module"); }
    print!("{}", keel::iface::declarations(&parsed.file, src));
}

fn main() {
    let a = parse_args();
    // Read by the driver's C flags and cache, before any build thread starts. A debugger session
    // always builds with debug information.
    if a.debug || a.cmd == "debug" {
        std::env::set_var("KEEL_DEBUG", "1");
    }
    let path = a.pos.first().cloned().unwrap_or_else(|| ".".into());
    let path = path.as_str();
    match a.cmd.as_str() {
        "lsp" => lsp::run(a.pos.first().map(String::as_str)).unwrap_or_else(|e| fail_input(&e.to_string())),
        "debug" => {
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                fail_input("keel debug is a debugger adapter: an editor starts it and talks DAP over stdin and stdout");
            }
            dap::run().unwrap_or_else(|e| fail_input(&e.to_string()))
        }
        "pkg" => pkg::run(&a.pos).unwrap_or_else(|e| fail_input(&e.to_string())),
        "guide" => guide(&a.pos),
        "wasm" => {
            let out = a.out.clone().unwrap_or_else(|| format!("{}.wasm", program_name(path)));
            build(path, &a, std::path::Path::new(&out));
        }
        "build" => {
            let out = a.out.clone().unwrap_or_else(|| {
                if std::path::Path::new(path).is_dir() {
                    std::path::Path::new(path).join(program_name(path)).display().to_string()
                } else {
                    path.trim_end_matches(".kl").to_string()
                }
            });
            build(path, &a, &driver::exe_path(&out));
        }
        "run" => {
            let exe = temp_exe(path);
            build(path, &a, &exe);
            run_exe(&exe, &a.pos[1..])
        }
        "test" => {
            let exe = temp_exe(path);
            build(path, &a, &exe);
            run_exe(&exe, &a.pos[1.min(a.pos.len())..])
        }
        "check" => {
            // exiting is cheaper than freeing the program piece by piece
            std::mem::forget(front(path, true, a.json, false));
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
