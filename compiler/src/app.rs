//! `keel app`: applications with a Keel backend and a Rendrix front end.
//!
//! An app is a Keel project (`src/*.kl`) with a Rendrix project in `ui/` (`ui/rendrix.json`).
//! The Keel program is the native backend: `ui.serve` answers HTTP on 127.0.0.1. Rendrix
//! (TypeScript on its own DOM, CSS and GPU renderer) is the front end and calls the backend
//! through `ui/src/keel.ts`. These commands build both, start the backend on a free port, tell
//! the front end where it is (the `KEEL_BACKEND` environment variable, which the page
//! reads with `rendrix.env`, and `ui/keel.json`, for a Rendrix without that API) and open the
//! window.
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{exit, Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

pub const USAGE: &str = "usage: keel app <command> [dir] [flags]
  new <dir> [--name N]       a new app: a Keel backend (src/) and a Rendrix front end (ui/)
  dev [dir] [rendrix flags]  run it, rebuilding the backend and the front end on change
  run [dir] [rendrix flags]  build both and run once (flags such as --headless --script s.json
                             --screenshot out.png go to Rendrix)
  build [dir]                write dist/<name>-backend and dist/<name>.rdxapp
  package [dir]              a standalone app in dist/<name>/: run dist/<name>/<name>
  check [dir]                type-check the backend and the front end
  setup [--force]            download or update Rendrix and build it (into ~/.keel/rendrix)
  doctor [dir]               show which Rendrix is used and check the project
dir defaults to '.'. `keel run <dir>` on an app is `keel app run <dir>`.
Environment: KEEL_RENDRIX (a Rendrix checkout, its rendrix.mjs or a rendrix executable),
KEEL_HOME (default ~/.keel), KEEL_PORT (the backend port; default: a free one).";

/// The Rendrix revision `keel app setup` downloads: the one this Keel was tested with.
const RENDRIX_GIT: &str = "https://github.com/ByteTheDev/Rendrix";
const RENDRIX_REV: &str = "a179f97583d12187c3d0b24179b51b368a21861d";
/// The files earlier Keels patched in that download; `setup` may overwrite them.
const RENDRIX_PATCHED: [&str; 2] = ["engine/crates/rendrix-js/src/host.rs", "engine/crates/rendrix-js/src/prelude/web.js"];

const T_MAIN_KL: &str = include_str!("../templates/app/src/main.kl");
const T_MAIN_TEST_KL: &str = include_str!("../templates/app/src/main.test.kl");
const T_GITIGNORE: &str = include_str!("../templates/app/gitignore");
const T_RENDRIX_JSON: &str = include_str!("../templates/app/ui/rendrix.json");
const T_INDEX_HTML: &str = include_str!("../templates/app/ui/index.html");
const T_STYLES: &str = include_str!("../templates/app/ui/styles.css");
const T_TSCONFIG: &str = include_str!("../templates/app/ui/tsconfig.json");
const T_MAIN_TSX: &str = include_str!("../templates/app/ui/src/main.tsx");
const T_KEEL_TS: &str = include_str!("../templates/app/ui/src/keel.ts");
const T_LAUNCHER: &str = include_str!("../templates/launcher.c");

fn die(msg: &str) -> ! {
    eprintln!("error: {}", msg);
    exit(1)
}

fn info(msg: &str) {
    eprintln!("keel app: {}", msg);
}

pub fn main(raw: &[String]) -> ! {
    let Some(cmd) = raw.first() else {
        println!("{}", USAGE);
        exit(2)
    };
    let rest = &raw[1..];
    match cmd.as_str() {
        "new" => new_cmd(rest),
        "dev" => {
            let (dir, extra) = dir_and_rest(rest);
            launch(&App::open(&dir), true, &extra)
        }
        "run" => {
            let (dir, extra) = dir_and_rest(rest);
            launch(&App::open(&dir), false, &extra)
        }
        "build" => build_cmd(&App::open(&dir_only(rest))),
        "package" => package_cmd(&App::open(&dir_only(rest))),
        "check" => check_cmd(&App::open(&dir_only(rest))),
        "setup" => setup_cmd(rest),
        "doctor" => doctor_cmd(rest),
        "-h" | "--help" | "help" => {
            println!("{}", USAGE);
            exit(0)
        }
        _ => {
            eprintln!("{}", USAGE);
            exit(2)
        }
    }
}

/// Whether `dir` is an app: a directory with `ui/rendrix.json`.
pub fn is_app(dir: &str) -> bool {
    Path::new(dir).join("ui").join("rendrix.json").is_file()
}

/// The app directory (the first argument when it is not a flag) and the rest.
fn dir_and_rest(rest: &[String]) -> (String, Vec<String>) {
    match rest.first() {
        Some(d) if !d.starts_with('-') && Path::new(d).is_dir() => (d.clone(), rest[1..].iter().filter(|a| *a != "--").cloned().collect()),
        _ => (".".into(), rest.iter().filter(|a| *a != "--").cloned().collect()),
    }
}

fn dir_only(rest: &[String]) -> String {
    match rest {
        [] => ".".into(),
        [d] if !d.starts_with('-') => d.clone(),
        _ => {
            eprintln!("{}", USAGE);
            exit(2)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The project

struct App {
    root: PathBuf,
    ui: PathBuf,
    name: String,
}

impl App {
    fn open(dir: &str) -> App {
        let root = Path::new(dir).canonicalize().unwrap_or_else(|_| die(&format!("{}: no such directory", dir)));
        let root = strip_verbatim(root);
        let ui = root.join("ui");
        if !ui.join("rendrix.json").is_file() {
            die(&format!(
                "{} is not a Keel app: it has no ui/rendrix.json. Create one with `keel app new <dir>`, or run a backend alone with `keel run`.",
                root.display()
            ));
        }
        if !crate::driver::source_root(&root.display().to_string()).is_dir() {
            die(&format!("{}: no Keel sources (src/*.kl)", root.display()));
        }
        let cfg = std::fs::read_to_string(ui.join("rendrix.json")).unwrap_or_default();
        let name = json_string_field(&cfg, "name").filter(|n| valid_name(n)).unwrap_or_else(|| sanitize_name(&dir_name(&root)));
        App { root, ui, name }
    }

    fn root_str(&self) -> String {
        self.root.display().to_string()
    }

    fn dist(&self) -> PathBuf {
        self.root.join("dist")
    }
}

/// Without the `\\?\` prefix that `canonicalize` adds on Windows, which gcc and node reject.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.display().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(t) if !t.starts_with("UNC") => PathBuf::from(t),
        _ => p,
    }
}

fn dir_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "app".into())
}

/// A Rendrix app name: 1 to 64 letters, digits, `-` or `_`, starting with a letter.
fn valid_name(n: &str) -> bool {
    let mut cs = n.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_alphabetic()) && n.len() <= 64 && cs.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn sanitize_name(n: &str) -> String {
    let mut s: String = n.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    if !s.starts_with(|c: char| c.is_ascii_alphabetic()) {
        s = format!("app-{}", s);
    }
    s.truncate(64);
    s
}

/// The string value of `"key": "..."` in a JSON text (the first one; enough for rendrix.json).
fn json_string_field(text: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let at = text.find(&pat)? + pat.len();
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

// ---------------------------------------------------------------------------------------------
// Finding Rendrix

struct Rendrix {
    /// The program and the arguments before the command (`node .../rendrix.mjs`).
    program: PathBuf,
    pre: Vec<String>,
    /// The checkout it runs from, if known (for type declarations and the runtime).
    checkout: Option<PathBuf>,
    from: String,
}

impl Rendrix {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.pre).args(args);
        c
    }

    /// The directory with `index.d.ts` and `jsx-runtime.d.ts`.
    fn types_dir(&self) -> Option<PathBuf> {
        let d = self.checkout.as_ref()?.join("packages").join("types");
        d.join("index.d.ts").is_file().then_some(d)
    }

    /// The `rendrix-runtime` executable: `RENDRIX_RUNTIME`, else the checkout's release build.
    fn runtime(&self) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("RENDRIX_RUNTIME").map(PathBuf::from).filter(|p| p.is_file()) {
            return Some(p);
        }
        let exe = format!("rendrix-runtime{}", std::env::consts::EXE_SUFFIX);
        let c = self.checkout.as_ref()?.join("engine").join("target");
        [c.join("release").join(&exe), c.join("debug").join(&exe)].into_iter().find(|p| p.is_file())
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

/// `KEEL_HOME`, else `~/.keel`.
fn keel_home() -> PathBuf {
    std::env::var_os("KEEL_HOME").map(PathBuf::from).or_else(|| home_dir().map(|h| h.join(".keel"))).unwrap_or_else(|| PathBuf::from(".keel"))
}

fn managed_checkout() -> PathBuf {
    keel_home().join("rendrix")
}

fn cli_in(checkout: &Path) -> PathBuf {
    checkout.join("packages").join("cli").join("bin").join("rendrix.mjs")
}

/// What runs the Rendrix CLI: `KEEL_NODE`, else Node, else Bun when only Bun is installed.
fn node() -> PathBuf {
    if let Some(p) = std::env::var_os("KEEL_NODE") {
        return PathBuf::from(p);
    }
    PathBuf::from(if on_path("node").is_none() && on_path("bun").is_some() { "bun" } else { "node" })
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) { vec![".cmd".into(), ".exe".into(), ".bat".into(), "".into()] } else { vec!["".into()] };
    std::env::split_paths(&path).find_map(|d| exts.iter().map(|e| d.join(format!("{}{}", name, e))).find(|p| p.is_file()))
}

fn rendrix_from(p: &Path, from: &str) -> Option<Rendrix> {
    if p.is_dir() && cli_in(p).is_file() {
        return Some(Rendrix { program: node(), pre: vec![cli_in(p).display().to_string()], checkout: Some(p.to_path_buf()), from: from.into() });
    }
    let s = p.display().to_string();
    if p.is_file() && (s.ends_with(".mjs") || s.ends_with(".js")) {
        // .../packages/cli/bin/rendrix.mjs → the checkout is four levels up
        let checkout = p.parent().and_then(|b| b.parent()).and_then(|c| c.parent()).and_then(|k| k.parent()).map(Path::to_path_buf);
        return Some(Rendrix { program: node(), pre: vec![s], checkout: checkout.filter(|c| cli_in(c).is_file()), from: from.into() });
    }
    if p.is_file() {
        return Some(Rendrix { program: p.to_path_buf(), pre: vec![], checkout: None, from: from.into() });
    }
    None
}

/// Rendrix: `KEEL_RENDRIX`, else the copy `keel app setup` made, else `rendrix` on PATH.
fn find_rendrix() -> Option<Rendrix> {
    if let Some(p) = std::env::var_os("KEEL_RENDRIX") {
        let p = PathBuf::from(p);
        return match rendrix_from(&p, "KEEL_RENDRIX") {
            Some(r) => Some(r),
            None => die(&format!("KEEL_RENDRIX is {}, which is not a Rendrix checkout, rendrix.mjs or executable", p.display())),
        };
    }
    let m = managed_checkout();
    if cli_in(&m).is_file() {
        return rendrix_from(&m, "keel app setup");
    }
    let exe = on_path("rendrix")?;
    // an npm install links bin/rendrix to .../packages/cli/bin/rendrix.mjs or similar
    let real = exe.canonicalize().map(strip_verbatim).unwrap_or(exe.clone());
    if real.extension().is_some_and(|e| e == "mjs") {
        return rendrix_from(&real, "PATH");
    }
    Some(Rendrix { program: exe, pre: vec![], checkout: None, from: "PATH".into() })
}

fn need_rendrix() -> Rendrix {
    find_rendrix().unwrap_or_else(|| {
        die("Rendrix, which draws Keel app front ends, is not installed.\nRun `keel app setup` to download and build it (needs git, Node 18+ or Bun, and Rust), or set KEEL_RENDRIX to a Rendrix checkout.")
    })
}

// ---------------------------------------------------------------------------------------------
// keel app new

fn new_cmd(rest: &[String]) -> ! {
    let mut dir = None;
    let mut name = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--name" => {
                i += 1;
                name = rest.get(i).cloned();
            }
            f if f.starts_with('-') => die(&format!("unknown flag {}\n{}", f, USAGE)),
            d => dir = Some(d.to_string()),
        }
        i += 1;
    }
    let Some(dir) = dir else { die("keel app new needs a directory: keel app new my-app") };
    let root = PathBuf::from(&dir);
    if root.exists() && std::fs::read_dir(&root).map(|mut r| r.next().is_some()).unwrap_or(true) {
        die(&format!("{} exists and is not empty", dir));
    }
    let name = match name {
        Some(n) if valid_name(&n) => n,
        Some(n) => die(&format!("--name {}: use 1 to 64 letters, digits, - or _, starting with a letter", n)),
        None => sanitize_name(&dir_name(&std::env::current_dir().unwrap_or_default().join(&root))),
    };
    let files: &[(&str, &str)] = &[
        ("src/main.kl", T_MAIN_KL),
        ("src/main.test.kl", T_MAIN_TEST_KL),
        (".gitignore", T_GITIGNORE),
        ("ui/rendrix.json", T_RENDRIX_JSON),
        ("ui/index.html", T_INDEX_HTML),
        ("ui/styles.css", T_STYLES),
        ("ui/tsconfig.json", T_TSCONFIG),
        ("ui/src/main.tsx", T_MAIN_TSX),
        ("ui/src/keel.ts", T_KEEL_TS),
    ];
    for (rel, text) in files {
        let p = root.join(rel);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap_or_else(|e| die(&format!("cannot create {}: {}", d.display(), e)));
        }
        std::fs::write(&p, text.replace("{{name}}", &name)).unwrap_or_else(|e| die(&format!("cannot write {}: {}", p.display(), e)));
    }
    if let Some(r) = find_rendrix() {
        let _ = sync_types(&root.join("ui"), &r);
    }
    println!("created {} ({}): a Keel backend in src/ and a Rendrix front end in ui/", dir, name);
    println!("  cd {}", dir);
    if find_rendrix().is_none() {
        println!("  keel app setup   # once: download and build Rendrix");
    }
    println!("  keel app dev     # open the window; edits to src/ or ui/ reload");
    println!("  keel test        # the backend's tests");
    exit(0)
}

// ---------------------------------------------------------------------------------------------
// Building

fn keel_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("keel"))
}

/// Compiles the backend to `out` with this keel; false (diagnostics printed) on failure.
fn build_backend(app: &App, out: &Path) -> bool {
    let st = Command::new(keel_exe()).arg("build").arg(app.root_str()).arg("-o").arg(out).status();
    matches!(st, Ok(s) if s.success())
}

/// Copies Rendrix's TypeScript declarations to ui/.keel/types, where the app's tsconfig.json
/// looks for them; keeps the project independent of where Rendrix is installed.
fn sync_types(ui: &Path, r: &Rendrix) -> Result<(), String> {
    let Some(src) = r.types_dir() else { return Ok(()) };
    let dst = ui.join(".keel").join("types");
    std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(&src).map_err(|e| e.to_string())?.flatten() {
        let p = e.path();
        if p.to_string_lossy().ends_with(".d.ts") {
            let to = dst.join(e.file_name());
            let new = std::fs::read(&p).map_err(|e| e.to_string())?;
            if std::fs::read(&to).ok().as_deref() != Some(&new[..]) {
                std::fs::write(&to, new).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// Writes ui/keel.json, which tells any Rendrix build of the front end where the backend is.
fn write_keel_json(ui: &Path, url: &str) {
    let text = format!("{{\n  \"backend\": {}\n}}\n", json_str(url));
    if std::fs::read_to_string(ui.join("keel.json")).ok().as_deref() != Some(text.as_str()) {
        std::fs::write(ui.join("keel.json"), text).unwrap_or_else(|e| die(&format!("cannot write ui/keel.json: {}", e)));
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or_else(|e| die(&format!("cannot find a free port: {}", e)))
}

fn backend_port() -> u16 {
    match std::env::var("KEEL_PORT") {
        Ok(p) => p.parse().unwrap_or_else(|_| die(&format!("KEEL_PORT={} is not a port", p))),
        Err(_) => free_port(),
    }
}

/// Where `run` and `dev` build the backend: outside ui/, whose changes Rendrix watches.
fn build_dir(app: &App) -> PathBuf {
    let d = std::env::temp_dir().join(format!("keel-app-{}-{}", app.name, std::process::id()));
    std::fs::create_dir_all(&d).unwrap_or_else(|e| die(&format!("cannot create {}: {}", d.display(), e)));
    d
}

// ---------------------------------------------------------------------------------------------
// The running backend

struct Backend {
    child: Child,
}

fn start_backend(exe: &Path, port: u16) -> Result<Backend, String> {
    let mut child = Command::new(exe)
        .env("KEEL_PORT", port.to_string())
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start the backend {}: {}", exe.display(), e))?;
    // ready once it accepts connections
    let started = Instant::now();
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!("the backend exited ({}) before it listened on port {}; does it call ui.serve?", st, port));
        }
        if TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(200)).is_ok() {
            return Ok(Backend { child });
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("the backend did not listen on 127.0.0.1:{} within 20 s; it must serve with ui.serve (or on ui.port())", port));
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

impl Backend {
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The newest modification time of the backend's sources (.kl and .c under the source root).
fn sources_mtime(app: &App) -> Option<SystemTime> {
    fn walk(d: &Path, best: &mut Option<SystemTime>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "ui" || name == "dist" || name == "target" || name == "node_modules" {
                continue;
            }
            if p.is_dir() {
                walk(&p, best);
            } else if name.ends_with(".kl") || name.ends_with(".c") {
                if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                    if best.is_none_or(|b| t > b) {
                        *best = Some(t);
                    }
                }
            }
        }
    }
    let mut best = None;
    walk(&crate::driver::source_root(&app.root_str()), &mut best);
    best
}

/// `keel app run` and `keel app dev`.
fn launch(app: &App, dev: bool, extra: &[String]) -> ! {
    let r = need_rendrix();
    if let Err(e) = sync_types(&app.ui, &r) {
        info(&format!("cannot copy the Rendrix type declarations: {}", e));
    }
    let bdir = build_dir(app);
    let exe = crate::driver::exe_path(&bdir.join(&app.name).display().to_string());
    info("building the backend");
    if !build_backend(app, &exe) {
        exit(1)
    }
    let port = backend_port();
    let url = format!("http://127.0.0.1:{}", port);
    write_keel_json(&app.ui, &url);
    let mut backend = start_backend(&exe, port).unwrap_or_else(|e| die(&e));
    info(&format!("backend on {}", url));

    let ui = app.ui.display().to_string();
    let mut args: Vec<&str> = vec![if dev { "dev" } else { "run" }, &ui];
    args.extend(extra.iter().map(String::as_str));
    let mut front = r
        .cmd(&args)
        .env("KEEL_BACKEND", &url)
        .env("KEEL_PORT", port.to_string())
        .spawn()
        .unwrap_or_else(|e| {
            backend.stop();
            die(&format!("cannot start Rendrix ({}): {}", r.from, e))
        });

    if dev {
        // the backend restarts when its sources change; the front end reloads itself
        let mut seen = sources_mtime(app);
        let mut gen = 0;
        loop {
            if let Ok(Some(st)) = front.try_wait() {
                backend.stop();
                let _ = std::fs::remove_dir_all(&bdir);
                exit(st.code().unwrap_or(1));
            }
            std::thread::sleep(Duration::from_millis(400));
            let now = sources_mtime(app);
            if now == seen {
                continue;
            }
            seen = now;
            gen += 1;
            info("backend sources changed; rebuilding");
            let next = crate::driver::exe_path(&bdir.join(format!("{}-{}", app.name, gen)).display().to_string());
            if !build_backend(app, &next) {
                info("the backend did not build; the last working one keeps running");
                continue;
            }
            backend.stop();
            match start_backend(&next, port) {
                Ok(b) => {
                    backend = b;
                    info(&format!("backend restarted on {}", url));
                }
                Err(e) => info(&format!("{}; fix it and save again", e)),
            }
        }
    }
    let st = front.wait();
    backend.stop();
    let _ = std::fs::remove_dir_all(&bdir);
    exit(st.ok().and_then(|s| s.code()).unwrap_or(1))
}

fn build_cmd(app: &App) -> ! {
    let r = need_rendrix();
    let _ = sync_types(&app.ui, &r);
    let dist = app.dist();
    std::fs::create_dir_all(&dist).unwrap_or_else(|e| die(&format!("cannot create {}: {}", dist.display(), e)));
    let exe = crate::driver::exe_path(&dist.join(format!("{}-backend", app.name)).display().to_string());
    if !build_backend(app, &exe) {
        exit(1)
    }
    println!("backend   {}", exe.display());
    let port = default_port(&app.name);
    write_keel_json(&app.ui, &format!("http://127.0.0.1:{}", port));
    let out = dist.join(format!("{}.rdxapp", app.name));
    let ui = app.ui.display().to_string();
    let out_s = out.display().to_string();
    let st = r.cmd(&["build", &ui, "--out", &out_s]).status();
    if !matches!(st, Ok(s) if s.success()) {
        exit(1)
    }
    println!("front end {}", out.display());
    println!("run both with: KEEL_PORT={} {} & KEEL_BACKEND=http://127.0.0.1:{} rendrix-runtime run {}", port, exe.display(), port, out.display());
    exit(0)
}

/// The port a packaged app's backend uses when it is free: fixed per app name, from 20000 to
/// 59999, so that a front end that cannot read KEEL_BACKEND still finds it.
fn default_port(name: &str) -> u16 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    20000 + (h % 40000) as u16
}

fn check_cmd(app: &App) -> ! {
    let st = Command::new(keel_exe()).arg("check").arg(app.root_str()).status();
    let backend_ok = matches!(st, Ok(s) if s.success());
    let r = need_rendrix();
    let _ = sync_types(&app.ui, &r);
    let ui = app.ui.display().to_string();
    let st = r.cmd(&["check", &ui]).status();
    let front_ok = matches!(st, Ok(s) if s.success());
    if backend_ok && front_ok {
        println!("ok: backend and front end");
        exit(0)
    }
    exit(1)
}

// ---------------------------------------------------------------------------------------------
// keel app package

/// Compiles the launcher of the app `name` to `out`.
fn compile_launcher(name: &str, port: u16, out: &Path) -> Result<(), String> {
    let src = T_LAUNCHER.replace("{{name}}", name).replace("{{port}}", &port.to_string());
    let tmp = std::env::temp_dir().join(format!("keel-launcher-{}.c", std::process::id()));
    std::fs::write(&tmp, src).map_err(|e| e.to_string())?;
    let mut args: Vec<String> = vec!["-std=c11".into(), "-O2".into(), "-o".into(), out.display().to_string(), tmp.display().to_string()];
    if cfg!(windows) {
        args.extend(["-lws2_32".into(), "-mwindows".into()]);
    }
    let res = crate::driver::run_cc(&args);
    let _ = std::fs::remove_file(&tmp);
    res
}

fn package_cmd(app: &App) -> ! {
    let r = need_rendrix();
    let _ = sync_types(&app.ui, &r);
    let out = app.dist().join(&app.name);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap_or_else(|e| die(&format!("cannot create {}: {}", out.display(), e)));
    // the backend
    let backend = crate::driver::exe_path(&out.join(format!("{}-backend", app.name)).display().to_string());
    if !build_backend(app, &backend) {
        exit(1)
    }
    // the front end: one standalone Rendrix executable (the runtime with the bundle attached)
    let port = default_port(&app.name);
    write_keel_json(&app.ui, &format!("http://127.0.0.1:{}", port));
    let bundle = std::env::temp_dir().join(format!("keel-app-{}-{}.rdxapp", app.name, std::process::id()));
    let (ui, bundle_s) = (app.ui.display().to_string(), bundle.display().to_string());
    let st = r.cmd(&["build", &ui, "--out", &bundle_s]).status();
    if !matches!(st, Ok(s) if s.success()) {
        exit(1)
    }
    let rt = r.runtime().unwrap_or_else(|| die("the Rendrix runtime was not found: run `keel app setup`, or set RENDRIX_RUNTIME to a rendrix-runtime executable"));
    let front = crate::driver::exe_path(&out.join(format!("{}-ui", app.name)).display().to_string());
    let st = Command::new(&rt).arg("pack").arg(&bundle).arg("--out").arg(&front).arg("--runtime").arg(&rt).status();
    let _ = std::fs::remove_file(&bundle);
    if !matches!(st, Ok(s) if s.success()) || !front.is_file() {
        die(&format!("could not write the front end {}", front.display()));
    }
    // the launcher: starts the backend, opens the front end, stops the backend when it closes
    let launcher = crate::driver::exe_path(&out.join(&app.name).display().to_string());
    if let Err(e) = compile_launcher(&app.name, port, &launcher) {
        die(&format!("cannot compile the launcher: {}", e));
    }
    println!("packaged {}", out.display());
    println!("  {}   start here: runs the backend and opens the window", launcher.display());
    println!("  {}", backend.display());
    println!("  {}", front.display());
    exit(0)
}

// ---------------------------------------------------------------------------------------------
// keel app setup and doctor

fn run_step(what: &str, c: &mut Command) {
    info(what);
    match c.status() {
        Ok(s) if s.success() => {}
        Ok(s) => die(&format!("{} failed ({})", what, s)),
        Err(e) => die(&format!("{}: cannot run {:?}: {}", what, c.get_program(), e)),
    }
}

/// The trimmed output of `git -C dir args`, or None when it fails.
fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn setup_cmd(rest: &[String]) -> ! {
    let force = rest.iter().any(|a| a == "--force");
    if let Some(f) = rest.iter().find(|a| *a != "--force") {
        die(&format!("unknown argument {}\n{}", f, USAGE));
    }
    let dir = managed_checkout();
    if force {
        let _ = std::fs::remove_dir_all(&dir);
    }
    if !dir.join(".git").is_dir() {
        if dir.exists() {
            die(&format!("{} exists but is not a git checkout; remove it or run `keel app setup --force`", dir.display()));
        }
        std::fs::create_dir_all(keel_home()).unwrap_or_else(|e| die(&e.to_string()));
        run_step(&format!("downloading Rendrix into {}", dir.display()), Command::new("git").args(["clone", "--filter=blob:none", "--no-checkout", RENDRIX_GIT]).arg(&dir));
        run_step(&format!("checking out {}", &RENDRIX_REV[..10]), Command::new("git").arg("-C").arg(&dir).args(["checkout", "--quiet", RENDRIX_REV]));
    } else if git_out(&dir, &["rev-parse", "HEAD"]).as_deref() != Some(RENDRIX_REV) {
        // a download made by another Keel: move it to this one's revision, keeping anyone's edits
        let changed = git_out(&dir, &["diff", "--name-only", "HEAD"]).unwrap_or_default();
        if let Some(f) = changed.lines().find(|f| !RENDRIX_PATCHED.contains(f)) {
            die(&format!("{} has local changes ({}); undo them, or run `keel app setup --force` to start again from a fresh download", dir.display(), f));
        }
        run_step("downloading the new Rendrix revision", Command::new("git").arg("-C").arg(&dir).args(["fetch", "--quiet", "origin", RENDRIX_REV]));
        run_step(&format!("checking out {}", &RENDRIX_REV[..10]), Command::new("git").arg("-C").arg(&dir).args(["checkout", "--quiet", "--force", RENDRIX_REV]));
    }
    // the CLI's npm packages: npm when it is there, else Bun, which also runs the CLI
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let (pm, args): (&str, &[&str]) = if on_path("npm").is_none() && on_path("bun").is_some() { ("bun", &["install", "--no-save"]) } else { (npm, &["install", "--no-audit", "--no-fund"]) };
    run_step(&format!("installing the Rendrix CLI's packages ({} install)", pm.trim_end_matches(".cmd")), Command::new(pm).current_dir(&dir).args(args));
    run_step(
        "building the Rendrix runtime (cargo build --release; the first build takes several minutes)",
        Command::new("cargo").current_dir(&dir).args(["build", "--release", "-p", "rendrix-runtime", "--manifest-path", "engine/Cargo.toml"]),
    );
    println!("Rendrix is ready in {}", dir.display());
    println!("next: keel app new my-app && cd my-app && keel app dev");
    exit(0)
}

fn doctor_cmd(rest: &[String]) -> ! {
    let mut bad = 0;
    match find_rendrix() {
        Some(r) => {
            println!("rendrix   {} (from {})", r.pre.first().cloned().unwrap_or_else(|| r.program.display().to_string()), r.from);
            if let Some(rev) = r.checkout.as_deref().and_then(|c| git_out(c, &["rev-parse", "HEAD"])) {
                let note = if rev == RENDRIX_REV {
                    "the revision this Keel was tested with".to_string()
                } else if r.from == "keel app setup" {
                    format!("this Keel was tested with {}; run `keel app setup` to update", &RENDRIX_REV[..10])
                } else {
                    format!("this Keel was tested with {}", &RENDRIX_REV[..10])
                };
                println!("revision  {} ({})", rev.get(..10).unwrap_or(&rev), note);
            }
            let st = r.cmd(&["doctor"]).status();
            if !matches!(st, Ok(s) if s.success()) {
                bad += 1;
            }
        }
        None => {
            println!("rendrix   not found: run `keel app setup`, or set KEEL_RENDRIX");
            bad += 1;
        }
    }
    let dir = rest.first().cloned().unwrap_or_else(|| ".".into());
    if is_app(&dir) {
        let app = App::open(&dir);
        println!("app       {} ({})", app.name, app.root.display());
    }
    let _ = std::io::stdout().flush();
    exit(if bad > 0 { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(valid_name("my-app_2"));
        assert!(!valid_name("2app"));
        assert!(!valid_name(""));
        assert_eq!(sanitize_name("my app"), "my-app");
        assert_eq!(sanitize_name("9lives"), "app-9lives");
    }

    #[test]
    fn reads_json_fields() {
        assert_eq!(json_string_field("{ \"name\" : \"todo\", \"x\": 1 }", "name").as_deref(), Some("todo"));
        assert_eq!(json_string_field("{}", "name"), None);
        assert_eq!(json_str("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn default_port_is_stable_and_in_range() {
        let p = default_port("todo");
        assert_eq!(p, default_port("todo"));
        assert!((20000..60000).contains(&p));
    }

    #[test]
    fn launcher_compiles_on_this_platform() {
        let out = crate::driver::exe_path(&std::env::temp_dir().join(format!("keel-launcher-test-{}", std::process::id())).display().to_string());
        let res = compile_launcher("todo", 20000, &out);
        let built = out.is_file();
        let _ = std::fs::remove_file(&out);
        assert_eq!(res, Ok(()));
        assert!(built);
    }
}
