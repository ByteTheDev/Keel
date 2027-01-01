//! The developer tools: the overlay, the inspector's snapshot, and the CDP-subset protocol
//! (`devtools_protocol.rs`) as a client sees it over a real socket.

#![cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]

mod common;

use common::*;
use rendrix_host::VNode;
use rendrix_runtime::devtools_protocol::{encode_png, DevtoolsServer};
use rendrix_runtime::session::Session;
use rendrix_runtime::{devtools, inspector};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::{connect, Message};

const CSS: &str = "body{margin:0} #box{width:120px;height:60px;margin:10px;border:2px solid rgb(0,0,0);padding:6px;background:rgb(255,0,0);color:rgb(255,255,255)} #btn{width:100px;height:40px}";

fn view(count: u32, typed: &str) -> VNode {
    el("body", [
        el("div#box", [t("hello")]).a("style", "color: rgb(1, 2, 3)").a("data-k", "v"),
        el("button#btn", [t(&format!("count={count}"))]).on("click"),
        el("input#inp", []).on("input"),
        el("div#echo", [t(typed)]),
    ])
}

/// What the application under test does with its events: counts clicks (logging enough to
/// overflow the console's ring) and shows what was typed.
struct TestApp {
    count: u32,
    typed: String,
}

impl TestApp {
    fn run(&mut self, s: &mut Session) {
        let events = events(s);
        if events.is_empty() {
            return;
        }
        for event in events {
            match event.kind.as_str() {
                "click" => {
                    self.count += 1;
                    let mut host = s.app.host.borrow_mut();
                    for i in 0..2050 {
                        host.log("debug", format!("spam-{i}"));
                    }
                    host.log("log", "after-drain".into());
                }
                "input" => self.typed = event.value.clone(),
                _ => {}
            }
        }
        commit(s, view(self.count, &self.typed));
    }
}

fn spawn_session_server() -> (u16, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let server = DevtoolsServer::start(0, "proto-test", "Proto Test").unwrap();
    let port = server.port();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let handle = thread::spawn(move || {
        let mut server = server;
        let mut app = TestApp { count: 0, typed: String::new() };
        let mut session = session(CSS, view(0, ""));
        session.name = "proto-test".into();
        for (level, message) in [("log", "boot-log"), ("warn", "boot-warn"), ("error", "boot-err")] {
            session.app.host.borrow_mut().log(level, message.into());
        }
        while !thread_stop.load(Ordering::SeqCst) {
            let out = server.poll(&mut session, &mut |_| {
                // A 2x2 image proves the capture path without a GPU.
                let px = [255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
                encode_png(&px, 2, 2)
            });
            if out.close_requested {
                break;
            }
            app.run(&mut session);
            session.frame();
            thread::sleep(Duration::from_millis(5));
        }
    });
    (port, stop, handle)
}

fn http_raw(port: u16, req: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    stream.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    out
}

fn http_body(resp: &str) -> &str {
    resp.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("")
}

struct Client {
    ws: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>,
    next_id: u64,
    events: Vec<Value>,
}

impl Client {
    fn connect(port: u16) -> Self {
        let url = format!("ws://127.0.0.1:{port}/devtools/page/1");
        let (mut ws, _) = connect(url).expect("ws connect");
        match ws.get_mut() {
            tungstenite::stream::MaybeTlsStream::Plain(s) => {
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            }
            _ => unreachable!(),
        }
        Self { ws, next_id: 1, events: Vec::new() }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        self.ws.send(Message::Text(msg.into())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match self.ws.read().unwrap() {
                Message::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v.get("id").and_then(Value::as_u64) == Some(id) {
                        return v;
                    }
                    self.events.push(v);
                }
                Message::Close(_) => panic!("connection closed waiting for {method}"),
                _ => {}
            }
        }
        panic!("timed out waiting for response to {method}");
    }

    fn wait_for(&mut self, what: &str, matches: impl Fn(&Value) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        if self.events.iter().any(&matches) {
            return;
        }
        while Instant::now() < deadline {
            if let Message::Text(t) = self.ws.read().unwrap() {
                let v: Value = serde_json::from_str(&t).unwrap();
                if matches(&v) {
                    return;
                }
                self.events.push(v);
            }
        }
        panic!("timed out waiting for {what}");
    }

    fn send_raw_text(&mut self, raw: &str) -> Value {
        self.ws.send(Message::Text(raw.to_string().into())).unwrap();
        loop {
            if let Message::Text(t) = self.ws.read().unwrap() {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v.get("id").is_some() {
                    return v;
                }
                self.events.push(v);
            }
        }
    }

    fn node(&mut self, selector: &str) -> u64 {
        self.call("DOM.querySelector", json!({ "selector": selector }))["result"]["nodeId"].as_u64().unwrap()
    }

    fn html(&mut self, selector: &str) -> String {
        let id = self.node(selector);
        self.call("DOM.getOuterHTML", json!({ "nodeId": id }))["result"]["outerHTML"].as_str().unwrap().to_string()
    }
}

#[test]
fn discovery_and_security_guards() {
    let (port, stop, handle) = spawn_session_server();

    let ver = http_raw(port, &format!("GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"));
    assert!(ver.starts_with("HTTP/1.1 200 OK"), "{ver}");
    let vj: Value = serde_json::from_str(http_body(&ver)).unwrap();
    assert_eq!(vj["Protocol-Version"], "1.3");
    assert_eq!(vj["webSocketDebuggerUrl"], format!("ws://127.0.0.1:{port}/devtools/page/1"));

    let list = http_raw(port, &format!("GET /json/list HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"));
    assert!(list.starts_with("HTTP/1.1 200 OK"), "{list}");
    let lj: Value = serde_json::from_str(http_body(&list)).unwrap();
    assert_eq!(lj[0]["title"], "Proto Test");
    assert_eq!(lj[0]["type"], "page");

    // Non-loopback Host header rejected (DNS rebinding guard)
    let bad_host = http_raw(port, "GET /json/list HTTP/1.1\r\nHost: evil.example\r\n\r\n");
    assert!(bad_host.starts_with("HTTP/1.1 403 Forbidden"), "{bad_host}");

    let upgrade = |path: &str, origin: &str| {
        let origin = if origin.is_empty() { String::new() } else { format!("Origin: {origin}\r\n") };
        http_raw(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{origin}Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"),
        )
    };
    // Cross-origin and spoofed-subdomain upgrades rejected
    for origin in ["https://evil.example", "http://localhost.evil.com"] {
        let response = upgrade("/devtools/page/1", origin);
        assert!(response.starts_with("HTTP/1.1 403 Forbidden"), "{response}");
    }
    let bad_path = upgrade("/nope", "");
    assert!(bad_path.starts_with("HTTP/1.1 404 Not Found"), "{bad_path}");
    let good_origin = upgrade("/devtools/page/1", "http://127.0.0.1:9999");
    assert!(good_origin.starts_with("HTTP/1.1 101 Switching Protocols"), "{good_origin}");
    // The accept value of RFC 6455's own example.
    assert!(good_origin.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{good_origin}");

    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
}

#[test]
fn cdp_runtime_dom_css_input_page_overlay_and_rendrix_extensions() {
    let (port, stop, handle) = spawn_session_server();
    let mut c = Client::connect(port);

    // Runtime.enable replays startup console entries; Log.enable replays warn/error.
    assert_eq!(c.call("Runtime.enable", json!({}))["result"], json!({}));
    let texts: Vec<&str> = c
        .events
        .iter()
        .filter(|e| e["method"] == "Runtime.consoleAPICalled")
        .filter_map(|e| e["params"]["args"][0]["value"].as_str())
        .collect();
    for wanted in ["boot-log", "boot-warn", "boot-err"] {
        assert!(texts.contains(&wanted), "{texts:?}");
    }
    c.events.clear();
    assert_eq!(c.call("Log.enable", json!({}))["result"], json!({}));
    assert!(c.events.iter().any(|e| e["method"] == "Log.entryAdded" && e["params"]["entry"]["level"] == "error"));
    c.events.clear();

    // There is no script engine to evaluate in.
    assert_eq!(c.call("Runtime.evaluate", json!({ "expression": "1" }))["error"]["code"], -32601);

    // DOM domain
    c.call("DOM.enable", json!({}));
    let doc = c.call("DOM.getDocument", json!({ "depth": -1 }));
    assert_eq!(doc["result"]["root"]["nodeType"], 9);
    let box_id = c.node("#box");
    assert!(box_id >= 1);
    let all_ids = c.call("DOM.querySelectorAll", json!({ "selector": "div, button" }))["result"]["nodeIds"].as_array().unwrap().len();
    assert_eq!(all_ids, 3);
    let desc = c.call("DOM.describeNode", json!({ "nodeId": box_id, "depth": 0 }));
    assert_eq!(desc["result"]["node"]["localName"], "div");
    assert!(c.html("#box").contains("hello"));

    // Box model quads (margin=10, border=2, padding=6, width=120, height=60)
    let bm = c.call("DOM.getBoxModel", json!({ "nodeId": box_id }))["result"]["model"].clone();
    assert_eq!(bm["border"][0], 10.0, "{bm}");
    assert_eq!(bm["border"][1], 10.0, "{bm}");
    assert_eq!(bm["margin"][0], 0.0, "{bm}");
    assert_eq!(bm["margin"][1], 0.0, "{bm}");
    assert_eq!(bm["padding"][0], 12.0, "{bm}");
    assert_eq!(bm["content"][0], 18.0, "{bm}");

    let hit = c.call("DOM.getNodeForLocation", json!({ "x": 30, "y": 30 }))["result"]["nodeId"].as_u64().unwrap();
    assert_eq!(hit, box_id);

    // Attribute mutation + DOM.documentUpdated event
    c.events.clear();
    c.call("DOM.setAttributeValue", json!({ "nodeId": box_id, "name": "data-k", "value": "updated" }));
    assert!(c.html("#box").contains("data-k=\"updated\""));
    c.wait_for("DOM.documentUpdated", |e| e["method"] == "DOM.documentUpdated");
    c.call("DOM.removeAttribute", json!({ "nodeId": box_id, "name": "data-k" }));
    assert!(!c.html("#box").contains("data-k"));

    // CSS domain
    let comp = c.call("CSS.getComputedStyleForNode", json!({ "nodeId": box_id }))["result"]["computedStyle"].clone();
    assert!(comp.as_array().unwrap().iter().any(|p| p["name"] == "display" && p["value"] == "block"), "{comp}");
    assert!(comp.as_array().unwrap().iter().any(|p| p["name"] == "color" && p["value"] == "rgb(1, 2, 3)"), "{comp}");
    let inline = c.call("CSS.getInlineStylesForNode", json!({ "nodeId": box_id }))["result"]["inlineStyle"].clone();
    assert!(inline["cssProperties"].as_array().unwrap().iter().any(|p| p["name"] == "color"));

    // Input domain: click the button and type into the focused input
    let btn_id = c.node("#btn");
    let quad = c.call("DOM.getBoxModel", json!({ "nodeId": btn_id }))["result"]["model"]["border"].clone();
    let x = (quad[0].as_f64().unwrap() + quad[2].as_f64().unwrap()) / 2.0;
    let y = (quad[1].as_f64().unwrap() + quad[5].as_f64().unwrap()) / 2.0;
    c.events.clear();
    c.call("Input.dispatchMouseEvent", json!({ "type": "mousePressed", "x": x, "y": y, "button": "left" }));
    c.call("Input.dispatchMouseEvent", json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left" }));
    // Live console streaming survives the ring draining (more than 2000 entries at once).
    c.wait_for("after-drain", |e| e["method"] == "Runtime.consoleAPICalled" && e["params"]["args"][0]["value"] == "after-drain");
    assert!(c.html("#btn").contains("count=1"));
    c.events.clear();

    let inp_id = c.node("#inp");
    c.call("DOM.focus", json!({ "nodeId": inp_id }));
    c.call("Input.insertText", json!({ "text": "hi!" }));
    c.call("Input.dispatchKeyEvent", json!({ "type": "keyDown", "key": "a", "code": "KeyA", "text": "a" }));
    c.call("Input.dispatchKeyEvent", json!({ "type": "keyUp", "key": "a", "code": "KeyA" }));
    assert!(c.html("#echo").contains("hi!a"), "{}", c.html("#echo"));

    // Page domain
    let metrics = c.call("Page.getLayoutMetrics", json!({}))["result"].clone();
    assert_eq!(metrics["layoutViewport"]["clientWidth"], 400.0);
    let shot = c.call("Page.captureScreenshot", json!({}))["result"]["data"].as_str().unwrap().to_string();
    assert_eq!(&rendrix_host::host::base64_decode(&shot).unwrap()[..4], b"\x89PNG");

    // Overlay + Rendrix extensions
    let snap = c.call("Rendrix.getSnapshot", json!({}))["result"].clone();
    assert_eq!(snap["app"], "proto-test");
    assert!(snap["stats"]["frames"].as_u64().unwrap() >= 1);
    let stats = c.call("Rendrix.getStats", json!({}))["result"].clone();
    assert!(stats["node_count"].as_u64().unwrap() > 4, "{stats}");
    c.call("Overlay.enable", json!({}));
    c.call("Overlay.highlightNode", json!({ "nodeId": box_id }));
    let ov = c.call("Rendrix.overlay.state", json!({}))["result"].clone();
    assert_eq!(ov["visible"], true);
    assert!(ov["selected"].as_str().unwrap().contains("div#box"), "{ov}");
    c.call("Overlay.hideHighlight", json!({}));
    assert_eq!(c.call("Rendrix.overlay.state", json!({}))["result"]["visible"], false);

    // Error handling
    assert_eq!(c.send_raw_text("{bad json")["error"]["code"], -32700);
    assert_eq!(c.call("Nope.missing", json!({}))["error"]["code"], -32601);
    assert_eq!(c.call("DOM.getOuterHTML", json!({ "nodeId": 999999 }))["error"]["code"], -32602);

    // Ping/Pong + large (> 70 KiB) message framing
    c.ws.send(Message::Ping(vec![1, 2, 3].into())).unwrap();
    loop {
        if let Message::Pong(p) = c.ws.read().unwrap() {
            assert_eq!(p.as_ref(), &[1, 2, 3]);
            break;
        }
    }
    let big = "a".repeat(70_000);
    c.call("DOM.setAttributeValue", json!({ "nodeId": box_id, "name": "data-big", "value": big }));
    assert!(c.html("#box").contains(&big));

    assert_eq!(c.call("Rendrix.close", json!({}))["result"]["ok"], true);
    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
}

#[test]
fn graphics_are_measured_only_while_someone_asks() {
    if rendrix_gfx::GpuContext::headless().is_err() {
        return;
    }
    let server = DevtoolsServer::start(0, "g", "g").unwrap();
    let port = server.port();
    let app = thread::spawn(move || {
        let mut server = server;
        let ctx = rendrix_gfx::GpuContext::headless().unwrap();
        let mut renderer = rendrix_gfx::Renderer::new(ctx.device.clone(), ctx.queue.clone(), wgpu::TextureFormat::Rgba8Unorm);
        let mut session = session(CSS, view(0, ""));
        session.app.attach_gpu(ctx);
        loop {
            let out = server.poll(&mut session, &mut |s| {
                s.finish_frame();
                renderer.set_timing(s.measure_gpu);
                let pixels = {
                    let engine = s.engine.borrow();
                    let mut text = engine.text_borrow();
                    renderer.render_to_rgba(engine.display_list(), &mut text, (200, 200), 1.0)
                };
                s.observe(Some((renderer.frame_stats(), renderer.texture_bytes())));
                encode_png(&pixels, 200, 200)
            });
            if out.close_requested {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    });
    let mut c = Client::connect(port);
    let g = c.call("Rendrix.getGraphics", json!({}))["result"].clone();
    assert!(g["adapter"]["backend"].is_string() && g["memory"]["budget"].as_u64().unwrap() > 0, "{g}");
    assert!(g["frame"].is_null(), "nothing is measured before somebody asks");
    c.call("Page.captureScreenshot", json!({}));
    let g = c.call("Rendrix.getGraphics", json!({ "measure": false }))["result"].clone();
    assert!(g["frame"]["draws"].as_u64().unwrap() >= 1 && g["frame"]["passes"].as_u64().unwrap() >= 1, "{g}");
    c.call("Page.captureScreenshot", json!({}));
    assert!(c.call("Rendrix.getGraphics", json!({ "measure": false }))["result"]["frame"].is_null());
    c.call("Rendrix.close", json!({}));
    app.join().unwrap();
}

#[test]
fn fragmented_websocket_text_frame_reassembles() {
    let (port, stop, handle) = spawn_session_server();
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let req = format!(
        "GET /devtools/page/1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut hdr = Vec::new();
    let mut b = [0u8; 1];
    while !hdr.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        hdr.push(b[0]);
    }
    assert!(String::from_utf8_lossy(&hdr).starts_with("HTTP/1.1 101"));

    let write_masked = |stream: &mut TcpStream, first_byte: u8, payload: &[u8]| {
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        stream.write_all(&[first_byte, 0x80 | (payload.len() as u8)]).unwrap();
        stream.write_all(&mask).unwrap();
        let masked: Vec<u8> = payload.iter().enumerate().map(|(i, v)| v ^ mask[i & 3]).collect();
        stream.write_all(&masked).unwrap();
    };
    let full = r#"{"id":7,"method":"Rendrix.getStats"}"#;
    let (p1, p2) = full.split_at(12);
    write_masked(&mut s, 0x01, p1.as_bytes()); // Text, FIN=0
    write_masked(&mut s, 0x80, p2.as_bytes()); // Continuation, FIN=1

    let mut frame_hdr = [0u8; 2];
    s.read_exact(&mut frame_hdr).unwrap();
    let len = match frame_hdr[1] & 0x7f {
        126 => {
            let mut ext = [0u8; 2];
            s.read_exact(&mut ext).unwrap();
            u16::from_be_bytes(ext) as usize
        }
        n => n as usize,
    };
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).unwrap();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["id"], 7);
    assert_eq!(v["result"]["app"], "proto-test");

    stop.store(true, Ordering::SeqCst);
    handle.join().unwrap();
}

#[test]
fn server_drop_disconnects_unpolled_clients_and_partial_frames() {
    let server = DevtoolsServer::start(0, "test", "test").unwrap();
    let mut http = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
    http.write_all(b"GET /json HTTP/1.1\r\n").unwrap();
    http.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut client = Client::connect(server.port());
    let tungstenite::stream::MaybeTlsStream::Plain(ws) = client.ws.get_mut() else { unreachable!() };
    ws.write_all(&[0x81, 0x85, 1]).unwrap();
    drop(server);
    for stream in [&mut http, ws] {
        let mut buf = Vec::new();
        if let Err(e) = stream.read_to_end(&mut buf) {
            assert!(!matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
        }
    }
}

#[test]
fn inspector_snapshot_shape() {
    let mut s = session(CSS, view(0, "hi"));
    s.app.host.borrow_mut().log("error", "boom-inspect".into());
    let snap = inspector::snapshot(&s);
    assert_eq!(snap["app"], "it");
    assert_eq!(snap["viewport"]["width"], 400.0);
    assert!(snap["stats"]["frames"].as_u64().unwrap() >= 1, "{snap}");
    for key in ["restyles", "layouts", "last_style_micros", "last_layout_micros", "shape_count", "cache_hits", "cache_len"] {
        assert!(snap["stats"][key].is_number(), "stats.{key} present: {snap}");
    }
    assert!(snap["display_items"].as_u64().unwrap() > 0, "display list non-empty");
    assert!(snap["node_count"].as_u64().unwrap() >= 5);
    let echo = snap["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "echo").expect("node table has #echo");
    assert_eq!(echo["tag"], "div");
    assert!(echo["rect"].is_array(), "#echo has a layout rect");
    assert_eq!(echo["display"], "block");
    assert!(snap["recent_errors"].as_array().unwrap().iter().any(|e| e["message"] == "boom-inspect"), "{snap}");
}

fn panel_state(s: &mut Session) -> Value {
    s.frame();
    s.with_devtools(|d, s| d.state(s)).unwrap()
}

fn click_text(s: &mut Session, text: &str) {
    let node = {
        let e = s.engine.borrow();
        e.doc
            .depth_first(e.doc.root())
            .into_iter()
            .find(|&n| e.doc.tag(n) == Some("div") && e.doc.text_content(n) == text)
            .unwrap_or_else(|| panic!("no element reads {text:?}"))
    };
    let (x, y) = s.center_of(node).unwrap();
    s.pointer_down(x, y, 0);
    s.pointer_up(x, y, 0);
    s.frame();
}

#[test]
fn the_overlay_picks_elements_without_the_application_noticing() {
    let mut s = session_sized(CSS, view(0, ""), (800, 600));
    s.devtools = Some(Box::<devtools::Devtools>::default());
    assert_eq!(panel_state(&mut s)["installed"], false, "nothing is added until it is opened");
    assert!(!exists(&s, "#__rendrix-devtools"));

    s.key_down(press("F12"));
    let open = panel_state(&mut s);
    assert_eq!(open["visible"], true, "{open}");
    assert_eq!(open["hasSnapshot"], true);
    assert!(exists(&s, "#__rendrix-devtools") && s.measure_gpu);
    // The panel fits the window, however short the application's page is.
    let node = id(&s, "#__rendrix-devtools > div:nth-child(2)");
    let [x, y, w, h] = s.engine.borrow().element_rect(node).unwrap();
    assert!(x >= 0.0 && x + w <= 800.0 && y + h <= 600.0 && h > 200.0, "{x} {y} {w} {h}");
    log(&mut s);

    // Picking: the click selects, and the button under it hears nothing.
    click_text(&mut s, "Pick");
    assert_eq!(panel_state(&mut s)["picking"], true);
    let (x, y) = center(&mut s, "#btn");
    s.pointer_move(x, y);
    assert_eq!(panel_state(&mut s)["hovered"], "button#btn");
    log(&mut s);
    click(&mut s, "#btn");
    let picked = panel_state(&mut s);
    assert_eq!(picked["selected"], "button#btn", "{picked}");
    assert_eq!(picked["picking"], false);
    assert!(log(&mut s).iter().all(|e| !e.starts_with("click")), "the application saw the picking click");
    let text = text_of(&s, "#__rendrix-devtools");
    assert!(text.contains("button#btn") && text.contains("box model") && text.contains("display: "), "{text}");

    // The application's view can change underneath the panel.
    commit(&mut s, view(5, "later"));
    assert_eq!(text_of(&s, "#btn"), "count=5");
    assert!(exists(&s, "#__rendrix-devtools"));

    // With picking off, the application is clickable again.
    click(&mut s, "#btn");
    assert!(log(&mut s).iter().any(|e| e.starts_with("click")));

    click_text(&mut s, "Close");
    assert_eq!(panel_state(&mut s)["visible"], false);
    assert!(!s.measure_gpu);
    s.key_down(with(rendrix_runtime::session::Mods { ctrl: true, shift: true, ..Default::default() }, "I"));
    assert_eq!(panel_state(&mut s)["visible"], true);
    s.key_down(press("Escape"));
    assert_eq!(panel_state(&mut s)["visible"], false);
}
