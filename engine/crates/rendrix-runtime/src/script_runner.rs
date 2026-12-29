//! Standalone headless script & backend service runner.
//!
//! Initializes ONLY the JavaScript execution + Web/Native/Node/Wasm subsystems:
//! - NO GPU adapter or wgpu device
//! - NO winit windowing or event loop
//! - NO font database scan or background `rendrix-fontdb` thread
//! - NO audio device or video decoder
//! - NO DOM/CSS/layout prelude overhead
//!
//! Suitable for CLI scripts, build tooling, backend HTTP/TCP/UDP/WebSocket services,
//! and embedded headless workloads.

use rendrix_core::Engine;
use rendrix_js::{JsRuntime, Permissions, Val};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct ScriptRunOptions {
    pub permissions: Permissions,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub use_cache: bool,
    pub max_idle_ms: Option<u64>,
}

impl Default for ScriptRunOptions {
    fn default() -> Self {
        Self {
            permissions: Permissions::default(),
            argv: vec!["rendrix".to_string()],
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            use_cache: true,
            max_idle_ms: None,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScriptRunReport {
    pub exit_code: i32,
    pub errors: Vec<String>,
    pub compile_ms: f64,
    pub eval_ms: f64,
    pub total_ms: f64,
    pub js_memory_bytes: usize,
    pub initialized_subsystems: Vec<&'static str>,
    pub skipped_subsystems: Vec<&'static str>,
}

/// Request graceful shutdown of any running [`ScriptRunner`] event loop.
pub fn request_shutdown() {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

/// Reset the global shutdown flag (useful in tests).
pub fn clear_shutdown() {
    STOP_REQUESTED.store(false, Ordering::SeqCst);
}

/// Standalone headless script runner.
pub struct ScriptRunner {
    pub js: JsRuntime,
    pub engine: Rc<RefCell<Engine>>,
}

impl ScriptRunner {
    /// Construct a modular headless runtime that skips graphics, windowing, audio,
    /// font database loading, and DOM/layout preludes.
    pub fn new(app_name: &str, opts: &ScriptRunOptions) -> Result<Self, String> {
        let engine = Rc::new(RefCell::new(Engine::headless_script()));
        let mut js = JsRuntime::headless_script(engine.clone(), app_name, opts.permissions.clone())
            .map_err(|e| e.to_string())?;

        // Inject `process.argv` and `process.cwd()` before user modules run.
        let argv_json = serde_json::to_string(&opts.argv).unwrap_or_else(|_| "[]".into());
        let cwd_json =
            serde_json::to_string(&opts.cwd.to_string_lossy()).unwrap_or_else(|_| "\".\"".into());
        let boot = format!(
            "globalThis.__rendrix_argv = {argv_json};\n\
             globalThis.__rendrix_cwd = {cwd_json};\n\
             if (globalThis.process) {{ globalThis.process.argv = [...globalThis.__rendrix_argv]; }}\n"
        );
        js.run_script("rendrix:script-boot", &boot)
            .map_err(|e| e.to_string())?;

        Ok(Self { js, engine })
    }

    /// Execute an inline TypeScript or JavaScript snippet and drain the event loop until idle.
    pub fn eval_snippet(
        code: &str,
        is_typescript: bool,
        opts: &ScriptRunOptions,
    ) -> Result<ScriptRunReport, String> {
        let total_t0 = Instant::now();
        let compile_t0 = Instant::now();
        let js_source = if is_typescript {
            #[cfg(feature = "compiler")]
            {
                rendrix_compile::compile_source("eval.ts", code, "rendrix")?.js
            }
            #[cfg(not(feature = "compiler"))]
            {
                return Err("TypeScript compilation is disabled in this build (enable the `compiler` feature)".into());
            }
        } else {
            code.to_string()
        };
        let compile_ms = compile_t0.elapsed().as_secs_f64() * 1000.0;

        let mut runner = Self::new("rendrix-eval", opts)?;
        runner.js.add_module("__eval__.js", js_source);

        let eval_t0 = Instant::now();
        runner
            .js
            .run_module("__eval__.js")
            .map_err(|e| e.to_string())?;
        let exit_code = runner.drive_until_idle(opts.max_idle_ms);
        let eval_ms = eval_t0.elapsed().as_secs_f64() * 1000.0;
        let errors = runner.js.take_errors();
        let js_memory_bytes = runner.js.memory_usage();

        Ok(ScriptRunReport {
            exit_code,
            errors,
            compile_ms,
            eval_ms,
            total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            js_memory_bytes,
            initialized_subsystems: initialized_subsystems(),
            skipped_subsystems: skipped_subsystems(),
        })
    }

    /// Compile and execute a standalone `.ts`/`.tsx`/`.js`/`.jsx`/`.mjs`/`.cjs` script file
    /// and all of its local + `node_modules` dependencies without initializing graphics or Node.js.
    pub fn run_file(path: &Path, opts: &ScriptRunOptions) -> Result<ScriptRunReport, String> {
        let total_t0 = Instant::now();
        let compile_t0 = Instant::now();
        let (entry_key, modules, source_maps) = compile_script_graph(path, opts.use_cache)?;
        let compile_ms = compile_t0.elapsed().as_secs_f64() * 1000.0;

        let app_name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "script".to_string());
        let mut runner = Self::new(&app_name, opts)?;
        for (k, v) in &modules {
            runner.js.add_module(k, v.clone());
        }
        for (k, map) in &source_maps {
            runner.js.add_source_map(k, &map.to_string());
        }
        runner
            .js
            .set_worker_modules(modules.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        runner.js.set_worker_network(opts.permissions.network);

        let eval_t0 = Instant::now();
        runner
            .js
            .run_module(&entry_key)
            .map_err(|e| e.to_string())?;
        let exit_code = runner.drive_until_idle(opts.max_idle_ms);
        let eval_ms = eval_t0.elapsed().as_secs_f64() * 1000.0;
        let errors = runner.js.take_errors();
        let js_memory_bytes = runner.js.memory_usage();

        Ok(ScriptRunReport {
            exit_code,
            errors,
            compile_ms,
            eval_ms,
            total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            js_memory_bytes,
            initialized_subsystems: initialized_subsystems(),
            skipped_subsystems: skipped_subsystems(),
        })
    }

    /// Pump timers, microtasks, async I/O, servers, and workers until no pending work remains,
    /// `process.exit()` / `rendrix.quit()` is invoked, or shutdown is requested.
    pub fn drive_until_idle(&mut self, max_ms: Option<u64>) -> i32 {
        let started = Instant::now();
        loop {
            if STOP_REQUESTED.load(Ordering::Relaxed) {
                break;
            }
            if let Some(limit) = max_ms {
                if started.elapsed() >= Duration::from_millis(limit) {
                    break;
                }
            }
            let tick = self.js.tick();
            let _ = self.js.poll_workers();

            if self.js.host.borrow().quit_requested {
                break;
            }

            let workers_active = self.js.worker_pending() || self.js.worker_alive();
            let has_pending_io = tick.pending_io || workers_active;

            if !has_pending_io && tick.next_timer_ms.is_none() {
                break;
            }

            // Sleep efficiently until the next timer deadline (capped when async IO is active).
            let now_ms = self.js.host.borrow().now_ms();
            let wait_ms = match (tick.next_timer_ms, has_pending_io) {
                (Some(next), true) => (next - now_ms).clamp(1.0, 5.0),
                (Some(next), false) => (next - now_ms).clamp(1.0, 50.0),
                (None, true) => 2.0,
                (None, false) => 0.0,
            };
            if wait_ms > 0.0 {
                std::thread::sleep(Duration::from_micros((wait_ms * 1000.0) as u64));
            }
        }

        // Read `globalThis.__rendrix_exitCode` or `process.exitCode` if set via `process.exit(code)`.
        match self
            .js
            .eval("Number(globalThis.__rendrix_exitCode || (globalThis.process && globalThis.process.exitCode) || 0)")
        {
            Ok(Val::Num(n)) => n as i32,
            _ => 0,
        }
    }
}

impl Drop for ScriptRunner {
    fn drop(&mut self) {
        self.js.shutdown_workers();
    }
}

fn compile_script_graph(
    path: &Path,
    use_cache: bool,
) -> Result<(String, BTreeMap<String, String>, BTreeMap<String, serde_json::Value>), String> {
    #[cfg(feature = "compiler")]
    {
        let opts = rendrix_compile::BuildOptions {
            use_cache,
            ..rendrix_compile::BuildOptions::default()
        };
        let report = rendrix_compile::build_script(path, &opts)?;
        Ok((report.entry_key, report.modules, report.source_maps))
    }
    #[cfg(not(feature = "compiler"))]
    {
        let _ = use_cache;
        let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "script.js".to_string());
        let mut modules = BTreeMap::new();
        modules.insert(name.clone(), src);
        Ok((name, modules, BTreeMap::new()))
    }
}

fn initialized_subsystems() -> Vec<&'static str> {
    vec![
        "quickjs",
        "web_apis",
        "node_builtins",
        "permissions",
        "timers",
        "networking_lazy",
        "filesystem_lazy",
        "storage_lazy",
    ]
}

fn skipped_subsystems() -> Vec<&'static str> {
    vec![
        "gpu_wgpu",
        "window_winit",
        "dom_prelude",
        "css_layout",
        "font_database",
        "audio_device",
        "video_decoder",
        "intl_cldr",
    ]
}

/// Returns `true` if `path` looks like a standalone JS/TS script file rather than a `.rdxapp`
/// bundle, directory, or packaged executable.
pub fn is_script_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs")
    )
}
