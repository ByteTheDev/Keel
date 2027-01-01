//! HTTP server behavior: keep-alive, limits/timeouts, bounded queue, routing and helpers.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

const SOURCE: &str = r#"
fn hello(req Req, st Lock<i64>) Resp +io {
  n := view mut v in st {
    v += 1
    v
  }
  http.text(200, "hello {n}\n")
}

fn user(req Req, st Lock<i64>) Resp +io {
  id := req.param("id").or("?")
  http.text(200, "user {id}\n").header("X-Id", id)
}

fn echo(req Req, st Lock<i64>) Resp +io {
  q := req.query.get("q").or("-")
  f := req.form_value("name").or("-")
  c := req.cookie("sid").or("-")
  h := req.header("x-test").or("-")
  http.text(200, "q={q} f={f} c={c} h={h} raw={req.raw_body()}\n")
}

fn set_cookies(req Req, st Lock<i64>) Resp +io {
  http.text(200, "set\n")
    .header("X-Custom", "yes")
    .cookie("a", "1")
    .cookie_with("sid", "abc", "Path=/; HttpOnly")
}

fn go(req Req, st Lock<i64>) Resp +io {
  http.redirect("/hello")
}

fn chunk(req Req, st Lock<i64>) Resp +io {
  http.chunked(200, ["one\n", "two\n"])
}

fn main() !Error {
  port := os.env("PORT").or("8080").int().or(8080)
  workers := os.env("WORKERS").or("2").int().or(2)
  backlog := os.env("BACKLOG").or("8").int().or(8)
  max_body := os.env("MAX_BODY").or("64").int().or(64)
  read_ms := os.env("READ_MS").or("1000").int().or(1000)
  idle_ms := os.env("IDLE_MS").or("500").int().or(500)

  r := http.router(Lock.new(0))
  r.get("/hello", hello)
  r.get("/users/:id", user)
  r.post("/echo", echo)
  r.get("/set", set_cookies)
  r.get("/go", go)
  r.get("/chunk", chunk)

  opts := http.options()
    .with_port(port)
    .with_local(true)
    .with_workers(workers)
    .with_backlog(backlog)
    .with_max_header(4096)
    .with_max_body(max_body)
    .with_read_timeout(read_ms)
    .with_write_timeout(read_ms)
    .with_idle_timeout(idle_ms)
  print("listening on :{port}")
  r.serve_with(opts)
}
"#;

fn server_exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("keel-http-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("server.kl");
        let exe = dir.join("server");
        std::fs::write(&src, SOURCE).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_keel"))
            .arg("build")
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .env("KEEL_CACHE", dir.join("cache"))
            .output()
            .unwrap();
        assert!(o.status.success(), "build failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        exe
    })
}

struct TestServer {
    child: Child,
    port: u16,
}

impl TestServer {
    fn start(envs: &[(&str, &str)]) -> TestServer {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut c = Command::new(server_exe());
        c.env("PORT", port.to_string()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in envs {
            c.env(k, v);
        }
        let mut child = c.spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        assert!(line.contains(&port.to_string()), "unexpected first line: {line}");
        TestServer { child, port }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Response {
    status: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Vec<&str> {
        self.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect()
    }
}

fn connect(port: u16) -> BufReader<TcpStream> {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    BufReader::new(s)
}

fn send(r: &mut BufReader<TcpStream>, req: &str) {
    r.get_mut().write_all(req.as_bytes()).unwrap();
}

fn read_response(r: &mut BufReader<TcpStream>) -> Response {
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let status = line.trim_end_matches(['\r', '\n']).to_string();
    assert!(status.starts_with("HTTP/1.1 "), "bad status line {status:?}");
    let mut headers = vec![];
    loop {
        line.clear();
        r.read_line(&mut line).unwrap();
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            break;
        }
        let (k, v) = t.split_once(':').expect("header colon");
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    let resp = Response { status, headers, body: String::new() };
    let chunked = resp.header("transfer-encoding").iter().any(|v| v.to_ascii_lowercase().contains("chunked"));
    if chunked {
        let mut body = String::new();
        loop {
            line.clear();
            r.read_line(&mut line).unwrap();
            let size_line = line.trim_end_matches(['\r', '\n']);
            let size = usize::from_str_radix(size_line.split(';').next().unwrap(), 16).unwrap();
            if size == 0 {
                loop {
                    line.clear();
                    r.read_line(&mut line).unwrap();
                    if line == "\r\n" || line == "\n" || line.is_empty() {
                        break;
                    }
                }
                break;
            }
            let mut chunk = vec![0u8; size];
            r.read_exact(&mut chunk).unwrap();
            body.push_str(&String::from_utf8(chunk).unwrap());
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf).unwrap();
            assert_eq!(&crlf, b"\r\n");
        }
        return Response { body, ..resp };
    }
    let len: usize = resp
        .header("content-length")
        .first()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).unwrap();
    Response { body: String::from_utf8(body).unwrap(), ..resp }
}

fn one_shot(port: u16, req: &str) -> Response {
    let mut r = connect(port);
    send(&mut r, req);
    read_response(&mut r)
}

#[test]
fn keep_alive_reuses_and_closes_a_connection() {
    let srv = TestServer::start(&[("WORKERS", "2"), ("BACKLOG", "4"), ("IDLE_MS", "2000")]);
    let mut r = connect(srv.port);
    send(&mut r, "GET /hello HTTP/1.1\r\nHost: x\r\n\r\n");
    let a = read_response(&mut r);
    assert_eq!(a.status, "HTTP/1.1 200 OK");
    assert_eq!(a.body, "hello 1\n");
    assert_eq!(a.header("connection"), vec!["keep-alive"]);
    send(&mut r, "GET /hello HTTP/1.1\r\nHost: x\r\n\r\n");
    let b = read_response(&mut r);
    assert_eq!(b.status, "HTTP/1.1 200 OK");
    assert_eq!(b.body, "hello 2\n");
    assert_eq!(b.header("connection"), vec!["keep-alive"]);
    send(&mut r, "GET /hello HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    let c = read_response(&mut r);
    assert_eq!(c.status, "HTTP/1.1 200 OK");
    assert_eq!(c.header("connection"), vec!["close"]);
    let mut extra = [0u8; 1];
    assert_eq!(r.read(&mut extra).unwrap(), 0, "server must close after Connection: close");
}

#[test]
fn oversize_body_gets_413() {
    let srv = TestServer::start(&[("MAX_BODY", "8")]);
    let req = format!("POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 9\r\nConnection: close\r\n\r\n123456789");
    let r = one_shot(srv.port, &req);
    assert_eq!(r.status, "HTTP/1.1 413 Payload Too Large", "{}", r.status);
    assert_eq!(r.body, "payload too large\n");
    // the limit is inclusive
    let req = "POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 8\r\nConnection: close\r\n\r\n12345678";
    let r = one_shot(srv.port, req);
    assert_eq!(r.status, "HTTP/1.1 200 OK", "{}", r.status);
}

#[test]
fn slow_client_gets_408() {
    let srv = TestServer::start(&[("READ_MS", "200"), ("WRITE_MS", "1000")]);
    let mut r = connect(srv.port);
    // incomplete request head: the read timeout fires before the final CRLF
    send(&mut r, "GET /hello HTTP/1.1\r\nHost: x\r\n");
    let resp = read_response(&mut r);
    assert_eq!(resp.status, "HTTP/1.1 408 Request Timeout", "{}", resp.status);
    assert_eq!(resp.header("connection"), vec!["close"]);
}

#[test]
fn full_queue_gets_503() {
    let srv = TestServer::start(&[("WORKERS", "1"), ("BACKLOG", "1"), ("READ_MS", "1200"), ("IDLE_MS", "2000")]);
    let mut blocker = connect(srv.port);
    send(&mut blocker, "GET /hello HTTP/1.1\r\nHost: x\r\n");
    // let the worker dequeue and start waiting on the incomplete request
    std::thread::sleep(Duration::from_millis(250));
    let mut queued = connect(srv.port);
    send(&mut queued, "GET /hello HTTP/1.1\r\nHost: x\r\n");
    // let the accept loop queue this connection (the worker is still busy)
    std::thread::sleep(Duration::from_millis(250));
    let rejected = one_shot(srv.port, "GET /hello HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(rejected.status, "HTTP/1.1 503 Service Unavailable", "{}", rejected.status);
    assert_eq!(rejected.header("connection"), vec!["close"]);
    drop(queued);
    drop(blocker);
}

#[test]
fn routing_404_405_params_and_response_request_helpers() {
    let srv = TestServer::start(&[]);
    let r = one_shot(srv.port, "GET /users/42 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(r.status, "HTTP/1.1 200 OK");
    assert_eq!(r.body, "user 42\n");
    assert_eq!(r.header("x-id"), vec!["42"]);

    let r = one_shot(srv.port, "POST /users/42 HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    assert_eq!(r.status, "HTTP/1.1 405 Method Not Allowed", "{}", r.status);
    assert_eq!(r.header("allow"), vec!["GET"]);

    let r = one_shot(srv.port, "GET /missing HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(r.status, "HTTP/1.1 404 Not Found", "{}", r.status);

    let body = "name=ada+lovelace&x=1";
    let req = format!(
        "POST /echo?q=hi HTTP/1.1\r\nHost: x\r\nX-Test: yes\r\nCookie: sid=abc; other=2\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let r = one_shot(srv.port, &req);
    assert_eq!(r.status, "HTTP/1.1 200 OK");
    assert_eq!(r.body, "q=hi f=ada lovelace c=abc h=yes raw=name=ada+lovelace&x=1\n");

    let r = one_shot(srv.port, "GET /set HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(r.status, "HTTP/1.1 200 OK");
    assert_eq!(r.header("x-custom"), vec!["yes"]);
    assert_eq!(r.header("set-cookie"), vec!["a=1", "sid=abc; Path=/; HttpOnly"]);

    let r = one_shot(srv.port, "GET /go HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(r.status, "HTTP/1.1 302 Found");
    assert_eq!(r.header("location"), vec!["/hello"]);

    let r = one_shot(srv.port, "GET /chunk HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(r.status, "HTTP/1.1 200 OK");
    assert_eq!(r.header("transfer-encoding"), vec!["chunked"]);
    assert_eq!(r.body, "one\ntwo\n");
}

#[test]
fn idle_keep_alive_connection_closes() {
    let srv = TestServer::start(&[("IDLE_MS", "150"), ("READ_MS", "1000")]);
    let mut r = connect(srv.port);
    send(&mut r, "GET /hello HTTP/1.1\r\nHost: x\r\n\r\n");
    let a = read_response(&mut r);
    assert_eq!(a.status, "HTTP/1.1 200 OK");
    let mut extra = [0u8; 1];
    assert_eq!(r.read(&mut extra).unwrap(), 0, "idle connection must close");
}

const CLIENT_SOURCE: &str = r#"
fn main() !Error {
  base := os.env("URL").or("http://127.0.0.1:8080")
  a := http.get("{base}/hello")?
  b := http.get("{base}/chunk")?
  c := http.post("{base}/echo", "x=1")?
  print("{a.status} {a.body.trim()}")
  print("{b.status} {b.chunked} {b.body.len}")
  print("{c.status} {c.body.trim()}")
}
"#;

fn client_exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("keel-http-client-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("client.kl");
        let exe = dir.join("client");
        std::fs::write(&src, CLIENT_SOURCE).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_keel"))
            .arg("build")
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .env("KEEL_CACHE", dir.join("cache"))
            .output()
            .unwrap();
        assert!(o.status.success(), "client build failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        exe
    })
}

#[test]
fn client_get_and_post_decode_chunked() {
    let srv = TestServer::start(&[]);
    let o = Command::new(client_exe())
        .env("URL", format!("http://127.0.0.1:{}", srv.port))
        .output()
        .unwrap();
    assert!(o.status.success(), "client failed:\n{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(
        out,
        "200 hello 1\n200 true 8\n200 q=- f=- c=- h=- raw=x=1\n",
        "unexpected client output: {out:?}"
    );
}
