//! `rendrix-runtime`: standalone TypeScript/JavaScript application runtime and native CLI.
//!
//! ```text
//! rendrix-runtime [run] <script.ts|js | dir | app.rdxapp> [options]
//! rendrix-runtime eval <code> [--ts] [--allow-*] [--json]
//! rendrix-runtime build [dir] [--out app.rdxapp] [--no-cache] [--json]
//! rendrix-runtime compile <file.ts|tsx|js|jsx> [--out file.js] [--sourcemap] [--json]
//! rendrix-runtime pack <dir | app.rdxapp> --out app[.exe] [--runtime path]
//! rendrix-runtime doctor [--json]
//! rendrix-runtime bench [items | graphics]
//! rendrix-runtime soak <dir | app.rdxapp> [--seconds N] [--frame-ms MS] [--size WxH]
//! rendrix-runtime                         (runs the bundle attached to this executable)
//! ```

/// Native-only CLI: on wasm32 the app is driven by `rendrix-web`, not this binary.
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
use rendrix_js::Permissions;
#[cfg(not(target_arch = "wasm32"))]
use rendrix_runtime::{
    bundle::AppBundle,
    headless::Headless,
    script_runner::{is_script_file, ScriptRunOptions, ScriptRunner},
    window,
};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
fn usage() -> ! {
    eprintln!(
        "usage:\n  \
         rendrix-runtime [run] <script.ts|js | dir | app.rdxapp> [--headless] [--screenshot out.png] [--script steps.json] [--size WxH] [--scale S] [--devtools] [--devtools-port P] [--inspect out.json] [--allow-net] [--allow-server] [--allow-read DIR] [--allow-write DIR] [--allow-env] [--allow-process] [--allow-db] [--allow-all] [--no-cache] [--json] [-- script-args...]\n  \
         rendrix-runtime eval <code> [--ts] [--allow-*] [--json]\n  \
         rendrix-runtime build [dir] [--out app.rdxapp] [--no-cache] [--json]\n  \
         rendrix-runtime compile <file.ts|tsx|js|jsx> [--out file.js] [--sourcemap] [--json]\n  \
         rendrix-runtime doctor [--json]\n  \
         rendrix-runtime bench [items | graphics]\n  \
         rendrix-runtime soak <dir | app.rdxapp> [--seconds N] [--frame-ms MS] [--size WxH]\n  \
         rendrix-runtime pack <dir | app.rdxapp> --out app[.exe] [--runtime path]\n  \
         rendrix-runtime            (run the bundle attached to this executable)"
    );
    std::process::exit(2);
}

#[cfg(not(target_arch = "wasm32"))]
struct Args {
    cmd: String,
    path: Option<PathBuf>,
    eval_code: Option<String>,
    eval_ts: bool,
    headless: bool,
    screenshot: Option<PathBuf>,
    pdf: Option<PathBuf>,
    frame_dir: Option<PathBuf>,
    frames: usize,
    frame_ms: u64,
    seconds: u64,
    script: Option<PathBuf>,
    inspect: Option<PathBuf>,
    devtools: bool,
    devtools_port: Option<u16>,
    size: Option<(u32, u32)>,
    scale: f32,
    out: Option<PathBuf>,
    runtime: Option<PathBuf>,
    sourcemap: bool,
    no_cache: bool,
    json: bool,
    permissions: Permissions,
    script_args: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
fn parse() -> Args {
    let mut it = std::env::args().skip(1).peekable();
    let mut a = Args {
        cmd: "run".into(),
        path: None,
        eval_code: None,
        eval_ts: false,
        headless: false,
        screenshot: None,
        pdf: None,
        frame_dir: None,
        frames: 60,
        frame_ms: 50,
        seconds: 60,
        script: None,
        inspect: None,
        devtools: false,
        devtools_port: None,
        size: None,
        scale: 1.0,
        out: None,
        runtime: None,
        sourcemap: false,
        no_cache: false,
        json: false,
        permissions: Permissions::default(),
        script_args: Vec::new(),
    };
    if let Some(first) = it.peek() {
        if matches!(
            first.as_str(),
            "run" | "eval" | "build" | "compile" | "pack" | "doctor" | "bench" | "soak" | "version"
        ) {
            a.cmd = it.next().unwrap();
        }
    }
    while let Some(arg) = it.next() {
        if arg == "--" {
            a.script_args.extend(it);
            break;
        }
        match arg.as_str() {
            "--headless" => a.headless = true,
            "--ts" => a.eval_ts = true,
            "--sourcemap" => a.sourcemap = true,
            "--no-cache" => a.no_cache = true,
            "--json" => a.json = true,
            "--allow-net" => a.permissions.network = true,
            "--allow-server" => a.permissions.network_server = true,
            "--allow-env" => {
                a.permissions.env_read = vec!["*".into()];
                a.permissions.env_write = vec!["*".into()];
            }
            "--allow-process" => a.permissions.process = true,
            "--allow-db" => a.permissions.db = true,
            "--allow-all" => {
                let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                a.permissions = Permissions::allow_all();
                a.permissions.fs_write.push(cwd);
                a.permissions.env_write = vec!["*".into()];
            }
            "--allow-read" => {
                let p = it.next().unwrap_or_else(|| usage());
                a.permissions.fs_read.push(PathBuf::from(p));
            }
            other if other.starts_with("--allow-read=") => {
                let p = other.trim_start_matches("--allow-read=");
                a.permissions.fs_read.push(PathBuf::from(p));
            }
            "--allow-write" => {
                let p = it.next().unwrap_or_else(|| usage());
                a.permissions.fs_write.push(PathBuf::from(p));
            }
            other if other.starts_with("--allow-write=") => {
                let p = other.trim_start_matches("--allow-write=");
                a.permissions.fs_write.push(PathBuf::from(p));
            }
            "--screenshot" => a.screenshot = it.next().map(PathBuf::from),
            "--pdf" => a.pdf = it.next().map(PathBuf::from),
            "--frame-dir" => a.frame_dir = it.next().map(PathBuf::from),
            "--frames" => a.frames = it.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()),
            "--seconds" => a.seconds = it.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()),
            "--frame-ms" => a.frame_ms = it.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()),
            "--script" => a.script = it.next().map(PathBuf::from),
            "--inspect" => a.inspect = it.next().map(PathBuf::from),
            "--devtools" => a.devtools = true,
            "--devtools-port" => {
                a.devtools_port = Some(it.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()));
            }
            other if other.starts_with("--devtools-port=") => {
                let v = other.trim_start_matches("--devtools-port=");
                a.devtools_port = Some(v.parse().unwrap_or_else(|_| usage()));
            }
            "--out" | "-o" => a.out = it.next().map(PathBuf::from),
            "--runtime" => a.runtime = it.next().map(PathBuf::from),
            "--scale" => a.scale = it.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()),
            "--size" => {
                let s = it.next().unwrap_or_else(|| usage());
                let (w, h) = s.split_once('x').unwrap_or_else(|| usage());
                a.size = Some((w.parse().unwrap_or_else(|_| usage()), h.parse().unwrap_or_else(|_| usage())));
            }
            "-v" | "--version" => {
                a.cmd = "version".into();
            }
            "-h" | "--help" => usage(),
            other if other.starts_with("--") => usage(),
            other => {
                if a.cmd == "eval" && a.eval_code.is_none() {
                    a.eval_code = Some(other.to_string());
                } else if a.path.is_none() {
                    a.path = Some(PathBuf::from(other));
                } else {
                    a.script_args.push(other.to_string());
                }
            }
        }
    }
    a
}

#[cfg(not(target_arch = "wasm32"))]
pub fn main() {
    let args = parse();
    match real_main(args) {
        Ok(code) => {
            if code != 0 {
                std::process::exit(code);
            }
        }
        Err(e) => {
            eprintln!("rendrix-runtime: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn doctor(json_out: bool) -> Result<i32, String> {
    let backends = rendrix_gfx::context::default_backends();
    let compiler_enabled = cfg!(feature = "compiler");
    let wasm_enabled = cfg!(feature = "wasm");
    let gpu = rendrix_gfx::GpuContext::headless();

    if json_out {
        let gpu_json = match &gpu {
            Ok(ctx) => {
                let info = ctx.adapter.get_info();
                serde_json::json!({
                    "available": true,
                    "adapter": ctx.adapter_name(),
                    "backend": format!("{:?}", info.backend),
                    "deviceType": format!("{:?}", info.device_type),
                    "driver": info.driver,
                    "driverInfo": info.driver_info,
                })
            }
            Err(e) => serde_json::json!({ "available": false, "error": e }),
        };
        let payload = serde_json::json!({
            "runtime": format!("rendrix-runtime {}", env!("CARGO_PKG_VERSION")),
            "version": env!("CARGO_PKG_VERSION"),
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "jsEngine": "QuickJS (ES modules, top-level await, promises)",
            "nativeCompiler": if compiler_enabled { "Oxc (TS/TSX/JS/JSX + CJS interop + content-addressed cache)" } else { "disabled" },
            "webAssembly": if wasm_enabled { "wasmi (native WebAssembly)" } else { "disabled" },
            "nodeBuiltins": true,
            "modularHeadless": true,
            "enabledBackends": format!("{backends:?}"),
            "gpu": gpu_json,
        });
        println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        return Ok(0);
    }

    println!("Runtime: rendrix-runtime {}", env!("CARGO_PKG_VERSION"));
    println!("Platform: {}-{}", std::env::consts::OS, std::env::consts::ARCH);
    println!("JavaScript engine: QuickJS (ES modules, async/await, promises)");
    println!(
        "Native TypeScript compiler: {}",
        if compiler_enabled { "Oxc (TS/TSX/JS/JSX, CJS interop, persistent cache)" } else { "disabled" }
    );
    println!(
        "WebAssembly runtime: {}",
        if wasm_enabled { "wasmi (native WebAssembly)" } else { "disabled" }
    );
    println!("Enabled backends: {backends:?}");
    match gpu {
        Ok(ctx) => {
            let info = ctx.adapter.get_info();
            println!("Native WebGPU API: available (navigator.gpu over {:?})", info.backend);
            println!("GPU adapter: {}", ctx.adapter_name());
            println!("Graphics backend: {:?}", info.backend);
            println!("GPU device type: {:?}", info.device_type);
            let driver = match (info.driver.is_empty(), info.driver_info.is_empty()) {
                (true, true) => String::new(),
                (false, true) => info.driver.clone(),
                (true, false) => info.driver_info.clone(),
                (false, false) => format!("{} ({})", info.driver, info.driver_info),
            };
            if !driver.is_empty() {
                println!("GPU driver: {driver}");
            }
            Ok(0)
        }
        Err(e) => {
            println!("Native WebGPU API: unavailable (no GPU adapter)");
            println!("GPU adapter: no suitable adapter found ({e})");
            Err("no GPU adapter".into())
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn real_main(args: Args) -> Result<i32, String> {
    if args.cmd == "version" {
        println!("rendrix-runtime {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    if args.cmd == "doctor" {
        return doctor(args.json);
    }
    if args.cmd == "eval" {
        let code = args.eval_code.ok_or("eval requires a code string")?;
        let opts = ScriptRunOptions {
            permissions: args.permissions,
            argv: std::iter::once("rendrix".to_string())
                .chain(args.script_args)
                .collect(),
            use_cache: !args.no_cache,
            ..ScriptRunOptions::default()
        };
        let report = ScriptRunner::eval_snippet(&code, args.eval_ts, &opts)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        } else {
            for err in &report.errors {
                eprintln!("{err}");
            }
        }
        return Ok(if !report.errors.is_empty() && report.exit_code == 0 {
            1
        } else {
            report.exit_code
        });
    }
    #[cfg(feature = "compiler")]
    if args.cmd == "compile" {
        let file = args.path.ok_or("compile requires an input file path")?;
        let source = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let filename = file.to_string_lossy().into_owned();
        let compiled = rendrix_compile::compile_source(&filename, &source, "rendrix")?;
        if let Some(out_path) = &args.out {
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            std::fs::write(out_path, &compiled.js).map_err(|e| e.to_string())?;
            if args.sourcemap {
                if let Some(map) = &compiled.source_map {
                    let map_path = PathBuf::from(format!("{}.map", out_path.display()));
                    std::fs::write(&map_path, serde_json::to_string(map).unwrap())
                        .map_err(|e| e.to_string())?;
                }
            }
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "input": filename,
                        "output": out_path.display().to_string(),
                        "bytes": compiled.js.len(),
                        "isCommonJs": compiled.is_commonjs,
                        "hasSourceMap": compiled.source_map.is_some(),
                    }))
                    .unwrap()
                );
            }
        } else if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "input": filename,
                    "js": compiled.js,
                    "sourceMap": if args.sourcemap { compiled.source_map } else { None },
                    "isCommonJs": compiled.is_commonjs,
                }))
                .unwrap()
            );
        } else {
            print!("{}", compiled.js);
        }
        return Ok(0);
    }
    #[cfg(feature = "compiler")]
    if args.cmd == "build" {
        let dir = args.path.unwrap_or_else(|| PathBuf::from("."));
        let opts = rendrix_compile::BuildOptions {
            use_cache: !args.no_cache,
            ..rendrix_compile::BuildOptions::default()
        };
        let report = rendrix_compile::build_project(&dir, &opts)?;
        let out_path = args.out.unwrap_or_else(|| {
            dir.join("dist").join(format!("{}.rdxapp", report.bundle.name))
        });
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json_bytes = serde_json::to_vec(&report.bundle).map_err(|e| e.to_string())?;
        std::fs::write(&out_path, &json_bytes).map_err(|e| e.to_string())?;
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "name": report.bundle.name,
                    "output": out_path.display().to_string(),
                    "bundleBytes": json_bytes.len(),
                    "modules": report.bundle.modules.len(),
                    "assets": report.bundle.assets.len(),
                    "compiledFiles": report.compiled_files,
                    "cacheHits": report.cache_stats.memory_hits + report.cache_stats.disk_hits,
                    "cacheMisses": report.cache_stats.misses,
                    "warnings": report.warnings,
                    "elapsedMs": report.elapsed_ms,
                }))
                .unwrap()
            );
        } else {
            for w in &report.warnings {
                eprintln!("warning: {w}");
            }
            println!(
                "built {} ({} modules, {} assets, {:.1} KB) in {:.2} ms [cache: {} hits, {} misses] -> {}",
                report.bundle.name,
                report.bundle.modules.len(),
                report.bundle.assets.len(),
                json_bytes.len() as f64 / 1024.0,
                report.elapsed_ms,
                report.cache_stats.memory_hits + report.cache_stats.disk_hits,
                report.cache_stats.misses,
                out_path.display()
            );
        }
        return Ok(0);
    }
    if args.cmd == "bench" {
        if args.path.as_ref().is_some_and(|p| p.to_str() == Some("graphics")) {
            rendrix_runtime::bench_graphics::run(std::env::var("RENDRIX_BENCH").ok().as_deref())?;
            return Ok(0);
        }
        let items = args.path.as_ref().and_then(|p| p.to_str()).and_then(|s| s.parse().ok()).unwrap_or(1000);
        rendrix_runtime::bench::run(items, 30)?;
        return Ok(0);
    }

    // Standalone script execution mode: `rendrix-runtime run script.ts` (zero GPU/window/DOM/fontDB init!)
    if args.cmd == "run" {
        if let Some(p) = &args.path {
            if is_script_file(p) {
                let mut argv = vec!["rendrix".to_string(), p.to_string_lossy().into_owned()];
                argv.extend(args.script_args);
                let opts = ScriptRunOptions {
                    permissions: args.permissions,
                    argv,
                    use_cache: !args.no_cache,
                    ..ScriptRunOptions::default()
                };
                let report = ScriptRunner::run_file(p, &opts)?;
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                } else {
                    for err in &report.errors {
                        eprintln!("{err}");
                    }
                }
                return Ok(if !report.errors.is_empty() && report.exit_code == 0 {
                    1
                } else {
                    report.exit_code
                });
            }
        }
    }

    let bundle = AppBundle::load(args.path.as_deref())?;
    if args.cmd == "soak" {
        let mut h = Headless::new(&bundle, args.size.unwrap_or((bundle.width, bundle.height)), args.scale)?;
        eprintln!("[rendrix] soak on {}", h.adapter);
        h.settle(Duration::from_secs(2));
        let started = std::time::Instant::now();
        let span = Duration::from_secs(args.seconds.max(1));
        let cadence = Duration::from_millis(args.frame_ms.max(1));
        let mut frames: u64 = 0;
        let mut next_report = Duration::from_secs(60);
        while started.elapsed() < span {
            let _ = h.session.frame();
            let _ = h.render_timed();
            frames += 1;
            let elapsed = started.elapsed();
            if elapsed >= next_report {
                let stats = h.session.engine.borrow().stats.clone();
                println!(
                    "[soak] {:>6.0}s frames {} ({:.1} fps) engine restyles {} layouts {} shapes {}",
                    elapsed.as_secs_f64(),
                    frames,
                    frames as f64 / elapsed.as_secs_f64(),
                    stats.restyles,
                    stats.layouts,
                    stats.shape_count
                );
                next_report += Duration::from_secs(60);
            }
            std::thread::sleep(cadence);
        }
        let elapsed = started.elapsed();
        println!("[soak] done: {} frames in {:.1}s ({:.1} fps)", frames, elapsed.as_secs_f64(), frames as f64 / elapsed.as_secs_f64());
        return Ok(0);
    }
    if args.cmd == "pack" {
        let out = args.out.ok_or("pack needs --out <file>")?;
        let runtime = match args.runtime {
            Some(r) => r,
            None => std::env::current_exe().map_err(|e| e.to_string())?,
        };
        bundle.pack(&runtime, &out)?;
        println!("packed '{}' -> {}", bundle.name, out.display());
        return Ok(0);
    }
    if args.headless || args.screenshot.is_some() || args.pdf.is_some() || args.frame_dir.is_some() || args.script.is_some() || args.inspect.is_some() {
        let size = args.size.unwrap_or((bundle.width, bundle.height));
        let mut h = Headless::new(&bundle, size, args.scale)?;
        eprintln!("[rendrix] headless on {}", h.adapter);
        h.settle(Duration::from_secs(2));
        if args.devtools {
            h.enable_devtools()?;
            h.settle(Duration::from_millis(400));
            eprintln!("[devtools] overlay open");
        }
        #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
        if let Some(port) = args.devtools_port {
            let bound = h.enable_devtools_server(port)?;
            eprintln!("[devtools] listening on http://127.0.0.1:{bound} (ws://127.0.0.1:{bound}/devtools/page/1)");
        }
        if let Some(path) = &args.inspect {
            let snap = rendrix_runtime::inspector::snapshot(&h.session);
            std::fs::write(path, serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            println!("[inspect] {}", path.display());
        }
        if let Some(script) = &args.script {
            let text = std::fs::read_to_string(script).map_err(|e| format!("{}: {e}", script.display()))?;
            let steps: Vec<serde_json::Value> = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", script.display()))?;
            let dir = args.screenshot.as_deref().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
            let n = h.run_steps(&steps, &dir)?;
            eprintln!("[rendrix] ran {n} scripted steps");
        }
        if let Some(path) = &args.screenshot {
            h.settle(Duration::from_secs(1));
            h.screenshot().save_png(path)?;
            println!("[screenshot] {}", path.display());
        }
        if let Some(path) = &args.pdf {
            h.settle(Duration::from_secs(1));
            h.screenshot().save_pdf(path)?;
            println!("[pdf] {}", path.display());
        }
        if let Some(dir) = &args.frame_dir {
            let paths = h.save_frames(dir, args.frames, args.frame_ms)?;
            println!("[frames] {} frames → {}", paths.len(), dir.display());
        }
        #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
        if args.devtools_port.is_some()
            && args.screenshot.is_none()
            && args.pdf.is_none()
            && args.frame_dir.is_none()
            && args.script.is_none()
        {
            h.serve_devtools();
        }
        return Ok(0);
    }
    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    {
        window::run_with_devtools_port(bundle, args.devtools, args.devtools_port)?;
        Ok(0)
    }
    #[cfg(any(target_os = "android", target_os = "ios", target_arch = "wasm32"))]
    {
        window::run(bundle, args.devtools)?;
        Ok(0)
    }
}
