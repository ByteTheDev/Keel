//! Loading sources (standard library plus user files) and running the front-end passes.
use crate::diag::{Diag, Diags};
use crate::parser::{parse_file, IdGen};
use crate::resolve::{self, Program, STD_MODULES};
use crate::span::{SourceFile, SourceMap, Span};

/// The standard library sources, embedded in the compiler.
pub const STD_FILES: &[(&str, &str)] = &[
    ("prelude", include_str!("../std/prelude.kl")),
    ("io", include_str!("../std/io.kl")),
    ("os", include_str!("../std/os.kl")),
    ("fs", include_str!("../std/fs.kl")),
    ("time", include_str!("../std/time.kl")),
    ("fmt", include_str!("../std/fmt.kl")),
    ("math", include_str!("../std/math.kl")),
    ("json", include_str!("../std/json.kl")),
    ("tcp", include_str!("../std/tcp.kl")),
    ("http", include_str!("../std/http.kl")),
    ("db", include_str!("../std/db.kl")),
];

/// One user source file.
#[derive(Clone, Debug)]
pub struct Input {
    pub path: String,
    pub src: String,
    pub module: String,
    pub is_test: bool,
}

impl Input {
    pub fn new(path: &str, src: &str, module: &str, is_test: bool) -> Input {
        Input { path: path.into(), src: src.into(), module: module.into(), is_test }
    }
}

/// Parses the standard library and the inputs and resolves names.
pub fn load(inputs: &[Input], diags: &mut Diags) -> Program {
    let mut sm = SourceMap::default();
    let ids = IdGen::new();
    let mut files = vec![];
    let mut comments = vec![];
    for (m, src) in STD_FILES {
        let fid = sm.add(SourceFile::new(&format!("<std>/{}.kl", m), src.to_string(), m, false, true));
        let r = parse_file(src, fid, m, true, &ids, diags);
        files.push(r.file);
        comments.push(r.comments);
    }
    for inp in inputs {
        let fid = sm.add(SourceFile::new(&inp.path, inp.src.clone(), &inp.module, inp.is_test, false));
        if STD_MODULES.contains(&inp.module.as_str()) || inp.module == resolve::PRELUDE {
            diags.push(Diag::new("E503", Span::new(fid, 0, 0), format!("module '{}' is a standard module name", inp.module)));
        }
        let r = parse_file(&inp.src, fid, &inp.module, false, &ids, diags);
        files.push(r.file);
        comments.push(r.comments);
    }
    resolve::build(sm, files, comments, ids, diags)
}

/// The C runtime, embedded in the compiler.
pub const RT_FILES: &[(&str, &str)] = &[
    ("keel.h", include_str!("../rt/keel.h")),
    ("core.c", include_str!("../rt/core.c")),
    ("net.c", include_str!("../rt/net.c")),
    ("db.c", include_str!("../rt/db.c")),
];

/// A program after every front-end pass.
pub struct Checked {
    pub program: Program,
    pub info: crate::typeck::TypeInfo,
}

/// Runs every front-end pass: parsing, name resolution, types, effects and ownership.
pub fn check(inputs: &[Input], diags: &mut Diags) -> Checked {
    let program = load(inputs, diags);
    let info = crate::typeck::check(&program, diags);
    if !diags.has_errors() {
        crate::effects::check(&program, &info, diags);
        crate::ownck::check(&program, &info, diags);
    }
    Checked { program, info }
}

/// Lowers a checked program and prints it as C. `tests` builds the test runner instead of main.
pub fn emit_c(c: &Checked, tests: bool) -> (String, bool) {
    let m = crate::lower::lower(&c.program, &c.info, crate::lower::Options { tests });
    (crate::cgen::emit(&m), m.uses_db)
}

fn fnv(s: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn c_compiler() -> String {
    std::env::var("KEEL_CC").or_else(|_| std::env::var("CC")).unwrap_or_else(|_| "cc".into())
}

const CFLAGS: &[&str] = &["-std=c11", "-O2", "-fno-strict-aliasing", "-fwrapv"];

/// C flags; `KEEL_SANITIZE=1` adds AddressSanitizer and UBSan, `KEEL_SANITIZE=thread`
/// ThreadSanitizer (runtime included).
fn cflags() -> Vec<String> {
    let mut v: Vec<String> = CFLAGS.iter().map(|s| s.to_string()).collect();
    let san = std::env::var("KEEL_SANITIZE").unwrap_or_default();
    let extra: &[&str] = match san.as_str() {
        "1" | "address" => &["-fsanitize=address,undefined", "-fno-sanitize-recover=undefined"],
        "thread" => &["-fsanitize=thread"],
        _ => &[],
    };
    if !extra.is_empty() {
        v.retain(|f| f != "-O2");
        v.extend(["-O1", "-g", "-fno-omit-frame-pointer"].iter().map(|s| s.to_string()));
        v.extend(extra.iter().map(|s| s.to_string()));
    }
    v
}

fn run_cc(args: &[String]) -> Result<(), String> {
    let cc = c_compiler();
    let out = std::process::Command::new(&cc).args(args).output().map_err(|e| format!("cannot run C compiler '{}': {}", cc, e))?;
    if !out.status.success() {
        return Err(format!("C compiler failed ({}):\n{}", cc, String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

/// Compiles the runtime once per runtime version into a cache directory; returns the directory.
fn runtime_dir() -> Result<std::path::PathBuf, String> {
    let mut all = Vec::new();
    for (n, s) in RT_FILES {
        all.extend_from_slice(n.as_bytes());
        all.extend_from_slice(s.as_bytes());
    }
    all.extend_from_slice(c_compiler().as_bytes());
    for f in cflags() {
        all.extend_from_slice(f.as_bytes());
    }
    let base = std::env::var("KEEL_CACHE").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("keel-cache"));
    let dir = base.join(format!("rt-{:016x}", fnv(&all)));
    if dir.join("done").exists() {
        return Ok(dir);
    }
    let tmp = base.join(format!("rt-tmp-{}-{}", std::process::id(), fnv(&all)));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("cannot create {}: {}", tmp.display(), e))?;
    for (n, s) in RT_FILES {
        std::fs::write(tmp.join(n), s).map_err(|e| e.to_string())?;
    }
    for n in ["core", "net", "db"] {
        let mut args = cflags();
        args.extend(["-c".into(), tmp.join(format!("{}.c", n)).display().to_string(), "-o".into(), tmp.join(format!("{}.o", n)).display().to_string()]);
        run_cc(&args)?;
    }
    std::fs::write(tmp.join("done"), "").map_err(|e| e.to_string())?;
    if std::fs::rename(&tmp, &dir).is_err() {
        // Another process won the race; use its copy.
        let _ = std::fs::remove_dir_all(&tmp);
    }
    Ok(dir)
}

/// Compiles generated C into an executable at `out`.
pub fn compile_c(src: &str, uses_db: bool, out: &std::path::Path) -> Result<(), String> {
    let rt = runtime_dir()?;
    let cfile = out.with_extension("c");
    std::fs::write(&cfile, src).map_err(|e| format!("cannot write {}: {}", cfile.display(), e))?;
    let mut args = cflags();
    if std::env::var("KEEL_CWARN").is_err() {
        args.push("-w".into());
    }
    args.push(format!("-I{}", rt.display()));
    args.push(cfile.display().to_string());
    args.push(rt.join("core.o").display().to_string());
    args.push(rt.join("net.o").display().to_string());
    if uses_db {
        args.push(rt.join("db.o").display().to_string());
    }
    args.extend(["-o".into(), out.display().to_string(), "-lpthread".into(), "-lm".into()]);
    if uses_db {
        args.push("-lsqlite3".into());
    }
    let r = run_cc(&args);
    if r.is_ok() && std::env::var("KEEL_KEEP_C").is_err() {
        let _ = std::fs::remove_file(&cfile);
    }
    r
}

/// The inputs for a program path: `x.kl` plus its sibling `x.test.kl` when `tests` is set.
pub fn inputs_for(path: &str, tests: bool) -> Result<Vec<Input>, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {}", path, e))?;
    let mut v = vec![Input::new(path, &src, "main", false)];
    if tests {
        let t = format!("{}.test.kl", path.trim_end_matches(".kl"));
        if let Ok(ts) = std::fs::read_to_string(&t) {
            v.push(Input::new(&t, &ts, "main", true));
        }
    }
    Ok(v)
}
