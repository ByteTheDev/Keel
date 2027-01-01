use crate::compress::*;
use crate::crypto::*;
use crate::http::*;
use crate::ws::*;
use crate::system::*;
use crate::udp::*;
use crate::archive::*;
#[cfg(unix)]
use crate::integration::*;
use crate::logging::*;
use crate::machine::*;
use crate::wasm::*;
use crate::*;
use std::io::{Read, Write};

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn taken(len: i64) -> Vec<u8> {
    assert!(len >= 0, "{}", error());
    let mut out = vec![0; len as usize];
    assert_eq!(unsafe { take(out.as_mut_ptr(), len) }, len);
    out
}

fn error() -> String {
    unsafe { CStr::from_ptr(keel_native_error()) }.to_string_lossy().into_owned()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn published_digest_and_mac_values() {
    let digest = |hash, data: &[u8]| hex(&taken(unsafe { keel_crypto_digest(hash, data.as_ptr(), data.len() as i64) }));
    assert_eq!(digest(0, b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(digest(3, b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(digest(2, b"abc").len(), 128);
    // RFC 4231, case 2.
    let (key, data) = (b"Jefe", b"what do ya want for nothing?");
    let tag = taken(unsafe { keel_crypto_hmac(0, key.as_ptr(), 4, data.as_ptr(), data.len() as i64) });
    assert_eq!(hex(&tag), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    let verify = |tag: &[u8]| unsafe { keel_crypto_hmac_verify(0, key.as_ptr(), 4, data.as_ptr(), data.len() as i64, tag.as_ptr(), tag.len() as i64) };
    assert_eq!(verify(&tag), 1);
    assert_eq!(verify(&tag[1..]), 0);
    // PBKDF2-HMAC-SHA256, "password"/"salt", 1 round.
    let key = taken(unsafe { keel_crypto_pbkdf2(b"password".as_ptr(), 8, b"salt".as_ptr(), 4, 1, 32) });
    assert_eq!(hex(&key), "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");
}

#[test]
fn sealed_data_opens_only_unchanged_and_in_context() {
    let key = taken(keel_crypto_random(32));
    let (data, context) = (b"secret", b"user-1");
    let seal = || taken(unsafe { keel_crypto_seal(key.as_ptr(), 32, data.as_ptr(), 6, context.as_ptr(), 6) });
    let mut sealed = seal();
    assert_eq!(sealed.len(), 12 + 6 + 16);
    assert_ne!(sealed, seal(), "every sealing uses a new nonce");
    let open = |sealed: &[u8], context: &[u8]| unsafe { keel_crypto_open(key.as_ptr(), 32, sealed.as_ptr(), sealed.len() as i64, context.as_ptr(), context.len() as i64) };
    assert_eq!(taken(open(&sealed, context)), data);
    assert_eq!(open(&sealed, b"user-2"), -1);
    sealed[14] ^= 1;
    assert_eq!(open(&sealed, context), -1);
    assert!(error().contains("changed"));
}

#[test]
fn signatures_verify() {
    let private = taken(keel_crypto_ed25519_generate());
    let public = taken(unsafe { keel_crypto_ed25519_public(private.as_ptr(), private.len() as i64) });
    let sig = taken(unsafe { keel_crypto_ed25519_sign(private.as_ptr(), private.len() as i64, b"hello".as_ptr(), 5) });
    let verify = |data: &[u8]| unsafe { keel_crypto_ed25519_verify(public.as_ptr(), 32, data.as_ptr(), data.len() as i64, sig.as_ptr(), sig.len() as i64) };
    assert_eq!(verify(b"hello"), 1);
    assert_eq!(verify(b"hellp"), 0);
}

#[test]
fn compression_round_trips_and_is_bounded() {
    let data = b"keel ".repeat(1000);
    for format in 0..3 {
        let small = taken(unsafe { keel_zip_compress(format, 6, data.as_ptr(), data.len() as i64) });
        assert!(small.len() < 100);
        let back = |limit| unsafe { keel_zip_decompress(format, small.as_ptr(), small.len() as i64, limit) };
        assert_eq!(taken(back(5000)), data);
        assert_eq!(back(4999), -1);
    }
}

/// One canned HTTP exchange; returns what the client sent.
fn one_request(response: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/x", listener.local_addr().unwrap().port());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut got: Vec<u8> = Vec::new();
        let mut buf = [0u8; 1024];
        while !String::from_utf8_lossy(&got).ends_with("ping") {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            got.extend(&buf[..n]);
        }
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8(got).unwrap()
    });
    (url, server)
}

#[test]
fn http_sends_headers_and_bodies_and_reads_error_statuses() {
    let (url, server) = one_request("HTTP/1.1 404 Not Found\r\nX-Why: gone\r\nContent-Length: 6\r\nConnection: close\r\n\r\nnobody");
    let request = unsafe { keel_net_request(c("post").as_ptr(), c(&url).as_ptr()) };
    assert_eq!(unsafe { keel_net_request_header(request, c("X-Test").as_ptr(), c("1").as_ptr()) }, 0);
    assert_eq!(unsafe { keel_net_request_header(request, c("X-Bad").as_ptr(), c("a\r\nB: c").as_ptr()) }, -1);
    assert_eq!(unsafe { keel_net_request_body(request, b"ping".as_ptr(), 4) }, 0);
    let response = keel_net_send(request);
    assert_eq!(keel_net_status(response), 404, "{}", error());
    assert_eq!(taken(unsafe { keel_net_header(response, c("x-why").as_ptr()) }), b"gone");
    assert_eq!(unsafe { keel_net_header(response, c("nope").as_ptr()) }, -1);
    let mut body: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4];
    loop {
        let n = unsafe { keel_net_read(response, buf.as_mut_ptr(), 4) };
        assert!(n >= 0);
        if n == 0 {
            break;
        }
        body.extend(&buf[..n as usize]);
    }
    assert_eq!(body, b"nobody");
    let sent = server.join().unwrap();
    assert!(sent.starts_with("POST /x HTTP/1.1") && sent.contains("X-Test: 1"), "{sent}");
    keel_native_release(response);
    assert_eq!(keel_net_status(response), -1);
    assert_eq!(unsafe { keel_net_request(c("GET").as_ptr(), c("file:///etc/passwd").as_ptr()) }, -1);
}

#[test]
fn websockets_talk_both_ways_across_threads_and_close() {
    let server = keel_net_ws_listen(0, 1);
    let port = keel_net_ws_port(server);
    assert_eq!(keel_net_ws_accept(server, 0), 0, "nobody yet");
    let echo = std::thread::spawn(move || {
        let peer = keel_net_ws_accept(server, 5000);
        assert!(peer > 0, "{}", error());
        loop {
            match keel_net_ws_receive(peer, 5000) {
                kind @ (1 | 2) => {
                    let data = taken(keel_net_ws_length());
                    assert_eq!(unsafe { keel_net_ws_send(peer, data.as_ptr(), data.len() as i64, (kind == 2) as i64) }, 0);
                }
                3 => break,
                other => panic!("{other}"),
            }
        }
        keel_native_release(peer);
    });
    let url = c(&format!("ws://127.0.0.1:{port}/chat"));
    let ws = unsafe { keel_net_ws_connect(url.as_ptr()) };
    assert!(ws > 0, "{}", error());
    assert_eq!(keel_net_ws_receive(ws, 30), 0);
    let big = vec![7u8; 200_000];
    for (data, binary) in [(b"hi".to_vec(), 0), (big, 1)] {
        assert_eq!(unsafe { keel_net_ws_send(ws, data.as_ptr(), data.len() as i64, binary) }, 0);
        assert_eq!(keel_net_ws_receive(ws, 5000), 1 + binary, "{}", error());
        assert_eq!(taken(keel_net_ws_length()), data);
    }
    assert_eq!(keel_net_ws_close(ws), 0);
    assert_eq!(keel_net_ws_receive(ws, 5000), 3);
    assert_eq!(keel_net_ws_receive(ws, 0), 3, "closed stays closed");
    echo.join().unwrap();
    keel_native_release(ws);
    keel_native_release(server);
    assert_eq!(unsafe { keel_net_ws_connect(c("http://x").as_ptr()) }, -1);
}

/// (module (memory (export "memory") 1)
///   (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add)
///   (func (export "half") (param f64) (result f64) local.get 0 f64.const 0.5 f64.mul)
///   (func (export "spin") (loop br 0)))
const MODULE: &[u8] = &[
    0, 0x61, 0x73, 0x6d, 1, 0, 0, 0,
    1, 0x0f, 3, 0x60, 2, 0x7f, 0x7f, 1, 0x7f, 0x60, 1, 0x7c, 1, 0x7c, 0x60, 0, 0,
    3, 4, 3, 0, 1, 2,
    5, 3, 1, 0, 1,
    7, 0x1e, 4, 6, b'm', b'e', b'm', b'o', b'r', b'y', 2, 0, 3, b'a', b'd', b'd', 0, 0, 4, b'h', b'a', b'l', b'f', 0, 1, 4, b's', b'p', b'i', b'n', 0, 2,
    0x0a, 0x20, 3,
    7, 0, 0x20, 0, 0x20, 1, 0x6a, 0x0b,
    0x0e, 0, 0x20, 0, 0x44, 0, 0, 0, 0, 0, 0, 0xe0, 0x3f, 0xa2, 0x0b,
    7, 0, 0x03, 0x40, 0x0c, 0, 0x0b, 0x0b,
];

#[test]
fn webassembly_runs_sandboxed() {
    let wasm = unsafe { keel_wasm_load(MODULE.as_ptr(), MODULE.len() as i64, 1 << 20, 100_000) };
    assert!(wasm > 0, "{}", error());
    let call = |name: &str, args: &[i64]| {
        let n = unsafe { keel_wasm_call(wasm, c(name).as_ptr(), args.as_ptr(), args.len() as i64) };
        if n < 0 {
            return Err(error());
        }
        let mut out = [0i64; 4];
        let count = unsafe { keel_wasm_take(out.as_mut_ptr(), 4) };
        Ok(out[..count as usize].to_vec())
    };
    assert_eq!(call("add", &[2, 40]).unwrap(), [42]);
    assert_eq!(unsafe { keel_wasm_call_float(wasm, c("half").as_ptr(), [5.0].as_ptr(), 1) }, 1);
    let mut half = [0.0f64];
    assert_eq!(unsafe { keel_wasm_take_float(half.as_mut_ptr(), 1) }, 1);
    assert_eq!(half, [2.5]);
    assert!(call("half", &[5]).unwrap_err().contains("call_float"));
    assert!(call("add", &[1]).unwrap_err().contains("2 arguments"));
    assert!(call("add", &[i64::MAX, 0]).unwrap_err().contains("does not fit"));
    assert!(call("nothing", &[]).is_err());
    // A module that never returns is stopped, and the instance stays usable.
    assert!(call("spin", &[]).unwrap_err().contains("trapped"));
    assert_eq!(call("add", &[1, 1]).unwrap(), [2]);

    assert_eq!(keel_wasm_memory_size(wasm), 65536);
    assert_eq!(unsafe { keel_wasm_write(wasm, 10, b"keel".as_ptr(), 4) }, 0);
    let mut back = [0u8; 4];
    assert_eq!(unsafe { keel_wasm_read(wasm, 10, back.as_mut_ptr(), 4) }, 0);
    assert_eq!(&back, b"keel");
    assert_eq!(unsafe { keel_wasm_read(wasm, 65534, back.as_mut_ptr(), 4) }, -1);
    keel_native_release(wasm);

    assert_eq!(unsafe { keel_wasm_load(b"nope".as_ptr(), 4, 1 << 20, 1) }, -1);
    // Declared memory past the ceiling.
    assert_eq!(unsafe { keel_wasm_load(MODULE.as_ptr(), MODULE.len() as i64, 1000, 1) }, -1);
}

fn program(name: &str, args: &[&str]) -> i64 {
    let command = unsafe { keel_sys_command(c(name).as_ptr()) };
    for a in args {
        assert_eq!(unsafe { keel_sys_command_arg(command, c(a).as_ptr()) }, 0);
    }
    let process = keel_sys_spawn(command);
    assert!(process > 0, "{}", error());
    keel_native_release(command);
    process
}

fn output(process: i64) -> (String, String) {
    let mut out = (Vec::new(), Vec::new());
    loop {
        match keel_sys_read(process, 5000) {
            1 => out.0.extend(taken(keel_sys_length())),
            2 => out.1.extend(taken(keel_sys_length())),
            3 => break,
            other => panic!("{other}: {}", error()),
        }
    }
    (String::from_utf8(out.0).unwrap(), String::from_utf8(out.1).unwrap())
}

#[test]
#[cfg(unix)]
fn processes_pipe_and_report_their_status() {
    let p = program("sh", &["-c", "read line; echo \"got $line\"; echo \"$1\" >&2; exit 3", "sh", "a b;c"]);
    assert_eq!(keel_sys_wait(p, 0), -2);
    assert_eq!(unsafe { keel_sys_write(p, b"x\n".as_ptr(), 2) }, 0);
    assert_eq!(keel_sys_wait(p, 5000), 3);
    assert_eq!(output(p), ("got x\n".into(), "a b;c\n".into()));
    assert_eq!(keel_sys_kill(p), 0);
    keel_native_release(p);
    let sleeping = program("sleep", &["30"]);
    assert_eq!(keel_sys_kill(sleeping), 0);
    assert_eq!(keel_sys_wait(sleeping, 5000), 128 + 9);
    keel_native_release(sleeping);
    let missing = unsafe { keel_sys_command(c("keel-no-such-program").as_ptr()) };
    assert_eq!(keel_sys_spawn(missing), -1);
}

#[test]
fn files_watching_and_single_instance() {
    let dir = std::env::temp_dir().join(format!("keel-native-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = |p: &str| c(dir.join(p).to_str().unwrap());
    assert_eq!(unsafe { keel_sys_make_dir(path("a/b").as_ptr()) }, 0);
    let watcher = unsafe { keel_sys_watch(path("").as_ptr()) };
    assert_eq!(taken(keel_sys_changes(watcher, 0)), b"");
    assert_eq!(unsafe { keel_sys_write_atomic(path("a/b/one").as_ptr(), b"hello".as_ptr(), 5) }, 0);
    let changed = String::from_utf8(taken(keel_sys_changes(watcher, 5000))).unwrap();
    assert!(changed.ends_with("one"), "{changed}");
    let stat = |p: &str, field| unsafe { keel_sys_stat(path(p).as_ptr(), field) };
    assert_eq!((stat("a/b/one", 0), stat("a/b/one", 1), stat("a", 0), stat("zz", 0)), (1, 5, 2, 0));
    assert!(stat("a/b/one", 2) > 1_600_000_000_000);
    assert_eq!(unsafe { keel_sys_copy(path("a/b/one").as_ptr(), path("a/two").as_ptr()) }, 5);
    assert_eq!(unsafe { keel_sys_rename(path("a/two").as_ptr(), path("a/three").as_ptr()) }, 0);
    assert_eq!(unsafe { keel_sys_remove_all(path("a").as_ptr()) }, 0);
    assert!(String::from_utf8(taken(keel_sys_changes(watcher, 5000))).unwrap().contains("one"));
    keel_native_release(watcher);
    std::fs::remove_dir_all(&dir).unwrap();

    let name = c(&format!("test-{}", std::process::id()));
    let first = unsafe { keel_sys_single_instance(name.as_ptr()) };
    assert!(first > 0);
    assert_eq!(unsafe { keel_sys_single_instance(name.as_ptr()) }, 0);
    keel_native_release(first);
    let again = unsafe { keel_sys_single_instance(name.as_ptr()) };
    assert!(again > 0);
    keel_native_release(again);
    assert_eq!(unsafe { keel_sys_single_instance(c("../x").as_ptr()) }, -1);
}

#[test]
fn udp_datagrams_and_lookup() {
    let a = keel_net_udp_bind(0, 1);
    let b = keel_net_udp_bind(0, 1);
    assert_eq!(keel_net_udp_receive(b, 1), 0);
    let port = keel_net_udp_port(b);
    assert_eq!(unsafe { keel_net_udp_send(a, c("127.0.0.1").as_ptr(), port, b"ping".as_ptr(), 4) }, 0);
    assert_eq!(keel_net_udp_receive(b, 5000), 1, "{}", error());
    assert_eq!(taken(BYTES.with(|d| d.borrow().len() as i64)), b"ping");
    let from = unsafe { CStr::from_ptr(keel_net_udp_from(b)) }.to_str().unwrap().to_string();
    assert_eq!(from, format!("127.0.0.1:{}", keel_net_udp_port(a)));
    let found = String::from_utf8(taken(unsafe { keel_net_lookup(c("localhost").as_ptr()) })).unwrap();
    assert!(found.contains("127.0.0.1") || found.contains("::1"), "{found}");
    keel_native_release(a);
    keel_native_release(b);
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("keel-native-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn archives_round_trip_and_refuse_to_leave_their_directory() {
    let dir = scratch("archive");
    let source = dir.join("src");
    std::fs::create_dir_all(source.join("sub")).unwrap();
    std::fs::write(source.join("a.txt"), "alpha".repeat(100)).unwrap();
    std::fs::write(source.join("sub/b.bin"), [0u8, 1, 2]).unwrap();
    let path = |p: &std::path::Path| c(p.to_str().unwrap());
    for format in 0..3 {
        let (archive, out) = (dir.join(format!("a{format}")), dir.join(format!("out{format}")));
        assert_eq!(unsafe { keel_zip_archive_create(format, path(&source).as_ptr(), path(&archive).as_ptr()) }, 2, "{}", error());
        let listing = taken(unsafe { keel_zip_archive_read(format, path(&archive).as_ptr(), c("").as_ptr()) });
        assert_eq!(String::from_utf8(listing).unwrap(), "f\t500\ta.txt\nf\t3\tsub/b.bin");
        assert!(!out.exists(), "listing writes nothing");
        taken(unsafe { keel_zip_archive_read(format, path(&archive).as_ptr(), path(&out).as_ptr()) });
        assert_eq!(std::fs::read(out.join("sub/b.bin")).unwrap(), [0, 1, 2]);
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap().len(), 500);
    }
    // The same archives with a name that climbs out. The name is the same length, so only the
    // bytes of the name change (and, for TAR, its header checksum).
    for format in [0, 1] {
        let mut bytes = std::fs::read(dir.join(format!("a{format}"))).unwrap();
        for at in 0..bytes.len() - 5 {
            if &bytes[at..at + 5] == b"a.txt" {
                bytes[at..at + 5].copy_from_slice(b"../xy");
            }
        }
        let evil = dir.join(format!("evil{format}"));
        std::fs::write(&evil, &bytes).unwrap();
        let out = dir.join(format!("jail{format}/inner"));
        assert_eq!(unsafe { keel_zip_archive_read(format, path(&evil).as_ptr(), path(&out).as_ptr()) }, -1);
        assert!(error().contains("escapes"), "{}", error());
        assert!(!dir.join(format!("jail{format}/xy")).exists());
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn file_checksums_match_published_values() {
    let dir = scratch("checksum");
    let file = dir.join("abc");
    std::fs::write(&file, "abc").unwrap();
    let sum = |a| String::from_utf8(taken(unsafe { keel_crypto_checksum(a, c(file.to_str().unwrap()).as_ptr()) })).unwrap();
    assert_eq!(sum(0), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(sum(4), "352441c2");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_client_keeps_cookies_and_a_bare_request_does_not() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x", server.local_addr().unwrap());
    let seen = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for stream in server.incoming().take(3) {
            let mut stream = stream.unwrap();
            let mut buf = [0; 2048];
            let n = stream.read(&mut buf).unwrap();
            seen.push(String::from_utf8_lossy(&buf[..n]).to_lowercase());
            stream.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: id=7\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
        seen
    });
    let client = keel_net_client();
    let send = |request: i64| {
        assert!(keel_net_send(request) > 0, "{}", error());
    };
    let get = || unsafe { keel_net_client_request(client, c("GET").as_ptr(), c(&url).as_ptr()) };
    send(get());
    send(get());
    send(unsafe { keel_net_request(c("GET").as_ptr(), c(&url).as_ptr()) });
    let seen = seen.join().unwrap();
    assert!(!seen[0].contains("cookie:") && seen[1].contains("cookie: id=7") && !seen[2].contains("cookie:"), "{seen:?}");
}

#[cfg(unix)]
#[test]
fn processes_exchange_messages() {
    let name = c(&format!("test-{}", std::process::id()));
    let server = unsafe { keel_sys_ipc_listen(name.as_ptr()) };
    assert!(server > 0, "{}", error());
    assert_eq!(unsafe { keel_sys_ipc_listen(name.as_ptr()) }, -1, "a live socket is not taken over");
    let client = unsafe { keel_sys_ipc_connect(name.as_ptr()) };
    // The probe above connected and left; skip connections that are already closed.
    let accept = || loop {
        let connection = keel_sys_ipc_accept(server, 1000);
        assert!(connection > 0, "{}", error());
        if keel_sys_ipc_receive(connection, 1) != -1 {
            break connection;
        }
    };
    let connection = accept();
    assert_eq!(keel_sys_ipc_receive(connection, 1), -2);
    assert_eq!(unsafe { keel_sys_ipc_send(client, c("ping").as_ptr()) }, 0);
    assert_eq!(unsafe { keel_sys_ipc_send(client, c("two\nlines").as_ptr()) }, -1);
    assert_eq!(taken(keel_sys_ipc_receive(connection, 1000)), b"ping");
    keel_native_release(client);
    assert_eq!(keel_sys_ipc_receive(connection, 1000), -1);
    keel_native_release(connection);
    keel_native_release(server);
}

#[test]
fn logs_rotate_and_crash_reports_are_json() {
    let dir = scratch("log");
    let log = dir.join("app.log");
    let logger = unsafe { keel_sys_logger(c(log.to_str().unwrap()).as_ptr(), 2, 1, 1024, 2) };
    let big = c(&"x".repeat(400));
    assert_eq!(unsafe { keel_sys_log(logger, 1, c("t").as_ptr(), big.as_ptr()) }, 0);
    assert!(!log.exists(), "below the level");
    for _ in 0..12 {
        assert_eq!(unsafe { keel_sys_log(logger, 2, c("t").as_ptr(), big.as_ptr()) }, 0, "{}", error());
    }
    assert!(log.exists() && dir.join("app.log.1").exists() && dir.join("app.log.2").exists() && !dir.join("app.log.3").exists());
    let first: serde_json::Value = serde_json::from_str(std::fs::read_to_string(&log).unwrap().lines().next().unwrap()).unwrap();
    assert_eq!((first["level"].as_str(), first["component"].as_str()), (Some("info"), Some("t")));
    let report = taken(unsafe { keel_sys_crash_report(c(dir.to_str().unwrap()).as_ptr(), c("demo").as_ptr(), c("boom").as_ptr()) });
    let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(String::from_utf8(report).unwrap()).unwrap()).unwrap();
    assert_eq!((report["app"].as_str(), report["reason"].as_str()), (Some("demo"), Some("boom")));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_machine_reports_plausible_figures() {
    let total = keel_machine_number(0);
    let (available, resident) = (keel_machine_number(2), keel_machine_number(5));
    assert!(total > 1 << 28 && (0..=total).contains(&available) && (1 << 20..total).contains(&resident), "{total} {available} {resident}");
    assert!(keel_machine_number(6) > 1000);
    let (idle, ticks) = (keel_machine_number(7), keel_machine_number(8));
    assert!(idle > 0 && idle < ticks);
    assert!(!taken(keel_machine_text(2)).is_empty());
    let interfaces = String::from_utf8(taken(keel_machine_text(3))).unwrap();
    assert!(interfaces.lines().any(|l| l.starts_with("lo")), "no loopback interface");
    let (space, free) = unsafe { (keel_machine_disk(c("/").as_ptr(), 0), keel_machine_disk(c("/").as_ptr(), 1)) };
    assert!(space > 0 && (0..=space).contains(&free));
}
