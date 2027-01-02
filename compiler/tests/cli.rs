//! The `keel` command line: project mode, fmt, iface, audit, check --json.
use std::path::{Path, PathBuf};
use std::process::Command;

fn keel() -> Command {
    Command::new(env!("CARGO_BIN_EXE_keel"))
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("keel-cli-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

fn run(c: &mut Command) -> (i32, String, String) {
    let o = c.output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
}

fn todo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/todo")
}

#[test]
fn project_run_and_test() {
    let (code, out, err) = run(keel().arg("run").arg(todo()).args(["add", "buy milk"]));
    assert_eq!(code, 0, "{}", err);
    assert_eq!(out, "[x] write the spec\n[ ] build the compiler\n[ ] Buy milk\n2 open\n");
    let (code, out, err) = run(keel().arg("test").arg(todo()));
    assert_eq!(code, 0, "{}{}", out, err);
    assert!(out.contains("3 passed, 0 failed"), "{}", out);
}

/// Whether `needle` occurs in the file at `path`, or in any file under it (a dSYM bundle).
fn mentions(path: &Path, needle: &[u8]) -> bool {
    if path.is_dir() {
        return std::fs::read_dir(path).unwrap().any(|e| mentions(&e.unwrap().path(), needle));
    }
    std::fs::read(path).is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle))
}

#[test]
fn debug_build_keeps_debug_info() {
    let d = scratch("debug");
    let src = d.join("boom.kl");
    write(&src, "fn ratio(a i64, b i64) i64 {\n  a / b\n}\n\nfn main() {\n  print(ratio(10, 0))\n}\n");
    // The build adds the platform's executable suffix (`.exe` on Windows), so name it with one.
    let exe = d.join(format!("boom{}", std::env::consts::EXE_SUFFIX));
    let (code, _, err) = run(keel().args(["build", "--debug"]).arg(&src).arg("-o").arg(&exe));
    assert_eq!(code, 0, "{}", err);
    // The debug build still reports the panic at its source location.
    let out = Command::new(&exe).output().unwrap();
    assert_eq!(out.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("panic: division by zero at ") && stderr.contains("boom.kl:2:3"), "{}", stderr);
    // The debug records are in the executable (ELF, PE) or, on macOS, in the dSYM beside it.
    if cfg!(target_vendor = "apple") {
        let dsym = PathBuf::from(format!("{}.dSYM", exe.display()));
        assert!(mentions(&dsym, b"__debug_info") && mentions(&dsym, b"f_ratio"), "no debug information in {}", dsym.display());
    } else {
        assert!(mentions(&exe, b".debug_info") && mentions(&exe, b"f_ratio"), "no debug information in {}", exe.display());
    }
    // A plain build writes none.
    let plain = d.join("plain");
    let (code, _, err) = run(keel().arg("build").arg(&src).arg("-o").arg(&plain));
    assert_eq!(code, 0, "{}", err);
    assert!(!PathBuf::from(format!("{}.dSYM", plain.display())).exists());
}

#[test]
fn debug_emit_c_names_keel_source_lines() {
    let d = scratch("lines");
    let src = d.join("boom.kl");
    write(&src, "fn ratio(a i64, b i64) i64 {\n  a / b\n}\n\nfn main() {\n  print(ratio(10, 0))\n}\n");
    let (code, plain, err) = run(keel().arg("emit-c").arg(&src));
    assert_eq!(code, 0, "{}", err);
    assert!(!plain.contains("#line"), "{}", plain);
    let (code, debug, err) = run(keel().args(["emit-c", "--debug"]).arg(&src));
    assert_eq!(code, 0, "{}", err);
    // The file is named by its absolute path (escaped, for Windows); the function's own line
    // comes before its signature, and the statement on line 2 is marked.
    let file = src.display().to_string().replace('\\', "\\\\");
    assert!(debug.contains(&format!("#line 1 \"{file}\"\nstatic int64_t f_ratio(")), "{}", debug);
    assert!(debug.contains(&format!("#line 2 \"{file}\"\n    int64_t t1 = k_div_i64(")), "{}", debug);
    assert!(debug.contains("#line 1 \"<generated>\"\nint main("), "{}", debug);
}

#[test]
fn debug_flag_rejects_size_and_freestanding() {
    let (code, _, err) = run(keel().args(["build", "--debug", "--size", "x.kl"]));
    assert_eq!(code, 2);
    assert!(err.contains("--debug cannot be combined with --size or --freestanding"), "{}", err);
}

#[test]
fn project_build_writes_binary_and_ifaces() {
    let d = scratch("proj");
    write(&d.join("src/main.kl"), "fn main() {\n  print(geo.area(geo.Rect{w: 2, h: 3}))\n}\n");
    write(&d.join("src/shapes/geo.kl"), "// A rectangle.\nstruct Rect { w i64, h i64 }\n\n// Its area.\nfn area(r Rect) i64 { r.w * r.h }\n\nfn _hidden() {}\n");
    let (code, _, err) = run(keel().arg("build").arg(&d));
    assert_eq!(code, 0, "{}", err);
    let name = d.file_name().unwrap().to_string_lossy().to_string();
    let out = Command::new(d.join(&name)).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "6\n");
    let kli = std::fs::read_to_string(d.join("src/shapes/geo.kli")).unwrap();
    assert_eq!(kli, "// geo.kli: generated by keel; the public interface of module geo\n\n// A rectangle.\nstruct Rect { w i64, h i64 }\n\n// Its area.\nfn area(r Rect) i64\n");
    // iface --check: fresh, then stale after an edit
    let (code, _, _) = run(keel().args(["iface", "--check"]).arg(&d));
    assert_eq!(code, 0);
    write(&d.join("src/shapes/geo.kl"), "struct Rect { w i64, h i64 }\nfn area(r Rect) i64 { r.w * r.h }\nfn perimeter(r Rect) i64 { 2 * (r.w + r.h) }\n");
    let (code, out, _) = run(keel().args(["iface", "--check"]).arg(&d));
    assert_eq!(code, 1);
    assert!(out.contains("geo.kli"), "{}", out);
    let (code, _, _) = run(keel().arg("iface").arg(&d));
    assert_eq!(code, 0);
    assert!(std::fs::read_to_string(d.join("src/shapes/geo.kli")).unwrap().contains("fn perimeter(r Rect) i64"));
}

#[test]
fn duplicate_module_names() {
    let d = scratch("dup");
    write(&d.join("src/main.kl"), "fn main() {}\n");
    write(&d.join("src/a/util.kl"), "fn f() {}\n");
    write(&d.join("src/b/util.kl"), "fn g() {}\n");
    let (code, _, err) = run(keel().arg("check").arg(&d));
    assert_eq!(code, 1);
    assert!(err.starts_with("E505 ") && err.contains("module 'util' is defined twice"), "{}", err);
    let (code, out, _) = run(keel().args(["check", "--json"]).arg(&d));
    assert_eq!(code, 1);
    assert!(out.starts_with("{\"code\":\"E505\""), "{}", out);
}

#[test]
fn check_json_reports_fixes() {
    let d = scratch("json");
    let f = d.join("a.kl");
    write(&f, "fn main() {\n  x := 1\n  print(y)\n}\n");
    let (code, out, _) = run(keel().args(["check", "--json"]).arg(&f));
    assert_eq!(code, 1);
    assert!(out.contains("\"code\":\"E101\"") && out.contains("\"line\":3") && out.contains("\"fix\":"), "{}", out);
    // flags may come before or after the path
    let (_, out2, _) = run(keel().arg("check").arg(&f).arg("--json"));
    assert_eq!(out, out2);
}

#[test]
fn fmt_rewrites_and_checks() {
    let d = scratch("fmt");
    let f = d.join("a.kl");
    write(&f, "fn  main( ){\n\n\n x:=1+2\n    print( x )\n}");
    let (code, out, _) = run(keel().args(["fmt", "--check"]).arg(&d));
    assert_eq!(code, 1);
    assert!(out.contains("a.kl"));
    let (code, _, err) = run(keel().arg("fmt").arg(&d));
    assert_eq!(code, 0, "{}", err);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn main() {\n  x := 1 + 2\n  print(x)\n}\n");
    let (code, out, _) = run(keel().args(["fmt", "--check"]).arg(&f));
    assert_eq!((code, out.as_str()), (0, ""));
    // a file with syntax errors is reported and left alone
    write(&f, "fn main( {\n");
    let (code, _, err) = run(keel().arg("fmt").arg(&f));
    assert_eq!(code, 1);
    assert!(err.starts_with("E0"), "{}", err);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn main( {\n");
}

#[test]
fn audit_lists_unsafe_code() {
    let ffi = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/ffi.kl");
    let (code, out, err) = run(keel().arg("audit").arg(&ffi));
    assert_eq!(code, 0, "{}", err);
    assert_eq!(out.lines().count(), 8, "{}", out);
    assert!(out.contains("unsafe ") && out.contains("reason \"getpid has no preconditions\" | path: main"), "{}", out);
    assert!(err.contains("8 unsafe items"));
    let (_, out, _) = run(keel().args(["audit", "--json"]).arg(&ffi));
    assert!(out.lines().all(|l| l.starts_with("{\"kind\":")), "{}", out);
}

#[test]
fn run_passes_arguments() {
    let d = scratch("args");
    let f = d.join("echo.kl");
    write(&f, "fn main() {\n  for a in os.args() { print(a) }\n}\n");
    let (code, out, _) = run(keel().arg("run").arg(&f).args(["--x", "y"]));
    assert_eq!(code, 0);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(&lines[1..], ["--x", "y"]);
}

#[test]
fn app_new_scaffolds_a_native_keel_application() {
    let d = scratch("app-new");
    let app = d.join("todo-app");
    let (code, out, err) = run(keel().args(["app", "new"]).arg(&app).env("KEEL_HOME", d.join("home")).env_remove("KEEL_RENDRIX"));
    assert_eq!(code, 0, "{}{}", out, err);
    for f in ["src/main.kl", "src/main.test.kl", ".gitignore", "keel-app.json"] {
        assert!(app.join(f).is_file(), "missing {}", f);
    }
    let cfg = std::fs::read_to_string(app.join("keel-app.json")).unwrap();
    assert!(cfg.contains("\"name\": \"todo-app\""), "{}", cfg);
    assert!(!std::fs::read_to_string(app.join("src/main.kl")).unwrap().contains("{{"));
    assert!(!app.join("ui").exists());
    let (code, out, err) = run(keel().args(["app", "test"]).arg(&app));
    assert_eq!(code, 0, "{}{}", out, err);
    assert!(out.contains("3 passed, 0 failed"), "{}", out);
    // a second `new` into the same folder is refused
    let (code, _, err) = run(keel().args(["app", "new"]).arg(&app));
    assert_eq!(code, 1);
    assert!(err.contains("not empty"), "{}", err);
    let (code, _, err) = run(keel().args(["app", "check"]).arg(&app));
    assert_eq!(code, 0, "{}", err);
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn native_app_package_loads_its_own_library_after_a_move() {
    // The native library requires the graphics toolchain, so the ordinary compiler suite does not
    // build it. Enable this integration test in environments that have the engine prerequisites.
    if std::env::var_os("KEEL_TEST_NATIVE_FRONTEND").is_none() { return; }
    let dir = scratch("app-package");
    let app = dir.join("demo");
    let (code, out, err) = run(keel().args(["app", "new"]).arg(&app));
    assert_eq!(code, 0, "{out}{err}");
    // This checks the dynamic link without requiring a display server.
    write(&app.join("src/main.kl"), "fn main() +unsafe { print(frontend.error()) }\n");
    let (code, out, err) = run(keel().args(["app", "package"]).arg(&app));
    assert_eq!(code, 0, "{out}{err}");
    let moved = dir.join("moved");
    std::fs::rename(app.join("dist/demo"), &moved).unwrap();
    let mut command = Command::new(moved.join("demo"));
    if cfg!(target_os = "macos") { command.env("DYLD_PRINT_LIBRARIES", "1"); }
    else { command.env("LD_DEBUG", "libs"); }
    let (code, _, err) = run(&mut command);
    assert_eq!(code, 0, "{err}");
    let library = if cfg!(target_os = "macos") { "libkeel_frontend.dylib" } else { "libkeel_frontend.so" };
    let expected = std::fs::canonicalize(moved.join(library)).unwrap();
    assert!(err.contains(&expected.display().to_string()), "{err}");
}

#[test]
fn ui_serve_answers_json_on_loopback() {
    use std::io::{Read, Write};
    let d = scratch("ui-serve");
    let src = d.join("api.kl");
    write(
        &src,
        "fn handle(req Req, n i64) Resp +io {\n  match req.path {\n    \"/n\" => ui.ok(Num(f64(n)))\n    \"/echo\" => match ui.body(req) {\n      Ok(j) => ui.ok(j)\n      Err(_) => ui.error(400, \"bad json\")\n    }\n    _ => ui.error(404, \"no route\")\n  }\n}\n\nui.serve(7, handle)?\n",
    );
    let exe = d.join("api");
    let (code, _, err) = run(keel().arg("build").arg(&src).arg("-o").arg(&exe));
    assert_eq!(code, 0, "{}", err);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Command::new(&exe).env("KEEL_PORT", port.to_string()).spawn().unwrap();
    let ask = |req: &str| -> Option<String> {
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
        c.write_all(req.as_bytes()).ok()?;
        let mut s = String::new();
        c.read_to_string(&mut s).ok()?;
        Some(s)
    };
    let mut first = None;
    for _ in 0..200 {
        first = ask("GET /n HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        if first.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let r = first.expect("the backend did not listen");
    assert!(r.starts_with("HTTP/1.1 200") && r.contains("application/json") && r.ends_with("\r\n\r\n7"), "{}", r);
    let r = ask("POST /echo HTTP/1.1\r\nConnection: close\r\nContent-Length: 9\r\n\r\n{\"a\":[1]}").unwrap();
    assert!(r.ends_with("{\"a\":[1]}"), "{}", r);
    let r = ask("POST /echo HTTP/1.1\r\nConnection: close\r\nContent-Length: 2\r\n\r\nno").unwrap();
    assert!(r.starts_with("HTTP/1.1 400") && r.ends_with("{\"error\":\"bad json\"}"), "{}", r);
    let r = ask("GET /x HTTP/1.1\r\nConnection: close\r\n\r\n").unwrap();
    assert!(r.starts_with("HTTP/1.1 404"), "{}", r);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn size_build_uses_separate_runtime_and_preserves_checks() {
    let d = scratch("size");
    let f = d.join("main.kl");
    write(&f, "print(42)\nxs := [1, 2]\nprint(xs[2])\n");
    for size in [false, true] {
        let exe = d.join(if size { "compact" } else { "normal" });
        let mut cmd = keel();
        cmd.arg("build").arg(&f).arg("-o").arg(&exe).env("KEEL_CACHE", &d).env_remove("KEEL_SANITIZE");
        if size { cmd.arg("--size"); }
        let (status, _, err) = run(&mut cmd);
        assert_eq!(status, 0, "{err}");
        let (status, out, err) = run(&mut Command::new(exe));
        assert_eq!(status, 101, "{err}");
        assert_eq!(out, "42\n");
        assert!(err.contains("index 2 out of range"));
    }
    assert_eq!(std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.path().join("core.o").is_file()).count(), 2);
    std::fs::remove_dir_all(d).unwrap();
}

#[cfg(unix)]
#[test]
fn run_reuses_native_code_and_invalidates_on_changes() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("cached-run");
    let src = d.join("src/main.kl");
    let helper = d.join("src/helper.kl");
    let wrapper = d.join("cc");
    let calls = d.join("calls");
    write(&src, "print(helper.value(), os.args[1])\n");
    write(&helper, "fn value() int { 1 }\n");
    write(&wrapper, "#!/bin/sh\necho cc >> \"$CALLS\"\nexec \"$REAL_CC\" \"$@\"\n");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let execute = |arg: &str| {
        let mut cmd = keel();
        cmd.arg("run").arg(&d).arg(arg).env("KEEL_CACHE", d.join("cache"))
            .env("KEEL_CC", &wrapper).env("REAL_CC", keel::driver::c_compiler()).env("CALLS", &calls)
            .env_remove("KEEL_NO_CACHE").env_remove("KEEL_KEEP_C").env_remove("KEEL_SANITIZE").env_remove("KEEL_CWARN");
        let (status, out, err) = run(&mut cmd);
        assert_eq!(status, 0, "{err}");
        out
    };
    let count = || std::fs::read_to_string(&calls).unwrap().lines().count();
    assert_eq!(execute("one"), "1 one\n");
    let cold = count();
    assert_eq!(execute("two"), "1 two\n");
    assert_eq!(count(), cold);
    write(&helper, "fn value() int { 2 }\n");
    assert_eq!(execute("three"), "2 three\n");
    assert_eq!(count(), cold + 1);
    let bin = std::fs::read_dir(d.join("cache/run")).unwrap().flatten().map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "bin")).unwrap();
    write(&bin, "truncated");
    assert_eq!(execute("four"), "2 four\n");
    assert_eq!(count(), cold + 2);
    write(&d.join("src/helper.c"), "int helper_c(void) { return 1; }\n");
    assert_eq!(execute("five"), "2 five\n");
    let with_c = count();
    assert_eq!(execute("six"), "2 six\n");
    assert!(count() > with_c);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn compact_preserves_operators_comments_and_literals() {
    let dir = scratch("compact");
    let file = dir.join("main.kl");
    let src = "s := \"a  b\" // literal\nn := s.int ?? 2\nif !s.is_empty { print(n - -1, s) }\n";
    write(&file, src);
    let (code, _, err) = run(keel().args(["fmt", "--compact"]).arg(&file));
    assert_eq!(code, 0, "{}", err);
    let packed = std::fs::read_to_string(&file).unwrap();
    assert!(packed.len() < src.len());
    assert!(keel::fmt::same_tokens(src, &packed));
    assert_eq!(keel::fmt::compact(&packed).unwrap(), packed);
    assert_eq!(keel::fmt::format(&packed).unwrap(), src);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn builds_preserve_c_sources_and_isolate_cached_executables() {
    let dir = scratch("build-cache");
    let src = dir.join("main.kl");
    let sibling = dir.join("demo.c");
    let out = dir.join(format!("demo{}", std::env::consts::EXE_SUFFIX));
    write(&sibling, "/* existing C source */");
    let build = |expected: &[u8]| {
        let (code, _, err) = run(keel().arg("build").arg(&src).arg("-o").arg(&out)
            .env("KEEL_CACHE", dir.join("cache")).env_remove("KEEL_NO_CACHE")
            .env_remove("KEEL_KEEP_C").env_remove("KEEL_CWARN").env_remove("KEEL_SANITIZE"));
        assert_eq!(code, 0, "{err}");
        assert_eq!(std::process::Command::new(&out).output().unwrap().stdout, expected);
        assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "/* existing C source */");
    };
    write(&src, "print(1)\n");
    build(b"1\n");
    let cache = std::fs::read_dir(dir.join("cache/build")).unwrap().flatten().map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "bin")).unwrap();
    let bytes = std::fs::read(&cache).unwrap();
    for _ in 0..2 {
        write(&out, "bad");
        assert_eq!(std::fs::read(&cache).unwrap(), bytes);
        build(b"1\n");
    }
    write(&cache, "corrupt");
    build(b"1\n");
    write(&src, "print(2)\n");
    build(b"2\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn guide_uses_embedded_public_declarations() {
    let (code, text, _) = run(keel().arg("guide"));
    assert_eq!(code, 0);
    assert!(text.contains("Keel agent guide"));
    let (_, list, _) = run(keel().args(["guide", "list"]));
    for (name, _) in keel::driver::STD_FILES {
        assert!(list.lines().any(|s| s == *name));
        let (code, api, err) = run(keel().args(["guide", name]));
        assert_eq!(code, 0, "{err}");
        assert!(api.contains(&format!("module {name}")));
        if *name == "os" {
            assert!(api.contains("fn env("));
            assert!(!api.contains("fn _env("));
        }
    }
    assert_eq!(run(keel().args(["guide", "nonexistent"])).0, 2);
}

#[test]
fn signed_sort_matches_rust_across_radix_boundaries() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = scratch("signed-sort");
    let src = dir.join("sort.kl");
    write(&src, "xs := []\nfor line in input.lines { xs.push(line.int!) }\nxs.sort\nfor x in xs { print(x) }\n");
    let exe = dir.join(format!("test{}", std::env::consts::EXE_SUFFIX));
    let (status, _, err) = run(keel().arg("build").arg(&src).arg("-o").arg(&exe));
    assert_eq!(status, 0, "{err}");
    let mut seed = 17u64;
    for n in [0, 1, 47, 48, 49, 255, 256, 257, 4096] {
        let mut values = Vec::new();
        for i in 0..n {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            values.push(if i % 5 == 0 { -1 } else { seed as i64 });
        }
        let mut child = Command::new(&exe).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for x in &values { writeln!(stdin, "{x}").unwrap(); }
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let actual: Vec<i64> = String::from_utf8(output.stdout).unwrap().lines().map(|line| line.parse().unwrap()).collect();
        values.sort();
        assert_eq!(actual, values);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn large_projects_rebuild_only_what_changed() {
    let dir = scratch("units");
    let module = |m: usize, k: usize| -> String {
        (0..40).map(|i| {
            let next = if i < 39 { format!(" + f{m}_{}(s)", i + 1) } else { String::new() };
            format!("fn f{m}_{i}(x int) int {{\n  s := x % 1000 + {}\n  for j in 0..3 {{\n    if s % 2 == 0 {{ s += j * {i} }} else {{ s = s * 3 % 1009 }}\n  }}\n  s{next}\n}}\n", if i == 0 { k } else { i })
        }).collect()
    };
    for m in 0..10 { write(&dir.join(format!("p/src/m{m}.kl")), &module(m, 1)); }
    let calls: String = (0..10).map(|m| format!("  t += m{m}.f{m}_0({m})\n")).collect();
    write(&dir.join("p/src/main.kl"), &format!("fn main() {{\n  t := 0\n{calls}  print(t)\n}}\n"));
    let out = dir.join(format!("out{}", std::env::consts::EXE_SUFFIX));
    let build = |cached: bool| {
        let mut c = keel();
        c.arg("build").arg(dir.join("p")).arg("-o").arg(&out).env("KEEL_CACHE", dir.join("cache"));
        for v in ["KEEL_NO_CACHE", "KEEL_KEEP_C", "KEEL_CWARN", "KEEL_SANITIZE"] { c.env_remove(v); }
        if !cached { c.env("KEEL_NO_CACHE", "1"); }
        let (code, _, err) = run(&mut c);
        assert_eq!(code, 0, "{err}");
        Command::new(&out).output().unwrap().stdout
    };
    let objects = || -> std::collections::BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir.join("cache/obj")).unwrap().flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "key"))
            .map(|e| (e.file_name().to_string_lossy().into(), std::fs::read(e.path()).unwrap())).collect()
    };
    let first = build(true);
    let before = objects();
    assert!(before.len() > 10, "{}", before.len());
    write(&dir.join("p/src/m3.kl"), &module(3, 2));
    let second = build(true);
    assert_ne!(first, second);
    let after = objects();
    assert_eq!(after.iter().filter(|(k, v)| before.get(*k) != Some(v)).count(), 1);
    assert_eq!(second, build(false));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn packages_install_update_and_protect_local_edits() {
    let dir = scratch("pkg");
    let lib = dir.join("lib");
    let app = dir.join("app");
    write(&lib.join("src/shapes.kl"), "fn area(w int, h int) int { w * h }\n");
    write(&lib.join("src/main.kl.txt"), "ignored");
    write(&app.join("src/main.kl"), "fn main() { print(1) }\n");
    let pkg = |args: &[&str]| run(keel().current_dir(&app).arg("pkg").args(args));
    let git = |args: &[&str]| {
        let out = Command::new("git").current_dir(&lib).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"]).args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    assert_eq!(pkg(&["add", "../escape", "../lib"]).0, 2);
    assert_eq!(pkg(&["add", "shapes", "../lib"]).0, 0);
    assert_eq!(pkg(&["add", "shapes", "../lib"]).0, 2);
    write(&app.join("src/main.kl"), "fn main() { print(shapes.area(2, 3)) }\n");
    assert_eq!(run(keel().current_dir(&app).arg("run")).1, "6\n");
    let (code, text, err) = pkg(&["verify"]);
    assert_eq!(code, 0, "{err}");
    assert!(text.starts_with("shapes  shapes  ../lib"), "{text}");
    // local edits block update and remove
    let vendored = app.join("src/vendor/shapes/shapes.kl");
    let original = std::fs::read_to_string(&vendored).unwrap();
    write(&vendored, "fn area(w int, h int) int { 0 }\n");
    for action in ["update", "remove"] { assert_eq!(pkg(&[action, "shapes"]).0, 2); }
    write(&vendored, &original);
    // an update that breaks the project leaves the old version in place
    write(&lib.join("src/shapes.kl"), "fn area(w int) int { w }\n");
    assert_eq!(pkg(&["update", "shapes"]).0, 2);
    assert_eq!(std::fs::read_to_string(&vendored).unwrap(), original);
    write(&lib.join("src/shapes.kl"), "fn area(w int, h int) int { w * h * 10 }\n");
    let (code, _, err) = pkg(&["update", "shapes"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(run(keel().current_dir(&app).arg("run")).1, "60\n");
    assert_eq!(pkg(&["remove", "shapes"]).0, 0);
    // git: a tag pins the version
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    git(&["tag", "v1"]);
    write(&lib.join("src/shapes.kl"), "fn area(w int, h int) int { 7 }\n");
    git(&["commit", "-qam", "two"]);
    let path = lib.canonicalize().unwrap().display().to_string().replace("\\\\?\\", "/").replace('\\', "/");
    let url = format!("file://{path}");
    let (code, _, err) = pkg(&["add", "shapes", &format!("{url}#v1")]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(run(keel().current_dir(&app).arg("run")).1, "60\n");
    assert!(pkg(&["list"]).1.contains("#v1 @ "));
    assert_eq!(pkg(&["add", "other", &format!("{url}#missing")]).0, 2);
    assert_eq!(pkg(&["remove", "shapes"]).0, 0);
    assert_eq!(std::fs::read_dir(app.join("src/vendor")).unwrap().count(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn language_server_answers_editor_requests() {
    use std::io::{BufRead, BufReader, Read, Write};
    use serde_json::{json, Value};
    let dir = scratch("lsp");
    let lib = "// Doubles a price.\nfn taxed(price int) int {\n  price * 2\n}\n";
    let main = "fn main() {\n  cost := 3\n  print(\"\u{1F600} {shop.taxed(cost)}\")\n  n := [1].len\n  print(n)\n}\n";
    write(&dir.join("src/shop.kl"), lib);
    write(&dir.join("src/main.kl"), main);
    let mut server = keel().arg("lsp").arg(&dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let mut stdout = BufReader::new(server.stdout.take().unwrap());
    let mut send = |v: Value| { let s = v.to_string(); write!(stdin, "Content-Length: {}\r\n\r\n{s}", s.len()).unwrap(); };
    let mut recv = || -> Value {
        let mut head = String::new();
        stdout.read_line(&mut head).unwrap();
        let n: usize = head.trim().rsplit(' ').next().unwrap().parse().unwrap();
        stdout.read_line(&mut head).unwrap();
        let mut body = vec![0; n];
        stdout.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    };
    let path = dir.join("src/main.kl").canonicalize().unwrap().display().to_string().replace("\\\\?\\", "/").replace('\\', "/");
    let uri = format!("file://{path}");
    let ask = |method: &str, params: Value| json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    send(ask("initialize", json!({})));
    assert_eq!(recv()["result"]["capabilities"]["hoverProvider"], true);
    send(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":main}}}));
    assert_eq!(recv()["params"]["diagnostics"], json!([]));
    let mut at = |method: &str, line: usize, name: &str| -> Value {
        let l = main.lines().nth(line).unwrap();
        let col = l[..l.find(name).unwrap()].encode_utf16().count() + 1;
        send(ask(method, json!({"textDocument":{"uri":uri},"position":{"line":line,"character":col},"query":"TAX","context":{"diagnostics":[]}})));
        recv()["result"].take()
    };
    let text = |v: Value| v["contents"]["value"].as_str().unwrap().to_string();
    let hover = text(at("textDocument/hover", 2, "taxed"));
    assert!(hover.contains("fn taxed(price i64) i64") || hover.contains("fn taxed(price int) int"), "{hover}");
    assert!(hover.contains("Doubles a price."));
    assert!(text(at("textDocument/hover", 2, "cost")).contains("cost i64"));
    assert!(text(at("textDocument/hover", 3, "len")).contains("fn Slice.len(self) i64"));
    let def = at("textDocument/definition", 2, "taxed");
    assert!(def["uri"].as_str().unwrap().ends_with("src/shop.kl"));
    assert_eq!(def["range"]["start"], json!({"line":1,"character":3}));
    let def = at("textDocument/definition", 2, "cost");
    assert_eq!(def["range"]["start"], json!({"line":1,"character":2}));
    assert_eq!(at("textDocument/definition", 4, "print"), Value::Null);
    assert_eq!(at("workspace/symbol", 0, "main")[0]["name"], "taxed");
    assert_eq!(at("textDocument/foldingRange", 0, "main"), json!([{"startLine":0,"endLine":4}]));
    assert_eq!(at("textDocument/documentSymbol", 0, "main")[0]["name"], "main");
    // an unsaved edit is checked without touching the file
    send(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":"fn main() {\n  print(shop.taxed(\"x\"))\n}\n"}]}}));
    let report = recv();
    assert_eq!(report["params"]["version"], 2);
    assert_eq!(report["params"]["diagnostics"][0]["range"]["start"]["line"], 1);
    assert_eq!(std::fs::read_to_string(dir.join("src/main.kl")).unwrap(), main);
    send(ask("shutdown", json!(null)));
    assert_eq!(recv()["result"], Value::Null);
    send(json!({"method":"exit"}));
    assert!(server.wait().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn language_server_finds_references_and_renames_across_files() {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Read, Write};
    let dir = scratch("lsp-rename");
    let files = ["main.kl", "store.kl", "store.test.kl", "util/text.kl"];
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/todo/src");
    for f in files {
        write(&dir.join("src").join(f), &std::fs::read_to_string(example.join(f)).unwrap());
    }
    let uri = |f: &str| {
        let path = dir.join("src").join(f).canonicalize().unwrap().display().to_string().replace("\\\\?\\", "/").replace('\\', "/");
        format!("file://{path}")
    };
    let mut server = keel().arg("lsp").arg(&dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let mut stdout = BufReader::new(server.stdout.take().unwrap());
    let mut send = |v: Value| { let s = v.to_string(); write!(stdin, "Content-Length: {}\r\n\r\n{s}", s.len()).unwrap(); };
    let mut recv = || -> Value {
        let mut head = String::new();
        stdout.read_line(&mut head).unwrap();
        let n: usize = head.trim().rsplit(' ').next().unwrap().parse().unwrap();
        stdout.read_line(&mut head).unwrap();
        let mut body = vec![0; n];
        stdout.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    };
    let ask = |method: &str, params: Value| json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    send(ask("initialize", json!({})));
    let capabilities = recv()["result"]["capabilities"].take();
    assert_eq!(capabilities["referencesProvider"], true);
    assert_eq!(capabilities["renameProvider"], json!({"prepareProvider":true}));
    // only main.kl is open: the other files are read from disk
    let main = std::fs::read_to_string(dir.join("src/main.kl")).unwrap();
    send(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri("main.kl"),"version":1,"text":main}}}));
    assert_eq!(recv()["params"]["diagnostics"], json!([]));
    let mut at = |method: &str, name: &str, extra: Value| -> Value {
        let (line, text) = main.lines().enumerate().find(|(_, l)| l.contains(name)).unwrap();
        let mut params = json!({"textDocument":{"uri":uri("main.kl")},"position":{"line":line,"character":text.find(name).unwrap() + 1}});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        send(ask(method, params));
        recv()
    };

    let found = at("textDocument/references", "open_count", json!({"context":{"includeDeclaration":true}}));
    let mut found: Vec<(String, u64)> = found["result"].as_array().unwrap().iter()
        .map(|l| (l["uri"].as_str().unwrap().rsplit('/').next().unwrap().to_string(), l["range"]["start"]["line"].as_u64().unwrap()))
        .collect();
    found.sort();
    let want = [("main.kl", 11), ("store.kl", 18), ("store.test.kl", 4), ("store.test.kl", 6)];
    assert_eq!(found, want.map(|(f, l)| (f.to_string(), l)));
    let found = at("textDocument/references", "open_count", json!({"context":{"includeDeclaration":false}}));
    assert_eq!(found["result"].as_array().unwrap().len(), 3);

    let prepared = at("textDocument/prepareRename", "title(", json!({}));
    assert_eq!(prepared["result"]["placeholder"], "title");
    assert_eq!(prepared["result"]["range"]["start"], json!({"line":8,"character":15}));
    for (name, new) in [("print", "show"), ("fn main", "f"), ("Store", "store")] {
        let refused = at("textDocument/rename", name, json!({"newName":new}));
        assert!(refused["error"]["message"].is_string() && refused.get("result").is_none(), "{name}: {refused}");
    }
    assert!(at("textDocument/prepareRename", "print", json!({}))["error"]["message"].as_str().unwrap().contains("standard library"));

    let edit = at("textDocument/rename", "Store", json!({"newName":"Todos"}))["result"]["changes"].take();
    assert_eq!(edit.as_object().unwrap().len(), 3, "{edit}");
    // applied to the files, the project still checks and its tests pass
    for f in files {
        let Some(edits) = edit.get(uri(f)) else { continue };
        let path = dir.join("src").join(f);
        let mut lines: Vec<String> = std::fs::read_to_string(&path).unwrap().split('\n').map(String::from).collect();
        let mut edits = edits.as_array().unwrap().clone();
        edits.sort_by_key(|e| (e["range"]["start"]["line"].as_u64(), e["range"]["start"]["character"].as_u64()));
        for e in edits.iter().rev() {
            let n = |end: &str, key: &str| e["range"][end][key].as_u64().unwrap() as usize;
            lines[n("start", "line")].replace_range(n("start", "character")..n("end", "character"), e["newText"].as_str().unwrap());
        }
        write(&path, &lines.join("\n"));
        assert!(!std::fs::read_to_string(&path).unwrap().contains("Store."), "{f}");
    }
    let (code, out, err) = run(keel().arg("test").arg(&dir));
    assert_eq!(code, 0, "{out}{err}");
    send(ask("shutdown", json!(null)));
    assert_eq!(recv()["result"], Value::Null);
    send(json!({"method":"exit"}));
    assert!(server.wait().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn backend_programs_do_not_require_frontend_library() {
    let dir = scratch("backend-only");
    let src = dir.join("main.kl");
    let out = dir.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    write(&src, "print(\"backend ok\", 2 + 3)\n");
    let (code, _, err) = run(
        keel()
            .args(["build"])
            .arg(&src)
            .arg("-o")
            .arg(&out)
            .env("KEEL_FRONTEND_LIB_DIR", dir.join("does-not-exist")),
    );
    assert_eq!(code, 0, "{err}");
    let (code, text, err) = run(&mut Command::new(&out));
    assert_eq!(code, 0, "{err}");
    assert_eq!(text, "backend ok 5\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_frontend_app_scaffolds_audits_cleanly_and_renders_offscreen() {
    let dir = scratch("native-app-e2e");
    let app = dir.join("demo");
    let (code, _, err) = run(keel().args(["app", "new"]).arg(&app));
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run(keel().args(["app", "test"]).arg(&app));
    assert_eq!(code, 0, "{out}{err}");
    let (code, audit_out, err) = run(keel().args(["audit"]).arg(&app));
    assert_eq!(code, 0, "{err}");
    assert!(format!("{audit_out}{err}").contains("0 unsafe items"), "{audit_out}{err}");
    let script = dir.join("script.json");
    write(
        &script,
        r#"[
            {"type":"wait","ms":80},
            {"type":"expect_no_errors"},
            {"type":"expect_text","selector":"button","contains":"Count: 0"},
            {"type":"click","selector":"button"},
            {"type":"wait","ms":80},
            {"type":"expect_text","selector":"button","contains":"Count: 1"},
            {"type":"expect_no_errors"}
        ]"#,
    );
    let (code, out, err) = run(keel().args(["app", "render"]).arg(&app).arg("--script").arg(&script));
    assert_eq!(code, 0, "{out}{err}");
    std::fs::remove_dir_all(dir).unwrap();
}
