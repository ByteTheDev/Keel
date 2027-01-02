//! `keel debug`: a Debug Adapter Protocol server for editors.
//!
//! It builds the program with debug information, starts `lldb-dap` on the result, and relays
//! messages both ways. Only what names Keel code is rewritten: `launch` builds the program,
//! function breakpoints are set on the C functions that Keel functions compile to, and stack
//! frames and locals are shown under their Keel names. Everything else passes through unchanged.
//! Keel expressions are not translated: evaluate and watch expressions use the C names.
use crate::lsp;
use keel::{
    diag::Diags,
    driver::{self, Symbol},
};
use serde_json::{json, Value as Json};
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread,
};

/// Seq numbers for messages the adapter starts itself. The editor's numbers start at 1.
const ADAPTER_SEQ: i64 = 1_000_000_000;

/// Runtime functions that a panic goes through. A stop in any of them shows the Keel frames
/// that led to the panic.
const PANIC_FNS: [&str; 3] = ["k_panic", "k_panicf", "rt_panic"];

/// Serves one editor session on standard input and output until the editor or `lldb-dap` ends it.
pub fn run() -> io::Result<()> {
    let Some(lldb) = find_lldb_dap() else {
        return Err(io::Error::other(
            "cannot find lldb-dap: install LLDB, or set KEEL_LLDB_DAP to its path",
        ));
    };
    let mut child = Command::new(&lldb)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| io::Error::other(format!("cannot start {}: {e}", lldb.display())))?;
    let adapter_in = child.stdin.take().expect("stdin is piped");
    let mut adapter_out = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let ctx = Arc::new(Ctx {
        client: Mutex::new(io::stdout()),
        adapter: Mutex::new(adapter_in),
        session: Mutex::default(),
        seq: AtomicI64::new(ADAPTER_SEQ),
    });
    let relay = ctx.clone();
    thread::spawn(move || relay_from_adapter(&mut adapter_out, &relay));

    let mut input = io::stdin().lock();
    let result = loop {
        match lsp::frame(&mut input) {
            Ok(Some(req)) => {
                if let Err(e) = handle_request(&ctx, req) {
                    break Err(e);
                }
            }
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    cleanup(&ctx);
    result
}

/// The `lldb-dap` to run: `$KEEL_LLDB_DAP`, then Xcode's or the Command Line Tools' copy on macOS,
/// then `PATH`.
fn find_lldb_dap() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("KEEL_LLDB_DAP").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    if cfg!(target_os = "macos") {
        if let Ok(out) = Command::new("xcrun").args(["-f", "lldb-dap"]).output() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !path.is_empty() {
                return Some(PathBuf::from(path));
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    ["lldb-dap", "lldb-vscode"].iter().find_map(|name| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
            .find(|p| p.is_file())
    })
}

/// Everything the two relay directions share.
struct Ctx {
    client: Mutex<io::Stdout>,
    adapter: Mutex<ChildStdin>,
    session: Mutex<Session>,
    seq: AtomicI64,
}

#[derive(Default)]
struct Session {
    names: Names,
    break_on_panic: bool,
    /// Requests whose responses must be rewritten, by the seq the editor or adapter sent.
    pending: HashMap<i64, Pending>,
    /// The directory the program was built in; removed when the session ends.
    dir: Option<PathBuf>,
}

/// What a request expects back, so that its response can be rewritten.
enum Pending {
    StackTrace,
    Variables,
    FunctionBreakpoints {
        requested: Vec<String>,
        owner: Vec<Option<usize>>,
    },
    /// A request the adapter sent itself. Its response is dropped.
    Hidden,
}

impl Ctx {
    fn next_seq(&self) -> i64 {
        self.seq.fetch_add(1, Ordering::Relaxed)
    }

    fn to_client(&self, msg: Json) -> io::Result<()> {
        let mut out = lock(&self.client);
        lsp::send(&mut *out, msg)
    }

    fn to_adapter(&self, msg: Json) -> io::Result<()> {
        let mut adapter = lock(&self.adapter);
        lsp::send(&mut *adapter, msg)
    }

    fn response(&self, request_seq: i64, command: &str, outcome: Result<Json, String>) -> Json {
        match outcome {
            Ok(body) => {
                json!({"seq": self.next_seq(), "type": "response", "request_seq": request_seq, "command": command, "success": true, "body": body})
            }
            Err(message) => {
                json!({"seq": self.next_seq(), "type": "response", "request_seq": request_seq, "command": command, "success": false, "message": message})
            }
        }
    }

    fn event(&self, name: &str, body: Json) -> Json {
        json!({"seq": self.next_seq(), "type": "event", "event": name, "body": body})
    }
}

/// A lock that survives a panic on another thread: the session data is still usable.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads what `lldb-dap` sends and passes it to the editor, rewritten where needed. When
/// `lldb-dap` ends, the session is over, so the process ends too.
fn relay_from_adapter(adapter: &mut impl BufRead, ctx: &Ctx) {
    while let Ok(Some(msg)) = lsp::frame(adapter) {
        let msg = {
            let mut session = lock(&ctx.session);
            translate(msg, &mut session)
        };
        if let Some(msg) = msg {
            if ctx.to_client(msg).is_err() {
                break;
            }
        }
    }
    cleanup(ctx);
    std::process::exit(0);
}

/// Removes the build directory. The session lock is held while it goes, so the other thread's
/// cleanup waits for it; the process must not exit while the directory is half removed.
fn cleanup(ctx: &Ctx) {
    let mut session = lock(&ctx.session);
    if let Some(dir) = session.dir.take() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Handles one request from the editor. Requests that name Keel code are rewritten first; the
/// rest go to the adapter unchanged.
fn handle_request(ctx: &Ctx, mut req: Json) -> io::Result<()> {
    let seq = req["seq"].as_i64().unwrap_or(0);
    let command = req["command"].as_str().unwrap_or_default().to_string();
    match command.as_str() {
        "launch" => {
            match build_for_launch(ctx, &mut req["arguments"]) {
                Ok(warnings) => {
                    if !warnings.is_empty() {
                        ctx.to_client(ctx.event(
                            "output",
                            json!({"category": "console", "output": format!("{warnings}\n")}),
                        ))?;
                    }
                }
                Err(message) => {
                    ctx.to_client(ctx.event(
                        "output",
                        json!({"category": "stderr", "output": format!("{message}\n")}),
                    ))?;
                    return ctx.to_client(ctx.response(
                        seq,
                        "launch",
                        Err("could not build the program; see the debug console".into()),
                    ));
                }
            }
            ctx.to_adapter(req)?;
            let panics = lock(&ctx.session).break_on_panic;
            if panics {
                // The editor may set no function breakpoints at all, so the panic stops are set
                // here too. Every later setFunctionBreakpoints request includes them again.
                let adapter_seq = ctx.next_seq();
                lock(&ctx.session)
                    .pending
                    .insert(adapter_seq, Pending::Hidden);
                let breakpoints: Vec<Json> =
                    PANIC_FNS.iter().map(|name| json!({"name": name})).collect();
                ctx.to_adapter(json!({"seq": adapter_seq, "type": "request", "command": "setFunctionBreakpoints", "arguments": {"breakpoints": breakpoints}}))?;
            }
            Ok(())
        }
        "setFunctionBreakpoints" => {
            let requested: Vec<String> = req["arguments"]["breakpoints"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|b| b["name"].as_str().unwrap_or_default().to_string())
                .collect();
            let plan = {
                let mut session = lock(&ctx.session);
                let plan = plan_breakpoints(&session.names, &requested, session.break_on_panic);
                session.pending.insert(
                    seq,
                    Pending::FunctionBreakpoints {
                        requested,
                        owner: plan.owner,
                    },
                );
                plan.forward
            };
            let breakpoints: Vec<Json> = plan.iter().map(|c| json!({"name": c})).collect();
            req["arguments"] = json!({"breakpoints": breakpoints});
            ctx.to_adapter(req)
        }
        "stackTrace" => {
            lock(&ctx.session).pending.insert(seq, Pending::StackTrace);
            ctx.to_adapter(req)
        }
        "variables" => {
            lock(&ctx.session).pending.insert(seq, Pending::Variables);
            ctx.to_adapter(req)
        }
        _ => ctx.to_adapter(req),
    }
}

/// Builds the program that a `launch` request names, with debug information, and points the
/// request at the built executable. The `Ok` value is the build's warnings; the `Err` is the
/// diagnostics that stopped it.
fn build_for_launch(ctx: &Ctx, args: &mut Json) -> Result<String, String> {
    let program = args["program"]
        .as_str()
        .filter(|p| !p.is_empty())
        .ok_or("launch needs `program`: a .kl file or a project folder")?
        .to_string();
    let break_on_panic = args["keelBreakOnPanic"].as_bool().unwrap_or(true);
    let dir = std::env::temp_dir().join(format!("keel-debug-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    lock(&ctx.session).dir = Some(dir.clone());
    let built = build(&program, &dir)?;
    {
        let mut session = lock(&ctx.session);
        session.names = Names::from_symbols(&built.symbols);
        session.break_on_panic = break_on_panic;
    }
    if let Some(obj) = args.as_object_mut() {
        obj.remove("keelBreakOnPanic");
    }
    args["program"] = json!(built.exe.display().to_string());
    Ok(built.warnings)
}

struct Built {
    exe: PathBuf,
    symbols: Vec<Symbol>,
    warnings: String,
}

/// Compiles a Keel program with debug information into `dir`.
fn build(program: &str, dir: &Path) -> Result<Built, String> {
    let inputs = driver::inputs_for(program, false)?;
    let mut diags = Diags::default();
    let c = driver::check(&inputs, &mut diags);
    if !diags.has_errors() {
        driver::require_main(&c, &mut diags);
    }
    let text = diags
        .sorted()
        .iter()
        .map(|d| d.render(&c.program.sm))
        .collect::<Vec<_>>()
        .join("\n");
    if diags.has_errors() {
        return Err(text);
    }
    let (units, link, symbols) = driver::emit_units_with_symbols(&c, false);
    let exe = driver::exe_path(&dir.join("program").display().to_string());
    driver::compile_build(program, &units, &link, &exe)?;
    Ok(Built {
        exe,
        symbols,
        warnings: text,
    })
}

/// The Keel functions of a program, as the user writes them and as C names them.
#[derive(Default)]
struct Names {
    /// Plain functions only; compiler-made wrappers are left out.
    entries: Vec<Entry>,
}

struct Entry {
    /// The name the user writes: `main` and `ratio` in the main module, `text.title` elsewhere.
    keel: String,
    /// The name within the module: `title`, or `Stack.push` for a method.
    local: String,
    c: String,
}

impl Names {
    fn from_symbols(symbols: &[Symbol]) -> Names {
        let entries = symbols
            .iter()
            .filter(|s| !s.origin.contains(' '))
            .map(|s| {
                let keel = if s.module.is_empty() || s.module == "main" {
                    s.origin.clone()
                } else {
                    format!("{}.{}", s.module, s.origin)
                };
                Entry {
                    keel,
                    local: s.origin.clone(),
                    c: s.c_name.clone(),
                }
            })
            .collect();
        Names { entries }
    }

    /// The C functions a breakpoint name refers to: the name as the user writes it (`text.title`,
    /// `main`) or within its module (`title`); failing that, a method by its own name (`push`
    /// for `Stack.push`).
    fn c_names(&self, name: &str) -> Vec<&str> {
        let exact: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| e.keel == name || e.local == name)
            .map(|e| e.c.as_str())
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        self.entries
            .iter()
            .filter(|e| e.local.rsplit('.').next() == Some(name))
            .map(|e| e.c.as_str())
            .collect()
    }

    /// The Keel name of a C function, if it is one.
    fn keel_name(&self, c: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.c == c)
            .map(|e| e.keel.as_str())
    }
}

/// The C names to set for a `setFunctionBreakpoints` request, and which editor breakpoint each
/// one serves (`None` for the panic functions, which the editor never sees).
struct Plan {
    forward: Vec<String>,
    owner: Vec<Option<usize>>,
}

fn plan_breakpoints(names: &Names, requested: &[String], panics: bool) -> Plan {
    let mut plan = Plan {
        forward: vec![],
        owner: vec![],
    };
    for (i, name) in requested.iter().enumerate() {
        for c in names.c_names(name) {
            plan.forward.push(c.to_string());
            plan.owner.push(Some(i));
        }
    }
    if panics {
        for name in PANIC_FNS {
            plan.forward.push(name.to_string());
            plan.owner.push(None);
        }
    }
    plan
}

/// Rewrites a response from `lldb-dap`, or drops it if the adapter asked for it.
fn translate(mut msg: Json, session: &mut Session) -> Option<Json> {
    if msg["type"] != "response" {
        return Some(msg);
    }
    let Some(request) = msg["request_seq"].as_i64() else {
        return Some(msg);
    };
    let names = &session.names;
    match session.pending.remove(&request) {
        None => {}
        Some(Pending::Hidden) => return None,
        Some(Pending::StackTrace) => translate_stack(&mut msg["body"], names),
        Some(Pending::Variables) => translate_locals(&mut msg["body"]),
        Some(Pending::FunctionBreakpoints { requested, owner }) if msg["success"] == true => {
            let breakpoints = merge_breakpoints(&msg["body"]["breakpoints"], &owner, &requested);
            msg["body"] = json!({"breakpoints": breakpoints});
        }
        Some(Pending::FunctionBreakpoints { .. }) => {}
    }
    Some(msg)
}

/// Shows Keel function names in stack frames. Frames in generated code have no Keel source, so
/// they lose their source path rather than showing `<generated>`.
fn translate_stack(body: &mut Json, names: &Names) {
    for frame in body["stackFrames"].as_array_mut().into_iter().flatten() {
        if let Some(keel) = frame["name"].as_str().and_then(|c| names.keel_name(c)) {
            frame["name"] = json!(keel);
        }
        if frame["source"]["name"] == "<generated>" {
            if let Some(obj) = frame.as_object_mut() {
                obj.remove("source");
            }
        }
    }
}

/// Shows Keel local names, without the `_<n>` counter the C code adds.
fn translate_locals(body: &mut Json) {
    for var in body["variables"].as_array_mut().into_iter().flatten() {
        if let Some(keel) = var["name"].as_str().map(|n| keel_local(n).to_string()) {
            var["name"] = json!(keel);
        }
    }
}

/// A Keel local is emitted as `<name>_<n>`, so the Keel name is the part before the last `_<n>`.
/// Other names (`ret`, `t1`, `self_`) are left as they are.
fn keel_local(c: &str) -> &str {
    if let Some(i) = c.rfind('_') {
        let digits = &c[i + 1..];
        if i > 0 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return &c[..i];
        }
    }
    c
}

/// Rebuilds a `setFunctionBreakpoints` response with one entry per editor breakpoint, in the
/// editor's order. A breakpoint is verified when any of the C functions it names is.
fn merge_breakpoints(response: &Json, owner: &[Option<usize>], requested: &[String]) -> Vec<Json> {
    let answers: &[Json] = response.as_array().map(Vec::as_slice).unwrap_or(&[]);
    requested
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut mine: Vec<Json> = owner
                .iter()
                .enumerate()
                .filter(|(_, o)| **o == Some(i))
                .map(|(j, _)| answers.get(j).cloned().unwrap_or_else(|| json!({"verified": false})))
                .collect();
            match mine.iter().position(|b| b["verified"] == true) {
                Some(k) => mine.swap_remove(k),
                None => json!({"verified": false, "message": format!("no function named `{name}` in this program")}),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(module: &str, origin: &str, c_name: &str) -> Symbol {
        Symbol {
            module: module.into(),
            origin: origin.into(),
            c_name: c_name.into(),
        }
    }

    fn names() -> Names {
        Names::from_symbols(&[
            sym("main", "main", "f_main"),
            sym("main", "ratio", "f_ratio"),
            sym("main", "ratio", "f_ratio_2"),
            sym("text", "title", "f_text_title"),
            sym("main", "Stack.push", "f_Stack_push"),
            sym("main", "checked", "f_checked__impl"),
            sym("main", "checked (contracts)", "f_checked"),
            sym("main", "ratio as a value", "f_ratio_value"),
        ])
    }

    #[test]
    fn locals_lose_only_their_counter() {
        assert_eq!(keel_local("a_1"), "a");
        assert_eq!(keel_local("x_2_10"), "x_2");
        assert_eq!(keel_local("ret"), "ret");
        assert_eq!(keel_local("t1"), "t1");
        assert_eq!(keel_local("self_"), "self_");
        assert_eq!(keel_local("_1"), "_1");
        assert_eq!(keel_local("a_"), "a_");
    }

    #[test]
    fn wrappers_have_no_keel_name() {
        let n = names();
        assert_eq!(n.keel_name("f_ratio_value"), None);
        assert_eq!(n.keel_name("f_checked"), None);
        assert_eq!(n.keel_name("f_checked__impl"), Some("checked"));
        assert_eq!(n.keel_name("f_text_title"), Some("text.title"));
    }

    #[test]
    fn breakpoint_names_match_the_keel_name_then_the_local_or_method_name() {
        let n = names();
        assert_eq!(n.c_names("ratio"), vec!["f_ratio", "f_ratio_2"]);
        assert_eq!(n.c_names("main"), vec!["f_main"]);
        assert_eq!(n.c_names("text.title"), vec!["f_text_title"]);
        assert_eq!(n.c_names("title"), vec!["f_text_title"]);
        assert_eq!(n.c_names("Stack.push"), vec!["f_Stack_push"]);
        assert_eq!(n.c_names("push"), vec!["f_Stack_push"]);
        assert!(n.c_names("other.title").is_empty());
        assert!(n.c_names("missing").is_empty());
    }

    #[test]
    fn plan_adds_panic_functions_last_and_owns_them_by_none() {
        let n = names();
        let plan = plan_breakpoints(&n, &["ratio".into(), "missing".into()], true);
        assert_eq!(
            plan.forward,
            vec!["f_ratio", "f_ratio_2", "k_panic", "k_panicf", "rt_panic"]
        );
        assert_eq!(plan.owner, vec![Some(0), Some(0), None, None, None]);
        let plan = plan_breakpoints(&n, &["ratio".into()], false);
        assert_eq!(plan.forward, vec!["f_ratio", "f_ratio_2"]);
    }

    #[test]
    fn stack_frames_get_keel_names_and_lose_generated_sources() {
        let mut body = json!({"stackFrames": [
            {"name": "f_ratio", "source": {"name": "boom.kl", "path": "/x/boom.kl"}, "line": 2},
            {"name": "main", "source": {"name": "<generated>", "path": "/x/<generated>"}, "line": 3},
            {"name": "start", "source": {"name": "start"}, "line": 1664},
        ]});
        translate_stack(&mut body, &names());
        let frames = body["stackFrames"].as_array().unwrap();
        assert_eq!(frames[0]["name"], "ratio");
        assert_eq!(frames[0]["source"]["name"], "boom.kl");
        assert_eq!(frames[1]["name"], "main");
        assert!(frames[1].get("source").is_none());
        assert_eq!(frames[2]["name"], "start");
        assert_eq!(frames[2]["source"]["name"], "start");
    }

    #[test]
    fn locals_are_renamed_and_others_kept() {
        let mut body = json!({"variables": [
            {"name": "a_1", "value": "10", "evaluateName": "a_1"},
            {"name": "ret", "value": "0"},
        ]});
        translate_locals(&mut body);
        let vars = body["variables"].as_array().unwrap();
        assert_eq!(vars[0]["name"], "a");
        assert_eq!(vars[0]["evaluateName"], "a_1");
        assert_eq!(vars[1]["name"], "ret");
    }

    #[test]
    fn a_breakpoint_is_verified_when_any_of_its_functions_is() {
        let owner = [Some(0), Some(0), None, Some(1)];
        let response = json!([
            {"id": 1, "verified": false},
            {"id": 2, "verified": true, "line": 1},
            {"id": 3, "verified": true, "line": 9},
            {"id": 4, "verified": false},
        ]);
        let merged = merge_breakpoints(&response, &owner, &["ratio".into(), "missing".into()]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0]["id"], 2);
        assert_eq!(merged[0]["verified"], true);
        assert_eq!(merged[1]["verified"], false);
        assert!(merged[1]["message"].as_str().unwrap().contains("missing"));
    }

    #[test]
    fn adapter_requests_are_dropped_and_other_messages_pass() {
        let mut session = Session::default();
        session.pending.insert(ADAPTER_SEQ, Pending::Hidden);
        let hidden =
            json!({"type": "response", "request_seq": ADAPTER_SEQ, "success": true, "body": {}});
        assert!(translate(hidden, &mut session).is_none());
        let event = json!({"type": "event", "event": "stopped", "body": {"threadId": 7}});
        assert_eq!(translate(event.clone(), &mut session), Some(event));
    }
}
