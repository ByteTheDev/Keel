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

use crate::bundle::AppBundle;
use crate::session::Session;
use rendrix_core::Engine;
use rendrix_js::{JsRuntime, Permissions, WindowCommand};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Shortest and longest pause while waiting for something outside the program (I/O, a worker,
/// input). The pause doubles from one to the other while nothing happens.
const MIN_WAIT: Duration = Duration::from_micros(200);
const MAX_WAIT: Duration = Duration::from_millis(10);

/// A command-line program runs for as long as it has work, not against the frame budget.
const UNLIMITED: Duration = Duration::from_secs(100 * 365 * 24 * 3600);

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

        js.set_task_budget(UNLIMITED);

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
        let entry = runner.js.run_module("__eval__.js");
        let (exit_code, errors) = runner.finish(entry, opts.max_idle_ms);
        let eval_ms = eval_t0.elapsed().as_secs_f64() * 1000.0;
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
        let entry = runner.js.run_module(&entry_key);
        let (exit_code, errors) = runner.finish(entry, opts.max_idle_ms);
        let eval_ms = eval_t0.elapsed().as_secs_f64() * 1000.0;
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

    /// Report a failed entry module, run the event loop, and settle on the exit status.
    fn finish(&mut self, entry: Result<(), rendrix_js::JsError>, max_ms: Option<u64>) -> (i32, Vec<String>) {
        if let Err(e) = entry {
            let text = format!("Uncaught {e}");
            self.js.host.borrow_mut().call_console("error", &text);
            return (1, vec![text]);
        }
        drive(&mut self.js, max_ms)
    }

    /// Run a built program (`.rdxapp`) with its document but no window, until it has no more
    /// work. Returns the exit status.
    pub fn run_bundle(bundle: &AppBundle) -> Result<i32, String> {
        let mut session = Session::new_script(bundle)?;
        let code = drive(&mut session.js, None).0;
        session.js.shutdown_workers();
        Ok(code)
    }
}

/// The command-line event loop: timers, microtasks, I/O, servers, workers, standard input and
/// signals, until nothing more can happen, the program exits, or an error goes uncaught (status 1).
pub fn drive(js: &mut JsRuntime, max_ms: Option<u64>) -> (i32, Vec<String>) {
    let started = Instant::now();
    let mut wait = MIN_WAIT;
    loop {
        let tick = js.tick();
        if tick.wants_frame {
            let now = js.now_ms();
            js.run_animation_frame(now);
        }
        js.present_gpu();
        let delivered = !js.poll_workers().is_empty();
        let quit = js.take_window_commands().iter().any(|c| matches!(c, WindowCommand::Quit | WindowCommand::Close));

        // Errors were already printed where they happened.
        let uncaught = js.take_uncaught();
        let errors = js.take_errors();
        if uncaught > 0 || !errors.is_empty() {
            return (1, errors);
        }
        let timed_out = max_ms.is_some_and(|limit| started.elapsed() >= Duration::from_millis(limit));
        if quit || timed_out || STOP_REQUESTED.load(Ordering::Relaxed) || !js.keeps_alive() {
            break;
        }
        if delivered {
            wait = MIN_WAIT;
            continue;
        }

        let tick = js.tick_info();
        let now = js.now_ms();
        let until_timer = tick.next_timer_ms.map(|t| Duration::from_secs_f64((t - now).max(0.0) / 1000.0));
        let pause = if tick.wants_frame {
            Duration::from_millis(16)
        } else if tick.pending_io || js.worker_alive() {
            let pause = until_timer.map_or(wait, |t| t.min(wait));
            wait = (wait * 2).min(MAX_WAIT);
            pause
        } else {
            wait = MIN_WAIT;
            // Capped so that a signal is noticed promptly during a long sleep.
            until_timer.unwrap_or(MAX_WAIT).min(Duration::from_millis(50))
        };
        if !pause.is_zero() {
            std::thread::sleep(pause);
        }
    }
    let code = js.host.borrow().process.exit_code();
    (code, Vec::new())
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
