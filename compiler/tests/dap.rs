//! `keel debug` driven over its Debug Adapter Protocol stdio. These need `lldb-dap` and skip
//! without it. They run headless: no windows, and the debugged programs exit on their own.
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

fn keel() -> Command {
    Command::new(env!("CARGO_BIN_EXE_keel"))
}

/// Whether `keel debug` can find `lldb-dap`. Without stdin the adapter exits at once, so a
/// missing debugger shows as its error message and nothing else. Only macOS is tested (see
/// SPEC.md), so elsewhere these skip even when a system `lldb-dap` is on the PATH.
fn lldb_dap_available() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let out = keel()
        .arg("debug")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("run keel debug");
    !String::from_utf8_lossy(&out.stderr).contains("cannot find lldb-dap")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("keel-dap-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn read_frame(r: &mut impl BufRead) -> Option<Value> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; len?];
    r.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// One running `keel debug`. Messages are read on a thread, so every wait can time out.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    held: Vec<Value>,
    seq: i64,
}

impl Session {
    fn start() -> Session {
        let mut child = keel()
            .arg("debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start keel debug");
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().expect("stdout is piped"));
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            while let Some(msg) = read_frame(&mut out) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        Session {
            child,
            stdin,
            rx,
            held: vec![],
            seq: 0,
        }
    }

    /// Sends a request and returns its seq.
    fn send(&mut self, command: &str, arguments: Value) -> i64 {
        self.seq += 1;
        let data =
            json!({"seq": self.seq, "type": "request", "command": command, "arguments": arguments})
                .to_string();
        let stdin = self.stdin.as_mut().expect("stdin is open");
        write!(stdin, "Content-Length: {}\r\n\r\n{}", data.len(), data).expect("write request");
        stdin.flush().expect("flush request");
        self.seq
    }

    /// The first message matching `pred`, in arrival order. Others are kept for later waits.
    fn take(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        if let Some(i) = self.held.iter().position(&pred) {
            return self.held.remove(i);
        }
        loop {
            match self.rx.recv_timeout(Duration::from_secs(60)) {
                Ok(msg) if pred(&msg) => return msg,
                Ok(msg) => self.held.push(msg),
                Err(e) => panic!("no {what} from keel debug: {e}"),
            }
        }
    }

    fn response(&mut self, request: i64) -> Value {
        self.take("response", move |m| {
            m["type"] == "response" && m["request_seq"] == request
        })
    }

    fn event(&mut self, name: &str) -> Value {
        let wanted = name.to_string();
        self.take(name, move |m| m["event"] == wanted.as_str())
    }

    /// Sends a request, waits for its response, and checks that it succeeded.
    fn call(&mut self, command: &str, arguments: Value) -> Value {
        let seq = self.send(command, arguments);
        let resp = self.response(seq);
        assert!(resp["success"] == true, "{command} failed: {resp}");
        resp
    }

    /// Closes the editor side and checks that the adapter exits cleanly and removes the build
    /// directory it made.
    fn finish(mut self) {
        let pid = self.child.id();
        drop(self.stdin.take());
        let status: ExitStatus = self.child.wait().expect("wait for keel debug");
        assert!(status.success(), "keel debug exited with {status}");
        let dir = std::env::temp_dir().join(format!("keel-debug-{pid}"));
        assert!(
            !dir.exists(),
            "build directory left behind: {}",
            dir.display()
        );
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const BOOM: &str =
    "fn ratio(a i64, b i64) i64 {\n  a / b\n}\n\nfn main() {\n  print(ratio(10, 0))\n}\n";

#[test]
fn a_session_breaks_on_keel_functions_and_shows_keel_names() {
    if !lldb_dap_available() {
        eprintln!("skipped: lldb-dap is not installed (set KEEL_LLDB_DAP to use another)");
        return;
    }
    let dir = scratch("breaks");
    let src = dir.join("boom.kl");
    std::fs::write(&src, BOOM).expect("write source");

    let mut s = Session::start();
    let init = s.call("initialize", json!({"adapterID": "keel", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path"}));
    assert!(
        init["body"]["supportsFunctionBreakpoints"] == true,
        "no function breakpoints: {init}"
    );

    let launch = s.send("launch", json!({"program": src.display().to_string()}));
    s.event("initialized");
    let set = s.call(
        "setFunctionBreakpoints",
        json!({"breakpoints": [{"name": "ratio"}, {"name": "no_such_fn"}]}),
    );
    let bps = set["body"]["breakpoints"]
        .as_array()
        .expect("breakpoints")
        .clone();
    assert_eq!(bps.len(), 2, "one answer per editor breakpoint: {set}");
    assert!(bps[0]["verified"] == true, "ratio is verified: {set}");
    assert!(
        bps[0]["source"]["name"] == "boom.kl",
        "ratio is in boom.kl: {set}"
    );
    assert!(
        bps[1]["verified"] == false,
        "no_such_fn is not verified: {set}"
    );
    assert!(
        bps[1]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no_such_fn"),
        "message names it: {set}"
    );

    s.call("configurationDone", json!({}));
    let launched = s.response(launch);
    assert!(launched["success"] == true, "launch succeeds: {launched}");

    let stop = s.event("stopped");
    assert!(
        stop["body"]["reason"] == "breakpoint",
        "stopped at a breakpoint: {stop}"
    );
    let tid = stop["body"]["threadId"].clone();

    let trace = s.call("stackTrace", json!({"threadId": tid}));
    let frames = trace["body"]["stackFrames"]
        .as_array()
        .expect("frames")
        .clone();
    assert!(
        frames[0]["name"] == "ratio",
        "top frame has its Keel name: {trace}"
    );
    assert!(
        frames[0]["source"]["name"] == "boom.kl",
        "top frame is boom.kl: {trace}"
    );
    assert!(
        frames
            .iter()
            .any(|f| f["name"] == "main" && f.get("source").is_none()),
        "generated main has no source: {trace}"
    );

    let scopes = s.call("scopes", json!({"frameId": frames[0]["id"]}));
    let locals = scopes["body"]["scopes"][0]["variablesReference"].clone();
    let vars = s.call("variables", json!({"variablesReference": locals}));
    let vars = vars["body"]["variables"]
        .as_array()
        .expect("variables")
        .clone();
    let names: Vec<&str> = vars.iter().filter_map(|v| v["name"].as_str()).collect();
    assert!(
        names.starts_with(&["a", "b"]),
        "locals show Keel names: {names:?}"
    );
    assert!(
        vars[0]["value"] == "10" && vars[1]["value"] == "0",
        "local values: {vars:?}"
    );

    // A panic stops in the runtime before the program exits. The Keel caller stays in the stack.
    s.call("continue", json!({"threadId": tid}));
    let panic_stop = s.event("stopped");
    let ptid = panic_stop["body"]["threadId"].clone();
    let panic_trace = s.call("stackTrace", json!({"threadId": ptid}));
    let pnames: Vec<String> = panic_trace["body"]["stackFrames"]
        .as_array()
        .expect("frames")
        .iter()
        .map(|f| f["name"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        pnames.first().map(String::as_str),
        Some("k_panic"),
        "panic stops in k_panic: {pnames:?}"
    );
    assert!(
        pnames.iter().any(|n| n == "ratio"),
        "the Keel caller is in the stack: {pnames:?}"
    );

    s.call("continue", json!({"threadId": ptid}));
    let end = s.take("program exit", |m| {
        m["event"] == "exited" || m["event"] == "terminated"
    });
    assert!(
        end["event"] == "exited" || end["event"] == "terminated",
        "program ends: {end}"
    );

    s.call("disconnect", json!({"terminateDebuggee": true}));
    s.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_that_does_not_build_fails_the_launch_with_its_diagnostics() {
    if !lldb_dap_available() {
        eprintln!("skipped: lldb-dap is not installed (set KEEL_LLDB_DAP to use another)");
        return;
    }
    let dir = scratch("broken");
    let src = dir.join("bad.kl");
    std::fs::write(&src, "fn main() {\n  let x i64 = \"no\"\n  print(x)\n}\n")
        .expect("write source");

    let mut s = Session::start();
    s.call(
        "initialize",
        json!({"adapterID": "keel", "pathFormat": "path"}),
    );
    let launch = s.send("launch", json!({"program": src.display().to_string()}));
    let output = s.take("diagnostics", |m| {
        m["event"] == "output" && m["body"]["category"] == "stderr"
    });
    let text = output["body"]["output"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(text.contains("bad.kl"), "diagnostics name the file: {text}");
    let failed = s.response(launch);
    assert!(failed["success"] == false, "launch fails: {failed}");
    assert!(
        failed["message"]
            .as_str()
            .unwrap_or_default()
            .contains("could not build"),
        "{failed}"
    );
    s.finish();
    let _ = std::fs::remove_dir_all(&dir);
}
