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
    ("ui", include_str!("../std/ui.kl")),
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
    let mut seen: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for inp in inputs {
        let fid = sm.add(SourceFile::new(&inp.path, inp.src.clone(), &inp.module, inp.is_test, false));
        if STD_MODULES.contains(&inp.module.as_str()) || inp.module == resolve::PRELUDE {
            diags.push(Diag::new("E503", Span::new(fid, 0, 0), format!("module '{}' is a standard module name", inp.module)));
        }
        if !inp.is_test {
            if let Some(prev) = seen.insert(&inp.module, &inp.path) {
                diags.push(Diag::new(
                    "E505",
                    Span::new(fid, 0, 0),
                    format!("module '{}' is defined twice (also {}); a module is named by its file stem, so rename one file", inp.module, prev),
                ));
            }
        }
        let r = parse_file(&inp.src, fid, &inp.module, false, &ids, diags);
        files.push(r.file);
        comments.push(r.comments);
    }
    crate::desugar::run(&mut files, &ids);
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
    let mut program = load(inputs, diags);
    // Syntax errors stop checking (as in Go): later passes would only see the parser's
    // recovery and report noise. E003s caused by a bad token just before are dropped too.
    if diags.list.iter().any(|d| d.code.starts_with("E0")) {
        diags.list.retain(|d| d.code.starts_with("E0"));
        let line = |d: &Diag| program.sm.files[d.span.file as usize].line_col(d.span.lo).0;
        let lexical: Vec<(u32, u32, u32)> =
            diags.list.iter().filter(|d| matches!(d.code, "E001" | "E002" | "E004" | "E005" | "E006")).map(|d| (d.span.file, d.span.lo, line(d))).collect();
        diags.list.retain(|d| {
            d.code != "E003" || !lexical.iter().any(|(f, lo, l)| *f == d.span.file && *lo <= d.span.lo && (line(d) == *l || line(d) == *l + 1))
        });
        return Checked { program, info: crate::typeck::TypeInfo::default() };
    }
    let mut info = crate::typeck::check(&program, diags);
    if !diags.has_errors() {
        crate::desugar::finish(&mut program, &mut info);
        crate::effects::check(&program, &info, diags);
        info.autocopies = crate::ownck::check(&program, &info, diags);
    }
    Checked { program, info }
}

/// E501 unless the program has `fn main` in module `main` (needed to build or run, not to
/// check or test).
pub fn require_main(c: &Checked, diags: &mut Diags) {
    let has = c.program.fns.iter().any(|f| f.name == "main" && f.module == "main" && f.owner.is_none() && !f.is_std && !f.is_test_file);
    if has {
        return;
    }
    let fid = c.program.sm.files.iter().position(|f| !f.is_std && !f.is_test && f.module == "main").or_else(|| c.program.sm.files.iter().position(|f| !f.is_std));
    if let Some(fid) = fid {
        let n = c.program.sm.files[fid].src.len() as u32;
        let end = Span::new(fid as u32, n, n);
        let sep = if c.program.sm.files[fid].src.ends_with('\n') || n == 0 { "" } else { "\n" };
        diags.push(Diag::new("E501", Span::new(fid as u32, 0, 0), "no fn main").fix(format!("{}\nfn main() {{ }}\n", sep), end));
    }
}

/// What an executable links besides the runtime.
#[derive(Clone, Debug, Default)]
pub struct Link {
    /// SQLite (the program uses `db`)
    pub db: bool,
    /// `-l` libraries from `extern "c:lib"` declarations
    pub libs: Vec<String>,
    /// the program's own C sources (see `c_sources_for`)
    pub c_files: Vec<String>,
}

/// Lowers a checked program and prints it as C. `tests` builds the test runner instead of main.
pub fn emit_c(c: &Checked, tests: bool) -> (String, Link) {
    let m = crate::lower::lower(&c.program, &c.info, crate::lower::Options { tests });
    (crate::cgen::emit(&m), Link { db: m.uses_db, libs: m.links.clone(), c_files: vec![] })
}

/// C sources compiled into a program: every `.c` file under a project's source root, or the
/// sibling `x.c` of a single file `x.kl`.
pub fn c_sources_for(path: &str) -> Vec<String> {
    let p = std::path::Path::new(path);
    if p.is_dir() {
        let mut v = vec![];
        let _ = walk_ext(&source_root(path), "c", &mut v);
        v.sort();
        v.iter().map(|p| p.display().to_string()).collect()
    } else {
        let c = format!("{}.c", path.trim_end_matches(".kl"));
        if std::path::Path::new(&c).is_file() {
            vec![c]
        } else {
            vec![]
        }
    }
}

fn fnv(s: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// The C compiler: `KEEL_CC`, the one installed next to keel (`toolchain/bin/gcc`, which the
/// Windows installer provides), `CC`, or the first of cc, gcc and clang on PATH.
pub fn c_compiler() -> String {
    if let Ok(c) = std::env::var("KEEL_CC") {
        return c;
    }
    let gcc = format!("gcc{}", std::env::consts::EXE_SUFFIX);
    if let Some(root) = std::env::current_exe().ok().and_then(|e| e.canonicalize().ok()).and_then(|e| Some(e.parent()?.parent()?.to_path_buf())) {
        let c = root.join("toolchain").join("bin").join(gcc);
        if c.is_file() {
            // without the \\?\ prefix, which gcc cannot use to find its own files
            return c.display().to_string().trim_start_matches(r"\\?\").to_string();
        }
    }
    if let Ok(c) = std::env::var("CC") {
        return c;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    ["cc", "gcc", "clang"]
        .iter()
        .find(|c| std::env::split_paths(&path).any(|d| d.join(format!("{}{}", c, std::env::consts::EXE_SUFFIX)).is_file()))
        .unwrap_or(&"cc")
        .to_string()
}

/// The file an executable named `out` is written to (`.exe` on Windows).
pub fn exe_path(out: &str) -> std::path::PathBuf {
    let suffix = std::env::consts::EXE_SUFFIX;
    if suffix.is_empty() || out.to_lowercase().ends_with(suffix) {
        out.into()
    } else {
        format!("{}{}", out, suffix).into()
    }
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

/// Runs the C compiler with `args`; the error carries its output.
pub fn run_cc(args: &[String]) -> Result<(), String> {
    let cc = c_compiler();
    let mut cmd = std::process::Command::new(&cc);
    // gcc on Windows loads DLLs and tools from its own directory
    if let Some(dir) = std::path::Path::new(&cc).parent().filter(|d| cfg!(windows) && d.is_dir()) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(p) = std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path))) {
            cmd.env("PATH", p);
        }
    }
    let out = cmd.args(args).output().map_err(|e| {
        format!("cannot run C compiler '{}': {}\nkeel needs a C compiler (gcc or clang) on PATH, or its path in KEEL_CC", cc, e)
    })?;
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
    // Unique per call: threads of one process (e.g. parallel tests) must not share it.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = base.join(format!("rt-tmp-{}-{}-{:016x}", std::process::id(), seq, fnv(&all)));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("cannot create {}: {}", tmp.display(), e))?;
    for (n, s) in RT_FILES {
        std::fs::write(tmp.join(n), s).map_err(|e| e.to_string())?;
    }
    for n in ["core", "net"] {
        compile_rt(&tmp, n)?;
    }
    std::fs::write(tmp.join("done"), "").map_err(|e| e.to_string())?;
    if std::fs::rename(&tmp, &dir).is_err() {
        // Another process won the race; use its copy.
        let _ = std::fs::remove_dir_all(&tmp);
    }
    Ok(dir)
}

fn compile_rt(dir: &std::path::Path, name: &str) -> Result<(), String> {
    // write under a unique name, then rename: another process may be doing the same
    let tmp = dir.join(format!("{}-{}-{:?}.o", name, std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
    let mut args = cflags();
    args.extend(["-c".into(), dir.join(format!("{}.c", name)).display().to_string(), "-o".into(), tmp.display().to_string()]);
    run_cc(&args)?;
    let o = dir.join(format!("{}.o", name));
    if std::fs::rename(&tmp, &o).is_err() {
        let _ = std::fs::remove_file(&tmp);
        if !o.exists() {
            return Err(format!("cannot write {}", o.display()));
        }
    }
    Ok(())
}

/// Compiles generated C into an executable at `out`.
pub fn compile_c(src: &str, link: &Link, out: &std::path::Path) -> Result<(), String> {
    let rt = runtime_dir()?;
    let cfile = out.with_extension("c");
    std::fs::write(&cfile, src).map_err(|e| format!("cannot write {}: {}", cfile.display(), e))?;
    let mut args = cflags();
    if std::env::var("KEEL_CWARN").is_err() {
        args.push("-w".into());
    }
    args.push(format!("-I{}", rt.display()));
    args.push(cfile.display().to_string());
    args.extend(link.c_files.iter().cloned());
    args.push(rt.join("core.o").display().to_string());
    args.push(rt.join("net.o").display().to_string());
    if link.db {
        // only programs that use `db` need SQLite's headers
        if !rt.join("db.o").exists() {
            compile_rt(&rt, "db")?;
        }
        args.push(rt.join("db.o").display().to_string());
    }
    args.extend(["-o".into(), out.display().to_string()]);
    args.extend(link.libs.iter().map(|l| format!("-l{}", l)));
    args.extend(["-lpthread".into(), "-lm".into()]);
    if link.db {
        args.push("-lsqlite3".into());
    }
    if cfg!(windows) {
        // self-contained executables with the same 8 MB main stack as Linux
        args.extend(["-lws2_32", "-static", "-Wl,--stack,8388608"].iter().map(|s| s.to_string()));
        if std::env::var("KEEL_SANITIZE").is_err() && !c_compiler().contains("clang") {
            args.push("-s".into());
        }
    }
    let r = run_cc(&args);
    if r.is_ok() && std::env::var("KEEL_KEEP_C").is_err() {
        let _ = std::fs::remove_file(&cfile);
    }
    r
}

/// The inputs for a program path: a single `x.kl` file (module `main`, plus its sibling
/// `x.test.kl` when `tests` is set), or a project directory (see `project_files`).
pub fn inputs_for(path: &str, tests: bool) -> Result<Vec<Input>, String> {
    if std::path::Path::new(path).is_dir() {
        let files = project_files(path)?;
        let mut v = vec![];
        for f in files {
            if f.is_test && !tests {
                continue;
            }
            let src = std::fs::read_to_string(&f.path).map_err(|e| format!("cannot read {}: {}", f.path, e))?;
            v.push(Input::new(&f.path, &src, &f.module, f.is_test));
        }
        return Ok(v);
    }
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

/// One source file of a project.
#[derive(Clone, Debug)]
pub struct ProjectFile {
    pub path: String,
    pub module: String,
    pub is_test: bool,
}

/// The source root of a project directory: `dir/src` if it exists, else `dir` itself.
pub fn source_root(dir: &str) -> std::path::PathBuf {
    let d = std::path::Path::new(dir);
    if d.join("src").is_dir() {
        d.join("src")
    } else {
        d.to_path_buf()
    }
}

/// Every `.kl` file under a project's source root, sorted by path. A file's module is its file
/// stem (`src/net/http_util.kl` is module `http_util`; directories only organize files);
/// `x.test.kl` belongs to module `x`. Two source files with the same stem are reported by
/// `load` (E505).
pub fn project_files(dir: &str) -> Result<Vec<ProjectFile>, String> {
    let root = source_root(dir);
    let mut paths = vec![];
    walk(&root, &mut paths).map_err(|e| format!("cannot read {}: {}", root.display(), e))?;
    paths.sort();
    let mut out: Vec<ProjectFile> = vec![];
    for p in paths {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let (stem, is_test) = match name.strip_suffix(".test.kl") {
            Some(s) => (s.to_string(), true),
            None => (name.trim_end_matches(".kl").to_string(), false),
        };
        let path = p.display().to_string();
        out.push(ProjectFile { path, module: stem, is_test });
    }
    if out.iter().all(|f| f.is_test) {
        return Err(format!("no .kl files in {}", root.display()));
    }
    Ok(out)
}

fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    walk_ext(d, "kl", out)
}

fn walk_ext(d: &std::path::Path, ext: &str, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    for e in std::fs::read_dir(d)? {
        let p = e?.path();
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            walk_ext(&p, ext, out)?;
        } else if p.extension().is_some_and(|e| e == ext) {
            out.push(p);
        }
    }
    Ok(())
}

/// Test helpers shared by the unit tests of every pass.
#[cfg(test)]
pub(crate) mod testutil {
    use super::*;

    /// Checks a one-file program (module `main`); returns the result and the error codes.
    pub fn check_src(src: &str) -> (Checked, Vec<&'static str>) {
        check_with_test(src, None)
    }

    /// Same, with a sibling test file.
    pub fn check_with_test(src: &str, test: Option<&str>) -> (Checked, Vec<&'static str>) {
        let mut inputs = vec![Input::new("t.kl", src, "main", false)];
        if let Some(t) = test {
            inputs.push(Input::new("t.test.kl", t, "main", true));
        }
        let mut diags = Diags::default();
        let c = check(&inputs, &mut diags);
        let codes = diags.sorted().iter().map(|d| d.code).collect();
        (c, codes)
    }

    /// Lowers a program that must check cleanly and returns its C source.
    pub fn c_of(src: &str, tests: Option<&str>) -> String {
        let (c, codes) = check_with_test(src, tests);
        assert!(codes.is_empty(), "{:?}", codes);
        emit_c(&c, tests.is_some()).0
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    #[test]
    fn syntax_errors_stop_checking() {
        // a type error after a syntax error is not reported
        let (_, codes) = check_src("fn main() {\n  x := 1 $ 2\n  y := true + 1\n}\n");
        assert_eq!(codes, vec!["E001"]);
    }

    #[test]
    fn require_main_reports_e501() {
        let mut diags = Diags::default();
        let c = check(&[Input::new("t.kl", "fn f() i64 { 1 }\n", "main", false)], &mut diags);
        assert!(!diags.has_errors());
        require_main(&c, &mut diags);
        let d = &diags.sorted()[0];
        assert_eq!(d.code, "E501");
        assert_eq!(d.fix.as_ref().unwrap().edit, "\nfn main() { }\n");
        let mut diags = Diags::default();
        let c = check(&[Input::new("t.kl", "fn main() { }\n", "main", false)], &mut diags);
        require_main(&c, &mut diags);
        assert!(!diags.has_errors());
    }

    #[test]
    fn standard_module_names_are_reserved() {
        let mut diags = Diags::default();
        check(&[Input::new("json.kl", "fn main() { }\n", "json", false)], &mut diags);
        assert_eq!(diags.sorted()[0].code, "E503");
    }

    #[test]
    fn std_sources_check_cleanly() {
        let (_, codes) = check_src("fn main() { }\n");
        assert!(codes.is_empty(), "{:?}", codes);
    }
}
