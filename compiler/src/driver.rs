//! Loading sources (standard library plus user files) and running the front-end passes.
use crate::cgen::Unit;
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
    ("net", include_str!("../std/net.kl")),
    ("crypto", include_str!("../std/crypto.kl")),
    ("compress", include_str!("../std/compress.kl")),
    ("wasm", include_str!("../std/wasm.kl")),
    ("random", include_str!("../std/random.kl")),
    ("system", include_str!("../std/system.kl")),
    ("http", include_str!("../std/http.kl")),
    ("db", include_str!("../std/db.kl")),
    ("ui", include_str!("../std/ui.kl")),
    ("frontend", include_str!("../std/frontend.kl")),
    ("physics", include_str!("../std/physics.kl")),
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

/// Keel has no imports. Scan identifiers conservatively, including interpolations.
/// A mention in a comment can load an extra module but cannot hide a dependency.
fn standard_modules(inputs: &[Input]) -> std::collections::HashSet<&str> {
    let mut needed = std::collections::HashSet::from(["prelude", "io", "math"]);
    for inp in inputs {
        for name in inp.src.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            match name {
                "Conn" | "Listener" => { needed.insert("tcp"); }
                "Db" => { needed.insert("db"); }
                "Response" | "WebSocket" | "WebSocketServer" | "WebSocketSender" => { needed.insert("net"); }
                "os" | "fs" | "time" | "fmt" | "json" | "tcp" | "http" | "db" | "ui" | "frontend" | "net" | "crypto" | "compress" | "wasm" | "system" | "random" | "physics" => { needed.insert(name); }
                _ => {}
            }
        }
    }
    // Dependencies of the embedded sources, in reverse topological order.
    if needed.contains("random") { needed.insert("time"); }
    if needed.contains("frontend") { needed.insert("json"); }
    if needed.contains("ui") { needed.extend(["os", "http", "json"]); }
    if needed.contains("http") { needed.insert("tcp"); }
    if needed.contains("json") { needed.insert("fmt"); }
    needed
}

/// Parses the standard library and the inputs and resolves names.
pub fn load(inputs: &[Input], diags: &mut Diags) -> Program {
    let mut sm = SourceMap::default();
    let ids = IdGen::new();
    let mut files = vec![];
    let mut comments = vec![];
    let needed = standard_modules(inputs);
    for (m, src) in STD_FILES {
        if !needed.contains(m) { continue; }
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
    ("axpy.h", include_str!("../rt/axpy.h")),
    ("wasi.h", include_str!("../rt/wasi.h")),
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

pub fn require_kernel(c: &Checked, diags: &mut Diags) {
    let p = &c.program;
    crate::effects::check_freestanding(p, diags);
    let entry = p.fns.iter().find(|f| {
        f.name == "kernel_main" && f.module == "main" && f.owner.is_none() && !f.is_std && !f.is_test_file
    });
    let span = match entry {
        Some(f) if f.abi.is_none() && f.tparams.is_empty() && f.params.is_empty()
            && f.err.is_none() && f.ret == crate::types::Ty::Unit => return,
        Some(f) => f.span,
        None => {
            let file = p.sm.files.iter().position(|f| !f.is_std).unwrap_or(0);
            Span::new(file as u32, 0, 0)
        }
    };
    diags.push(Diag::new("E501", span, "--freestanding requires a non-generic fn kernel_main() with no return value in module main"));
}

pub fn compile_kernel(c: &Checked, sources: Vec<String>, out: &std::path::Path, size: bool) -> Result<(), String> {
    let module = crate::lower::lower_entry(&c.program, &c.info, crate::lower::Options { tests: false, debug: false }, "kernel_main");
    let dir = std::env::temp_dir().join(format!("keel-kernel-{}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|e| format!("cannot create {}: {}", dir.display(), e))?;
    let src = dir.join("kernel.c");
    let script = dir.join("kernel.ld");
    let result = (|| {
        std::fs::write(&src, crate::cgen::emit_kernel(&module)).map_err(|e| e.to_string())?;
        std::fs::write(&script, include_str!("../rt/kernel.ld")).map_err(|e| e.to_string())?;
        let mut args: Vec<String> = [
            "-std=c11", if size { "-Os" } else { "-O2" }, "-ffreestanding", "-fno-stack-protector",
            "-nostdlib", "-mno-red-zone", "-fno-pie", "-static", "-Wl,--build-id=none", "-T",
        ].iter().map(|s| s.to_string()).collect();
        args.push(script.display().to_string());
        args.push(src.display().to_string());
        args.extend(sources);
        args.push("-o".into());
        args.push(out.display().to_string());
        run_cc(&args)
    })();
    let _ = std::fs::remove_dir_all(dir);
    result
}

/// What an executable links besides the runtime.
#[derive(Clone, Debug, Default)]
pub struct Link {
    /// SQLite (the program uses `db`)
    pub db: bool,
    /// TCP sockets, including those used through HTTP and UI
    pub net: bool,
    /// `-l` libraries from `extern "c:lib"` declarations
    pub libs: Vec<String>,
    /// the program's own C sources (see `c_sources_for`)
    pub c_files: Vec<String>,
}

/// Lowers a checked program and prints it as C. `tests` builds the test runner instead of main.
/// A debug build (`KEEL_DEBUG`) names the Keel source lines in the C.
pub fn emit_c(c: &Checked, tests: bool) -> (String, Link) {
    let m = crate::lower::lower(&c.program, &c.info, lower_options(tests));
    (crate::cgen::emit(&m), Link { db: m.uses_db, net: m.uses_net, libs: m.links, c_files: vec![] })
}

/// Like `emit_c`, split into translation units when the program is large.
pub fn emit_units(c: &Checked, tests: bool) -> (Vec<Unit>, Link) {
    units_with(c, tests, crate::cgen::emit_units)
}

/// Splits even small programs, so that tests cover the split on every program they have.
pub fn emit_split(c: &Checked, tests: bool) -> (Vec<Unit>, Link) {
    units_with(c, tests, |m| crate::cgen::split_over(m, 0))
}

/// A Keel function in the generated C: the module that defines it, its name within the module
/// (`title`, or `Stack.push` for a method) and its C name. Compiler-made wrappers have a space
/// in their origin (such as `f as a value`).
#[derive(Clone, Debug)]
pub struct Symbol {
    pub module: String,
    pub origin: String,
    pub c_name: String,
}

/// Like `emit_units`, and also the C name of every function, for the debugger adapter.
pub fn emit_units_with_symbols(c: &Checked, tests: bool) -> (Vec<Unit>, Link, Vec<Symbol>) {
    let m = crate::lower::lower(&c.program, &c.info, lower_options(tests));
    let symbols = m
        .fns
        .iter()
        .map(|f| Symbol { module: f.module.clone(), origin: f.origin.clone(), c_name: f.name.clone() })
        .collect();
    (crate::cgen::emit_units(&m), Link { db: m.uses_db, net: m.uses_net, libs: m.links.clone(), c_files: vec![] }, symbols)
}

fn lower_options(tests: bool) -> crate::lower::Options {
    crate::lower::Options { tests, debug: debug_build() }
}

fn units_with(c: &Checked, tests: bool, split: impl Fn(&crate::ir::Module) -> Vec<Unit>) -> (Vec<Unit>, Link) {
    let m = crate::lower::lower(&c.program, &c.info, lower_options(tests));
    (split(&m), Link { db: m.uses_db, net: m.uses_net, libs: m.links, c_files: vec![] })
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

fn fnv(mut h: u64, s: &[u8]) -> u64 {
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

/// Whether builds keep debug information: `keel build --debug` sets `KEEL_DEBUG=1`. Any value
/// but empty or `0` counts.
fn debug_build() -> bool {
    matches!(std::env::var("KEEL_DEBUG").as_deref(), Ok(v) if !v.is_empty() && v != "0")
}

/// C flags; `KEEL_SANITIZE=1` adds AddressSanitizer and UBSan, `KEEL_SANITIZE=thread`
/// ThreadSanitizer (runtime included). A debug build is unoptimized and carries `-g`.
fn cflags(size: bool) -> Vec<String> {
    let mut v: Vec<String> = CFLAGS.iter().map(|s| s.to_string()).collect();
    // Let the linker discard individual unused functions and data from the cached runtime.
    // Mach-O already records the boundaries of individual symbols.
    if cfg!(any(target_os = "linux", windows)) {
        v.extend(["-ffunction-sections".into(), "-fdata-sections".into()]);
    }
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
    } else if debug_build() {
        v.retain(|f| f != "-O2");
        v.extend(["-O0", "-g"].iter().map(|s| s.to_string()));
    } else if size {
        v.retain(|f| f != "-O2");
        v.push("-Os".into());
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
fn runtime_key(size: bool) -> u64 {
    let mut hash = 0xcbf29ce484222325;
    for (n, s) in RT_FILES {
        hash = fnv(hash, n.as_bytes());
        hash = fnv(hash, s.as_bytes());
    }
    hash = fnv(hash, c_compiler().as_bytes());
    for f in cflags(size) {
        hash = fnv(hash, f.as_bytes());
    }
    hash
}

fn runtime_dir(size: bool) -> Result<std::path::PathBuf, String> {
    let hash = runtime_key(size);
    let base = std::env::var("KEEL_CACHE").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("keel-cache"));
    let dir = base.join(format!("rt-{:016x}", hash));
    if dir.join("done").exists() {
        return Ok(dir);
    }
    // Unique per call: threads of one process (e.g. parallel tests) must not share it.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = base.join(format!("rt-tmp-{}-{}-{:016x}", std::process::id(), seq, hash));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("cannot create {}: {}", tmp.display(), e))?;
    for (n, s) in RT_FILES {
        std::fs::write(tmp.join(n), s).map_err(|e| e.to_string())?;
    }
    compile_rt(&tmp, "core", size)?;
    std::fs::write(tmp.join("done"), "").map_err(|e| e.to_string())?;
    if std::fs::rename(&tmp, &dir).is_err() {
        // Another process won the race; use its copy.
        let _ = std::fs::remove_dir_all(&tmp);
    }
    Ok(dir)
}

fn compile_rt(dir: &std::path::Path, name: &str, size: bool) -> Result<(), String> {
    // write under a unique name, then rename: another process may be doing the same
    let tmp = dir.join(format!("{}-{}-{:?}.o", name, std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
    let mut args = cflags(size);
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

// A private sibling directory keeps publication on the same filesystem as the output.
struct BuildScratch(std::path::PathBuf, bool);

impl BuildScratch {
    fn new(out: &std::path::Path) -> std::io::Result<Self> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = out.with_file_name(format!(".keel-{}-{id}", std::process::id()));
            match builder.create(&dir) {
                Ok(()) => return Ok(Self(dir, false)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for BuildScratch {
    fn drop(&mut self) {
        if !self.1 { let _ = std::fs::remove_dir_all(&self.0); }
    }
}

/// Build a WASI Preview 1 command with the same generated C and checked operations.
pub fn compile_wasm(src: &str, link: &Link, out: &std::path::Path, size: bool) -> Result<(), String> {
    if link.net || link.db || !link.libs.is_empty() || !link.c_files.is_empty() || src.contains("K_SYM(") {
        return Err("WASI builds do not support network, database or native C dependencies".into());
    }
    let cc = std::env::var_os("WASI_SDK_PATH")
        .map(|dir| std::path::PathBuf::from(dir).join("bin").join(format!("clang{}", std::env::consts::EXE_SUFFIX)))
        .unwrap_or_else(|| "wasm32-wasip1-clang".into());
    let scratch = BuildScratch::new(out).map_err(|e| e.to_string())?;
    let dir = &scratch.0;
    for &(name, text) in RT_FILES {
        if matches!(name, "core.c" | "keel.h" | "axpy.h" | "wasi.h") {
            std::fs::write(dir.join(name), text).map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(dir.join("main.c"), src).map_err(|e| e.to_string())?;
    // Leave out runtime parts the program cannot reach, along with their host imports.
    let mut defines = vec![];
    for (used, define) in [("rt_fs_", "-DK_NO_FS"), ("rt_os_args", "-DK_NO_ARGS")] {
        if !src.contains(used) { defines.push(define); }
    }
    let output = std::process::Command::new(&cc)
        .args(defines)
        .args(["--target=wasm32-wasip1", "-std=c11", "-fno-strict-aliasing", "-fwrapv", "-flto",
            if size { "-Oz" } else { "-O3" }, "-Wl,--strip-all", "-Wl,-z,stack-size=1048576"])
        .arg(dir.join("main.c")).arg(dir.join("core.c")).arg("-o").arg(dir.join("program.wasm"))
        .output().map_err(|e| format!("cannot run {} ({e}). Set WASI_SDK_PATH to the WASI SDK directory", cc.display()))?;
    if !output.status.success() {
        return Err(format!("WASI build failed (threads and channels require native builds)\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    std::fs::rename(dir.join("program.wasm"), out).map_err(|e| e.to_string())
}

/// Compiles generated C into an executable at `out`.
pub fn compile_c(src: &str, link: &Link, out: &std::path::Path) -> Result<(), String> {
    compile_with_size(src, link, out, false)
}

pub fn compile_with_size(src: &str, link: &Link, out: &std::path::Path, size: bool) -> Result<(), String> {
    // Never truncate a sibling C source, even when building "foo" beside "foo.c".
    let mut scratch = BuildScratch::new(out).map_err(|e| format!("cannot create build directory: {e}"))?;
    let cfile = scratch.0.join("main.c");
    std::fs::write(&cfile, src).map_err(|e| format!("cannot write {}: {}", cfile.display(), e))?;
    let result = link_program(std::slice::from_ref(&cfile), link, out, size);
    if std::env::var_os("KEEL_KEEP_C").is_some() {
        eprintln!("generated C: {}", cfile.display());
        scratch.1 = true;
    }
    result
}

/// `keel.h` compiled once per runtime version, for programs with many units. Returns the path
/// to pass to `-include`, next to which clang and gcc find the precompiled form.
fn precompiled_header(rt: &std::path::Path) -> Option<std::path::PathBuf> {
    let header = rt.join("keel.h");
    let out = rt.join("keel.h.gch");
    if !out.exists() {
        let tmp = rt.join(format!("gch-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        let mut args = cflags(false);
        args.extend(["-w".into(), "-x".into(), "c-header".into(), header.display().to_string(), "-o".into(), tmp.display().to_string()]);
        let made = run_cc(&args).is_ok() && std::fs::rename(&tmp, &out).is_ok();
        if !made {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
    }
    Some(header)
}

/// Compiles the units of a large program in parallel, reusing cached objects of unchanged
/// ones, and links them.
fn compile_units(path: &str, units: &[Unit], link: &Link, out: &std::path::Path) -> Result<(), String> {
    use std::sync::{atomic::{AtomicUsize, Ordering}, Mutex};
    let rt = runtime_dir(false)?;
    let mut scratch = BuildScratch::new(out).map_err(|e| format!("cannot create build directory: {e}"))?;
    let dir = &scratch.0;
    let cache = CacheKey::new(path, link);
    let precompiled = precompiled_header(&rt);
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(None);
    let compile = |u: &Unit| -> Result<(), String> {
        let obj = dir.join(format!("{}.o", u.name));
        let entry = cache.as_ref().and_then(|c| c.entry("obj", &u.name, &u.src));
        if entry.as_ref().is_some_and(|e| e.restore(&obj).unwrap_or(false)) {
            return Ok(());
        }
        let cfile = dir.join(format!("{}.c", u.name));
        std::fs::write(&cfile, &u.src).map_err(|e| format!("cannot write {}: {}", cfile.display(), e))?;
        let mut args = cflags(false);
        if std::env::var("KEEL_CWARN").is_err() {
            args.push("-w".into());
        }
        args.extend([format!("-I{}", rt.display()), "-c".into(), cfile.display().to_string(), "-o".into(), obj.display().to_string()]);
        let quick = precompiled.as_ref().is_some_and(|h| {
            let mut args = args.clone();
            args.extend(["-include".into(), h.display().to_string()]);
            run_cc(&args).is_ok()
        });
        // A compiler or SDK update makes the precompiled header unusable, not the program.
        if !quick {
            run_cc(&args)?;
        }
        if let Some(e) = entry {
            let _ = e.store(&obj);
        }
        Ok(())
    };
    // Each C compiler process needs memory too, so do not start one per core on big machines.
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).min(units.len());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(u) = units.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = compile(u) {
                        *failed.lock().unwrap() = Some(e);
                        next.store(units.len(), Ordering::Relaxed);
                    }
                }
            });
        }
    });
    let result = match failed.into_inner().unwrap() {
        Some(e) => Err(e),
        None => link_program(&units.iter().map(|u| dir.join(format!("{}.o", u.name))).collect::<Vec<_>>(), link, out, false),
    };
    if std::env::var_os("KEEL_KEEP_C").is_some() {
        eprintln!("generated C: {}", dir.display());
        scratch.1 = true;
    }
    result
}

/// The engine's shared libraries and the packages that build them. A program links those whose
/// modules it uses.
pub const NATIVE_LIBRARIES: [(&str, &str); 3] = [("keel_frontend", "keel-frontend"), ("keel_native", "keel-native"), ("keel_physics", "keel-physics")];

/// Compiles C sources to objects in `dir` and passes objects through, so that the objects outlive
/// the link. Returns the paths to link.
fn objects_in(dir: &std::path::Path, inputs: Vec<String>, rt: &std::path::Path, size: bool) -> Result<Vec<String>, String> {
    inputs.into_iter().enumerate().map(|(i, src)| {
        if !src.ends_with(".c") {
            return Ok(src);
        }
        let obj = dir.join(format!("src{i}.o"));
        let mut args = cflags(size);
        if std::env::var("KEEL_CWARN").is_err() {
            args.push("-w".into());
        }
        args.extend([format!("-I{}", rt.display()), "-c".into(), src, "-o".into(), obj.display().to_string()]);
        run_cc(&args)?;
        Ok(obj.display().to_string())
    }).collect()
}

/// Copies the debug information out of the objects into `<out>.dSYM`, where debuggers find it
/// after the objects are gone. A failure leaves a working executable without debug information.
fn write_dsym(out: &std::path::Path) {
    let dsym = std::path::PathBuf::from(format!("{}.dSYM", out.display()));
    let _ = std::fs::remove_dir_all(&dsym);
    match std::process::Command::new("dsymutil").arg("-o").arg(&dsym).arg(out).output() {
        Ok(o) if o.status.success() && o.stderr.is_empty() => {}
        Ok(o) => eprintln!("warning: no debug information for {}: dsymutil: {}", out.display(), String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => eprintln!("warning: no debug information for {}: cannot run dsymutil ({e})", out.display()),
    }
}

/// Links generated C or objects with the runtime and the program's own C code.
fn link_program(inputs: &[std::path::PathBuf], link: &Link, out: &std::path::Path, size: bool) -> Result<(), String> {
    let rt = runtime_dir(size)?;
    let mut args = cflags(size);
    let debug = args.iter().any(|f| f == "-g");
    // On macOS the linker reads debug information from the objects, and the C compiler deletes the
    // objects it makes when it links C sources directly. Compile the sources here instead, in a
    // scratch directory that lasts until dsymutil has copied the information out.
    let scratch = if debug && cfg!(target_vendor = "apple") {
        Some(BuildScratch::new(out).map_err(|e| format!("cannot create build directory: {e}"))?)
    } else {
        None
    };
    let mut sources: Vec<String> = inputs.iter().map(|p| p.display().to_string()).collect();
    sources.extend(link.c_files.iter().cloned());
    if let Some(scratch) = &scratch {
        sources = objects_in(&scratch.0, sources, &rt, size)?;
    }
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for (lib, package) in NATIVE_LIBRARIES {
        if link.libs.iter().any(|l| l == lib) {
            dirs.push(native_library_dir(lib, package)?);
        }
    }
    dirs.dedup();
    // Windows has no rpath: the engine's DLLs have to sit beside the executable.
    if cfg!(windows) {
        for (lib, _) in NATIVE_LIBRARIES {
            let file = library_file(lib);
            let Some(dll) = dirs.iter().map(|dir| dir.join(&file)).find(|p| link.libs.iter().any(|l| l == lib) && p.is_file()) else {
                continue;
            };
            let beside = out.with_file_name(&file);
            std::fs::copy(&dll, &beside).map_err(|e| format!("cannot copy {file} to {}: {e}", beside.display()))?;
        }
    }
    for dir in dirs {
        args.push(format!("-L{}", dir.display()));
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            let adjacent = if cfg!(target_os = "macos") { "@loader_path" } else { "$ORIGIN" };
            args.extend(["-Xlinker".into(), "-rpath".into(), "-Xlinker".into(), adjacent.into()]);
            args.extend(["-Xlinker".into(), "-rpath".into(), "-Xlinker".into(), dir.display().to_string()]);
        }
    }
    if cfg!(target_vendor = "apple") {
        args.push("-Wl,-dead_strip".into());
    } else if cfg!(any(target_os = "linux", windows)) {
        args.push("-Wl,--gc-sections".into());
    }
    if size && !debug && std::env::var_os("KEEL_SANITIZE").is_none() {
        if cfg!(target_vendor = "apple") {
            args.push("-Wl,-x".into());
        } else if cfg!(target_os = "linux") {
            args.push("-s".into());
        }
    }
    if std::env::var("KEEL_CWARN").is_err() {
        args.push("-w".into());
    }
    args.push(format!("-I{}", rt.display()));
    args.extend(sources);
    args.push(rt.join("core.o").display().to_string());
    // User C code and libraries can reference the network runtime directly.
    let net = link.net || !link.c_files.is_empty() || !link.libs.is_empty();
    for (name, needed) in [("net", net), ("db", link.db)] {
        if needed {
            let obj = rt.join(format!("{}.o", name));
            if !obj.exists() {
                compile_rt(&rt, name, size)?;
            }
            args.push(obj.display().to_string());
        }
    }
    args.extend(["-o".into(), out.display().to_string()]);
    args.extend(link.libs.iter().map(|l| format!("-l{}", l)));
    // Apple's libSystem, which is always linked, contains both.
    if !cfg!(target_vendor = "apple") {
        args.extend(["-lpthread".into(), "-lm".into()]);
    }
    if link.db {
        args.push("-lsqlite3".into());
    }
    if cfg!(windows) {
        // self-contained executables with the same 8 MB main stack as Linux; dynamic frontend DLLs
        // cannot be statically linked into the C executable.
        let shared = link.libs.iter().any(|lib| NATIVE_LIBRARIES.iter().any(|(native, _)| lib == native));
        if shared {
            args.extend(["-lws2_32", "-Wl,--stack,8388608"].iter().map(|s| s.to_string()));
        } else {
            args.extend(["-lws2_32", "-static", "-Wl,--stack,8388608"].iter().map(|s| s.to_string()));
        }
        if std::env::var("KEEL_SANITIZE").is_err() && !debug && !c_compiler().contains("clang") {
            args.push("-s".into());
        }
    }
    run_cc(&args)?;
    if scratch.is_some() {
        write_dsym(out);
    }
    Ok(())
}

/// Locate a supplied or installed frontend library, or build the in-tree engine on demand.
/// Ordinary Keel programs never call this, so they don't pay for the graphics toolchain.
pub fn frontend_library_dir() -> Result<std::path::PathBuf, String> {
    native_library_dir("keel_frontend", "keel-frontend")
}

/// The file name of a shared library on this platform.
pub fn library_file(name: &str) -> String {
    format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)
}

/// The directory holding one of the engine's libraries, building it there if this is a checkout.
pub fn native_library_dir(name: &str, package: &str) -> Result<std::path::PathBuf, String> {
    let lib_file = library_file(name);
    if let Some(path) = std::env::var_os("KEEL_FRONTEND_LIB_DIR") {
        return std::fs::canonicalize(&path).map_err(|e| format!("KEEL_FRONTEND_LIB_DIR: {e}"));
    }
    if let Some(installed) = std::env::current_exe()
        .ok()
        .and_then(|e| e.canonicalize().ok())
        .and_then(|e| Some(e.parent()?.parent()?.join("lib")))
    {
        if installed.join(&lib_file).is_file() {
            return Ok(installed);
        }
    }
    let engine = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("engine");
    if !engine.join("Cargo.toml").is_file() {
        return Err(format!("{lib_file} not found; set KEEL_FRONTEND_LIB_DIR to its directory"));
    }
    let release = std::env::var("KEEL_FRONTEND_PROFILE").is_ok_and(|v| v == "release");
    let mut cmd = std::process::Command::new("cargo");
    cmd.current_dir(&engine).args(["build", "--quiet", "-p", package, "--lib"]);
    if release {
        cmd.arg("--release");
    }
    // Keel links with a MinGW compiler, which cannot use what Rust's default MSVC target produces.
    let triple = cfg!(windows).then(|| format!("{}-pc-windows-gnu", std::env::consts::ARCH));
    if let Some(triple) = &triple {
        cmd.args(["--target", triple]);
    }
    let output = cmd.output().map_err(|e| format!("cannot build {package}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{package} build failed:\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    let target = std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| engine.join("target"));
    let target = if target.is_absolute() { target } else { engine.join(target) };
    let profile_dir = if release { "release" } else { "debug" };
    let target = match triple {
        Some(triple) => target.join(triple),
        None => target,
    };
    std::fs::canonicalize(target.join(profile_dir)).map_err(|e| format!("{package} library directory: {e}"))
}

/// Everything but the generated C that identifies a program's cached native code.
struct CacheKey {
    root: std::path::PathBuf,
    program: std::path::PathBuf,
    key: Vec<u8>,
}

/// One replaceable entry per program. The exact generated C and the toolchain
/// identity are checked alongside the executable checksum.
struct RunCache {
    file: std::path::PathBuf,
    key: Vec<u8>,
}

impl CacheKey {
    fn new(path: &str, link: &Link) -> Option<Self> {
        use std::{env, path::PathBuf};
        // External headers, libraries and instrumented or debug builds have extra inputs.
        if !link.c_files.is_empty() || !link.libs.is_empty() || link.db || debug_build()
            || ["KEEL_NO_CACHE", "KEEL_KEEP_C", "KEEL_CWARN", "KEEL_SANITIZE"]
                .iter().any(|name| env::var_os(name).is_some()) {
            return None;
        }
        let root = env::var_os("KEEL_CACHE").map(PathBuf::from)
            .or_else(|| env::home_dir().map(|p| p.join(".keel/cache")))?;
        let program = std::fs::canonicalize(path).ok()?;
        let cc = PathBuf::from(c_compiler());
        let cc = if cc.components().count() > 1 { cc } else {
            let mut name = cc;
            if cfg!(windows) && name.extension().is_none() { name.set_extension("exe"); }
            env::split_paths(&env::var_os("PATH")?).map(|d| d.join(&name)).find(|p| p.is_file())?
        };
        let mut key = format!("keel-run-v3 {:?} {} {}\n", program, runtime_key(false), link.net).into_bytes();
        for tool in [env::current_exe().ok()?, cc.canonicalize().ok()?] {
            let meta = tool.metadata().ok()?;
            key.extend(format!("{:?} {} {:?}\n", tool, meta.len(), meta.modified().ok()?).bytes());
        }
        for name in ["PATH", "CPATH", "C_INCLUDE_PATH", "LIBRARY_PATH", "SDKROOT", "MACOSX_DEPLOYMENT_TARGET", "DEVELOPER_DIR"] {
            key.extend(format!("{:?}\n", env::var_os(name)).bytes());
        }
        Some(Self { root, program, key })
    }

    /// The cache slot for `src`, compiled to an executable (`mode` "build" or "run") or to
    /// the object of one unit ("obj").
    fn entry(&self, mode: &str, unit: &str, src: &str) -> Option<RunCache> {
        if src.contains("K_SYM(") { return None; }
        let dir = self.root.join(mode);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&dir).ok()?;
        let id = fnv(0xcbf29ce484222325, self.program.as_os_str().as_encoded_bytes());
        let name = if unit.is_empty() { format!("{id:016x}.bin") } else { format!("{id:016x}-{unit}.bin") };
        let mut key = self.key.clone();
        key.extend(format!("{}\n", src.len()).bytes());
        key.extend_from_slice(src.as_bytes());
        Some(RunCache { file: dir.join(name), key })
    }
}

impl RunCache {
    fn restore(&self, out: &std::path::Path) -> std::io::Result<bool> {
        use std::fs;
        let meta = fs::read(self.file.with_extension("key"))?;
        let Some(hash) = meta.strip_prefix(self.key.as_slice()) else { return Ok(false) };
        // Keep argv[0] and the usual temporary run directory. A hard link avoids
        // rewriting (and on macOS revalidating) the machine code on each run.
        if fs::hard_link(&self.file, out).is_err() {
            fs::copy(&self.file, out)?;
        }
        // Validate the actual file we linked: a concurrent rebuild can replace
        // either cache file between the metadata read and the link.
        if fs::read(out).is_ok_and(|bytes| !bytes.is_empty() && hash == fnv(0xcbf29ce484222325, &bytes).to_le_bytes()) {
            return Ok(true);
        }
        fs::remove_file(out)?;
        Ok(false)
    }

    fn store(mut self, out: &std::path::Path) -> std::io::Result<()> {
        use std::fs;
        self.key.extend(fnv(0xcbf29ce484222325, &fs::read(out)?).to_le_bytes());
        let tmp = self.file.with_extension(format!("{}.tmp", std::process::id()));
        let publish = || -> std::io::Result<()> {
            if fs::hard_link(out, &tmp).is_err() { fs::copy(out, &tmp)?; }
            fs::rename(&tmp, &self.file)?;
            fs::write(&tmp, self.key)?;
            fs::rename(&tmp, self.file.with_extension("key"))
        };
        let result = publish();
        if result.is_err() { let _ = fs::remove_file(tmp); }
        result
    }
}

/// Reuse a verified native build while keeping the published file independent
/// of the cache. Editing or stripping an executable must not affect future builds.
pub fn compile_build(path: &str, units: &[Unit], link: &Link, out: &std::path::Path) -> Result<(), String> {
    let Some(cache) = whole_program(path, "build", units, link) else {
        return compile_any(path, units, link, out);
    };
    let scratch = BuildScratch::new(out).map_err(|e| e.to_string())?;
    // The C compiler adds the executable suffix itself, so stage under the name it writes.
    let staged = exe_path(&scratch.0.join("program").display().to_string());
    if !cache.restore(&staged).unwrap_or(false) {
        compile_any(path, units, link, &staged)?;
        let _ = cache.store(&staged);
    }
    let copy = scratch.0.join("output");
    std::fs::copy(&staged, &copy).map_err(|e| e.to_string())?;
    std::fs::rename(copy, out).map_err(|e| format!("cannot publish {}: {e}", out.display()))
}

/// Cache native code only. Source diagnostics, interface updates, arguments,
/// working directory, stdin and process environment remain live on every run.
pub fn compile_run(path: &str, units: &[Unit], link: &Link, out: &std::path::Path) -> Result<(), String> {
    let cache = whole_program(path, "run", units, link);
    if let Some(entry) = &cache {
        if entry.restore(out).unwrap_or(false) { return Ok(()); }
    }
    compile_any(path, units, link, out)?;
    if let Some(entry) = cache { let _ = entry.store(out); }
    Ok(())
}

fn whole_program(path: &str, mode: &str, units: &[Unit], link: &Link) -> Option<RunCache> {
    let src: String = units.iter().map(|u| u.src.as_str()).collect();
    CacheKey::new(path, link)?.entry(mode, "", &src)
}

/// Compiles without looking for a finished executable first.
pub fn compile_any(path: &str, units: &[Unit], link: &Link, out: &std::path::Path) -> Result<(), String> {
    match units {
        [one] => compile_c(&one.src, link, out),
        _ => compile_units(path, units, link, out),
    }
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
    fn network_runtime_follows_reachable_code() {
        let (c, codes) = check_src("fn unused() +net { tcp.listen(0).unwrap() }\nprint(1)\n");
        assert!(codes.is_empty(), "{:?}", codes);
        assert!(!emit_c(&c, false).1.net);
        let (c, codes) = check_src("fn main() { listener := tcp.listen(0).unwrap() }\n");
        assert!(codes.is_empty(), "{:?}", codes);
        assert!(emit_c(&c, false).1.net);
    }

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
        let names = STD_MODULES.join(" ");
        let (c, codes) = check_src(&format!("// {}\nfn main() {{ }}\n", names));
        assert_eq!(c.program.sm.files.len(), STD_FILES.len() + 1);
        assert!(codes.is_empty(), "{:?}", codes);
    }
}
