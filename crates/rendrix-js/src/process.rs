//! What a program expects of its process: arguments, standard streams, the exit code and signals.
//!
//! These need no permission, as in other runtimes: they are what the person who started the
//! program handed to it. Environment variables stay behind `permissions.env_read`.
//!
//! The command line is process-wide ([`configure`]), so every window of an application sees the
//! same arguments. Streams and signals are per host and are only opened when script asks.

use crate::engine_trait::Val;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::OnceLock;

static EXIT_CODE: AtomicI32 = AtomicI32::new(0);
static CONFIG: OnceLock<Config> = OnceLock::new();

/// How the launching binary set this process up.
#[derive(Debug, Default, Clone)]
pub struct Config {
    /// Arguments after `--`.
    pub args: Vec<String>,
    /// A command-line script: `console` writes plain lines, and a WebGPU adapter is created the
    /// first time script asks for one instead of at startup.
    pub script: bool,
    /// `rendrix.exit()` ends the process. Embedders and tests leave this off and see a quit
    /// request instead.
    pub exit_process: bool,
}

/// Set once by the runtime binary, before the first session.
pub fn configure(config: Config) {
    let _ = CONFIG.set(config);
}

fn config() -> &'static Config {
    static DEFAULT: Config = Config { args: Vec::new(), script: false, exit_process: false };
    CONFIG.get().unwrap_or(&DEFAULT)
}

pub(crate) fn is_script() -> bool {
    config().script
}

/// The status the process should end with: `rendrix.exit(code)` or `rendrix.exitCode`.
pub fn exit_code() -> i32 {
    EXIT_CODE.load(Ordering::Relaxed)
}

/// Something that happened outside the program.
pub(crate) enum Event {
    /// A chunk of standard input; `None` at its end.
    Stdin(Option<Vec<u8>>),
    Signal(&'static str),
}

/// Write a whole line or chunk. A reader that went away (`| head`) ends the program quietly.
pub(crate) fn write(error: bool, bytes: &[u8], newline: bool) {
    use std::io::Write;
    let put = |w: &mut dyn Write| -> std::io::Result<()> {
        w.write_all(bytes)?;
        if newline {
            w.write_all(b"\n")?;
        }
        w.flush()
    };
    let result = if error { put(&mut std::io::stderr().lock()) } else { put(&mut std::io::stdout().lock()) };
    if let Err(e) = result {
        if e.kind() == std::io::ErrorKind::BrokenPipe && config().exit_process {
            std::process::exit(exit_code());
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
mod signals {
    use super::*;
    use std::sync::Arc;

    #[cfg(unix)]
    pub const SUPPORTED: &[(&str, i32)] = &[("SIGINT", signal_hook::consts::SIGINT), ("SIGTERM", signal_hook::consts::SIGTERM), ("SIGHUP", signal_hook::consts::SIGHUP)];
    #[cfg(not(unix))]
    pub const SUPPORTED: &[(&str, i32)] = &[("SIGINT", signal_hook::consts::SIGINT), ("SIGTERM", signal_hook::consts::SIGTERM)];

    /// One registration per signal for the whole process.
    fn flag(index: usize) -> Result<&'static Arc<AtomicBool>, String> {
        static FLAGS: [OnceLock<Arc<AtomicBool>>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
        if let Some(f) = FLAGS[index].get() {
            return Ok(f);
        }
        let f = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(SUPPORTED[index].1, f.clone()).map_err(|e| format!("cannot listen for {}: {e}", SUPPORTED[index].0))?;
        Ok(FLAGS[index].get_or_init(|| f))
    }

    #[derive(Default)]
    pub struct Signals {
        /// Indexes into [`SUPPORTED`]; `true` while script has a handler.
        registered: Vec<(usize, bool)>,
    }

    impl Signals {
        pub fn listen(&mut self, name: &str, on: bool) -> Result<(), String> {
            let index = SUPPORTED.iter().position(|(n, _)| *n == name).ok_or_else(|| {
                format!("TypeError: unsupported signal '{name}' (this platform has {})", SUPPORTED.iter().map(|s| s.0).collect::<Vec<_>>().join(", "))
            })?;
            match self.registered.iter_mut().find(|(i, _)| *i == index) {
                Some(entry) => entry.1 = on,
                None if on => {
                    flag(index)?;
                    self.registered.push((index, true));
                }
                None => {}
            }
            Ok(())
        }

        pub fn active(&self) -> bool {
            !self.registered.is_empty()
        }

        /// Signals that arrived. One whose handler was removed gets the default behaviour back.
        pub fn take(&mut self) -> Vec<&'static str> {
            let mut out = Vec::new();
            for &(index, listening) in &self.registered {
                if !flag(index).is_ok_and(|f| f.swap(false, Ordering::Relaxed)) {
                    continue;
                }
                if listening {
                    out.push(SUPPORTED[index].0);
                } else {
                    let _ = signal_hook::low_level::emulate_default_handler(SUPPORTED[index].1);
                }
            }
            out
        }
    }
}

#[cfg(any(target_os = "android", target_os = "ios", target_arch = "wasm32"))]
mod signals {
    #[derive(Default)]
    pub struct Signals;
    impl Signals {
        pub fn listen(&mut self, _name: &str, _on: bool) -> Result<(), String> {
            Err("signals are not available on this platform".into())
        }
        pub fn active(&self) -> bool {
            false
        }
        pub fn take(&mut self) -> Vec<&'static str> {
            Vec::new()
        }
    }
}

/// Asks the reader thread for the next chunk, and receives it (`None` at end of input).
#[cfg(not(target_arch = "wasm32"))]
type StdinReader = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<Option<Vec<u8>>>);

#[derive(Default)]
pub struct ProcessState {
    signals: signals::Signals,
    /// The reader thread, started by the first read so that an application that never reads
    /// leaves standard input alone.
    #[cfg(not(target_arch = "wasm32"))]
    stdin: Option<StdinReader>,
    stdin_pending: bool,
    /// Errors nothing caught (`reportError`, unhandled rejections) since the last look.
    uncaught: u32,
    /// What this runtime's program chose; [`exit_code`] is the same for the whole process.
    exit_code: i32,
}

impl ProcessState {
    /// A read of standard input is outstanding.
    pub fn reading(&self) -> bool {
        self.stdin_pending
    }

    /// Script registered a signal handler at some point, so signals must be looked for.
    pub fn watching_signals(&self) -> bool {
        self.signals.active()
    }

    /// How many errors went uncaught since the last call.
    pub fn take_uncaught(&mut self) -> u32 {
        std::mem::take(&mut self.uncaught)
    }

    /// The status this runtime's program asked for.
    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }

    fn set_exit_code(&mut self, code: i32) {
        self.exit_code = code;
        EXIT_CODE.store(code, Ordering::Relaxed);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_stdin(&mut self) -> Result<(), String> {
        if self.stdin_pending {
            return Ok(());
        }
        if self.stdin.is_none() {
            let (ask, asked) = std::sync::mpsc::channel::<()>();
            let (give, given) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("rendrix-stdin".into())
                .spawn(move || {
                    use std::io::Read;
                    let mut input = std::io::stdin().lock();
                    let mut buffer = vec![0; 64 * 1024];
                    while asked.recv().is_ok() {
                        let chunk = loop {
                            match input.read(&mut buffer) {
                                Ok(0) => break None,
                                Ok(n) => break Some(buffer[..n].to_vec()),
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                                Err(_) => break None,
                            }
                        };
                        if give.send(chunk).is_err() {
                            break;
                        }
                    }
                })
                .map_err(|e| format!("cannot read standard input: {e}"))?;
            self.stdin = Some((ask, given));
        }
        if let Some((ask, _)) = &self.stdin {
            ask.send(()).map_err(|_| "standard input is closed".to_string())?;
            self.stdin_pending = true;
        }
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    fn read_stdin(&mut self) -> Result<(), String> {
        Err("standard input is not available in a browser".into())
    }

    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        let mut out: Vec<Event> = self.signals.take().into_iter().map(Event::Signal).collect();
        #[cfg(not(target_arch = "wasm32"))]
        if self.stdin_pending {
            if let Some((_, given)) = &self.stdin {
                if let Ok(chunk) = given.try_recv() {
                    self.stdin_pending = false;
                    out.push(Event::Stdin(chunk));
                }
            }
        }
        out
    }

    /// Route a `proc_*` op.
    pub(crate) fn op(&mut self, op: &str, args: &[Val]) -> Result<Val, String> {
        let num = |i: usize| args.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0);
        let text = |i: usize| args.get(i).and_then(|v| v.as_str()).unwrap_or_default();
        Ok(match op {
            "proc_args" => Val::List(config().args.iter().cloned().map(Val::Str).collect()),
            "proc_write" => {
                let error = num(0) == 2.0;
                match args.get(1) {
                    Some(Val::Bytes(b)) => write(error, b, false),
                    _ => write(error, text(1).as_bytes(), false),
                }
                Val::Undefined
            }
            "proc_tty" => {
                use std::io::IsTerminal;
                Val::Bool(match num(0) as i32 {
                    0 => std::io::stdin().is_terminal(),
                    1 => std::io::stdout().is_terminal(),
                    _ => std::io::stderr().is_terminal(),
                })
            }
            "proc_stdin_read" => {
                self.read_stdin()?;
                Val::Undefined
            }
            "proc_signal" => {
                self.signals.listen(text(0), args.get(1) == Some(&Val::Bool(true)))?;
                Val::Undefined
            }
            "proc_set_exit_code" => {
                self.set_exit_code(num(0) as i32);
                Val::Undefined
            }
            "proc_exit_code" => Val::Num(self.exit_code as f64),
            "proc_cwd" => Val::Str(std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into())),
            "proc_uncaught" => {
                self.uncaught = self.uncaught.saturating_add(1);
                Val::Undefined
            }
            // `true` when the process is about to end here; `false` asks the host to quit.
            "proc_exit" => {
                if args.first().is_some_and(|v| v.as_f64().is_some()) {
                    self.set_exit_code(num(0) as i32);
                }
                if config().exit_process {
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                    std::process::exit(exit_code());
                }
                Val::Bool(false)
            }
            other => return Err(format!("unknown operation '{other}'")),
        })
    }
}
