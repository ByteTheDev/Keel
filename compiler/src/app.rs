//! Project commands for native Keel applications.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

pub const USAGE: &str = "usage: keel app <command> [dir]\n\
  new <dir> [--name NAME]  create a native Keel application\n\
  run [dir] [--devtools[=PORT]]  build and run the application\n\
  dev [dir] [--devtools[=PORT]]  run, rebuilding and reloading when files change\n\
  build [dir]              build the application in its project directory\n\
  test [dir]               run the application's Keel tests\n\
  check [dir]              type-check the application\n\
  render [dir] --script P  run a scripted offscreen rendering\n\
  package [dir]            create dist/<name> with its native library\n\
The frontend is built on demand from the Keel engine; Rust and a C compiler are required.";

fn die(msg: impl std::fmt::Display) -> ! { eprintln!("error: {msg}"); exit(1) }

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic()) && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn create(args: &[String]) -> Result<(), String> {
    let mut path = None;
    let mut name = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--name" {
            if name.is_some() { return Err("--name was supplied twice".into()); }
            name = Some(args.next().ok_or("--name needs a value")?.clone());
        } else if arg.starts_with('-') || path.is_some() {
            return Err("usage: keel app new <dir> [--name NAME]".into());
        } else { path = Some(PathBuf::from(arg)); }
    }
    let path = path.ok_or("keel app new needs a directory")?;
    let name = name.unwrap_or_else(|| path.file_name().unwrap_or_default().to_string_lossy().into_owned());
    if !valid_name(&name) { return Err("app name must start with a letter and contain only letters, digits, '-' or '_' (maximum 64)".into()); }
    if path.exists() {
        if !path.is_dir() || fs::read_dir(&path).map_err(|e| e.to_string())?.next().is_some() {
            return Err(format!("{} is not empty", path.display()));
        }
    }
    fs::create_dir_all(path.join("src")).map_err(|e| e.to_string())?;
    let main = include_str!("../templates/native-app/main.kl").replace("{{name}}", &name);
    let metadata = serde_json::json!({"name": name});
    for (file, text) in [
        ("src/main.kl", main),
        ("src/main.test.kl", include_str!("../templates/native-app/main.test.kl").into()),
        ("keel-app.json", format!("{}\n", serde_json::to_string_pretty(&metadata).unwrap())),
        (".gitignore", format!("/dist/\n/{}\n/{}.exe\n", name, name)),
    ] {
        fs::write(path.join(file), text).map_err(|e| format!("{}: {e}", path.join(file).display()))?;
    }
    println!("Created native Keel app at {}\nRun it with: keel app run {}", path.display(), path.display());
    Ok(())
}

fn project(args: &[String]) -> Result<PathBuf, String> {
    let path = match args {
        [] => PathBuf::from("."),
        [path] if !path.starts_with('-') => PathBuf::from(path),
        _ => return Err("expected at most one app directory".into()),
    };
    if !path.join("keel-app.json").is_file() { return Err(format!("{} is not a native Keel app (no keel-app.json)", path.display())); }
    Ok(path)
}

fn app_name(path: &Path) -> Result<String, String> {
    let metadata = fs::read_to_string(path.join("keel-app.json")).map_err(|e| e.to_string())?;
    let metadata: serde_json::Value = serde_json::from_str(&metadata).map_err(|e| format!("invalid keel-app.json: {e}"))?;
    let name = metadata.get("name").and_then(|v| v.as_str()).filter(|name| valid_name(name)).ok_or("invalid app name in keel-app.json")?;
    Ok(name.to_owned())
}

fn invoke_with_script(command: &str, path: &Path, output: Option<&Path>, script: Option<&Path>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe);
    child.arg(command).arg(path);
    // Where `frontend.window_in` finds the project's assets from any working directory.
    if let Ok(dir) = fs::canonicalize(path) { child.env("KEEL_APP_DIR", dir); }
    if let Some(output) = output { child.arg("-o").arg(output); }
    if let Some(script) = script { child.env("KEEL_UI_SCRIPT", script); }
    let status = child.status().map_err(|e| format!("could not start Keel: {e}"))?;
    if !status.success() { return Err(format!("keel {command} failed ({status})")); }
    Ok(())
}

fn invoke(command: &str, path: &Path, output: Option<&Path>) -> Result<(), String> {
    invoke_with_script(command, path, output, None)
}

fn render(args: &[String]) -> Result<(), String> {
    let (dir, script) = match args {
        [flag, script] if flag == "--script" => (PathBuf::from("."), script),
        [dir, flag, script] if flag == "--script" => (PathBuf::from(dir), script),
        _ => return Err("usage: keel app render [dir] --script <path>".into()),
    };
    let dir = project(&[dir.to_string_lossy().into_owned()])?;
    let script = fs::canonicalize(script).map_err(|e| format!("script: {e}"))?;
    invoke_with_script("run", &dir, None, Some(&script))
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("copy {}: {e}", from.display());
    fs::create_dir(to).map_err(failed)?;
    for entry in fs::read_dir(from).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target).map_err(failed)?;
        }
    }
    Ok(())
}

fn package(path: &Path) -> Result<(), String> {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return Err("native app packaging is currently supported on macOS and Linux".into());
    }
    let name = app_name(path)?;
    let dist = path.join("dist");
    let dest = dist.join(&name);
    if dest.exists() { return Err(format!("{} already exists; move it before packaging", dest.display())); }
    fs::create_dir_all(&dist).map_err(|e| e.to_string())?;
    let temp = dist.join(format!(".{}-{}", name, std::process::id()));
    fs::create_dir(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let result: Result<(), String> = (|| {
        invoke("build", path, Some(&temp.join(&name)))?;
        let library_dir = keel::driver::frontend_library_dir()?;
        let library = if cfg!(target_os = "macos") { "libkeel_frontend.dylib" } else { "libkeel_frontend.so" };
        fs::copy(library_dir.join(library), temp.join(library)).map_err(|e| format!("copy frontend library: {e}"))?;
        // Those of the engine's other libraries that the program was linked with.
        let program = fs::read(temp.join(&name)).map_err(|e| e.to_string())?;
        for (lib, package) in keel::driver::NATIVE_LIBRARIES.iter().skip(1) {
            let file = keel::driver::library_file(lib);
            if program.windows(file.len()).any(|w| w == file.as_bytes()) {
                let from = keel::driver::native_library_dir(lib, package)?.join(&file);
                fs::copy(&from, temp.join(&file)).map_err(|e| format!("copy {file}: {e}"))?;
            }
        }
        if path.join("assets").is_dir() {
            copy_dir(&path.join("assets"), &temp.join("assets"))?;
        }
        fs::rename(&temp, &dest).map_err(|e| format!("publish package: {e}"))?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_dir_all(&temp); }
    result?;
    println!("Packaged {}", dest.display());
    Ok(())
}

/// `--devtools` turns on the in-app panel (F12); `--devtools=PORT` also serves the debugging
/// protocol on 127.0.0.1. The application reads these from its environment.
fn devtools_flags(args: &[String]) -> Result<Vec<String>, String> {
    let mut rest = Vec::new();
    for arg in args {
        if arg == "--devtools" {
            std::env::set_var("KEEL_DEVTOOLS", "1");
        } else if let Some(port) = arg.strip_prefix("--devtools=") {
            port.parse::<u16>().map_err(|_| format!("--devtools needs a port number, not '{port}'"))?;
            std::env::set_var("KEEL_DEVTOOLS", "1");
            std::env::set_var("KEEL_DEVTOOLS_PORT", port);
        } else {
            rest.push(arg.clone());
        }
    }
    Ok(rest)
}

/// Modification times of the project's files: what `dev` rebuilds on.
fn snapshot(dir: &Path, skip: &str, out: &mut std::collections::BTreeMap<PathBuf, std::time::SystemTime>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "dist" || name == skip || name.ends_with('~') {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            snapshot(&entry.path(), skip, out);
        } else if let Ok(modified) = meta.modified() {
            out.insert(entry.path(), modified);
        }
    }
}

/// Run the application, and replace it with a new build whenever its files change. A build that
/// fails leaves the running one alone. Ends when the application's window is closed.
fn dev(path: &Path) -> Result<(), String> {
    let name = app_name(path)?;
    let work = std::env::temp_dir().join(format!("keel-dev-{}-{}", name, std::process::id()));
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let (state, marker) = (work.join("state.json"), work.join("reload"));
    let files = || {
        let mut out = Default::default();
        snapshot(path, &name, &mut out);
        out
    };
    let mut build = 0u32;
    let mut compile = || -> Result<PathBuf, String> {
        build += 1;
        let out = work.join(format!("{name}-{build}{}", std::env::consts::EXE_SUFFIX));
        invoke("build", path, Some(&out))?;
        Ok(out)
    };
    let start = |binary: &Path| {
        Command::new(binary)
            .current_dir(path)
            .env("KEEL_DEV_STATE", &state)
            .env("KEEL_DEV_RELOAD", &marker)
            .spawn()
            .map_err(|e| format!("start {}: {e}", binary.display()))
    };
    let mut seen = files();
    let binary = compile()?;
    let mut child = start(&binary)?;
    eprintln!("dev: watching {} (close the window to stop)", path.display());
    loop {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let _ = fs::remove_dir_all(&work);
            return if status.success() { Ok(()) } else { Err(format!("the application stopped ({status})")) };
        }
        let now = files();
        if now == seen {
            continue;
        }
        seen = now;
        let next = match compile() {
            Ok(next) => next,
            Err(e) => {
                eprintln!("dev: {e}; still running the last good build");
                continue;
            }
        };
        fs::write(&marker, b"").map_err(|e| format!("{}: {e}", marker.display()))?;
        let asked = std::time::Instant::now();
        while child.try_wait().map_err(|e| e.to_string())?.is_none() {
            if asked.elapsed() > std::time::Duration::from_secs(10) {
                // Busy or stuck: replace it anyway, without its state.
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&state);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = fs::remove_file(&marker);
        child = start(&next)?;
        eprintln!("dev: reloaded");
    }
}

pub fn main(args: &[String]) -> ! {
    let Some((command, rest)) = args.split_first() else { eprintln!("{USAGE}"); exit(2) };
    let result = match command.as_str() {
        "new" => create(rest),
        "run" => devtools_flags(rest).and_then(|rest| project(&rest)).and_then(|path| invoke(command, &path, None)),
        "build" | "test" | "check" => project(rest).and_then(|path| invoke(command, &path, None)),
        "package" => project(rest).and_then(|path| package(&path)),
        "render" => render(rest),
        "dev" => devtools_flags(rest).and_then(|rest| project(&rest)).and_then(|path| dev(&path)),
        "help" | "-h" | "--help" => { println!("{USAGE}"); Ok(()) },
        _ => Err(format!("unknown app command '{command}'\n{USAGE}")),
    };
    if let Err(e) = result { die(e); }
    exit(0)
}
