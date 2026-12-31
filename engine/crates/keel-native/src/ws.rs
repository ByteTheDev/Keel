//! WebSockets (RFC 6455), client and server, over plain TCP or TLS.
//!
//! Each connection has a thread that owns the socket, so a message can be sent while another
//! thread waits to receive one.

use crate::*;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, TryRecvError, TrySendError};
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

const HANDSHAKE: Duration = Duration::from_secs(30);
/// How long a connection's thread waits for data before looking for something to send.
const TICK: Duration = Duration::from_millis(10);
/// Messages received and not yet read; past this the connection stops reading.
const QUEUE: usize = 256;

enum Incoming {
    Text(Vec<u8>),
    Binary(Vec<u8>),
    Closed,
}

struct Socket {
    out: Mutex<Sender<Message>>,
    incoming: Mutex<(Receiver<Incoming>, bool)>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = lock(&self.out).send(Message::Close(None));
    }
}

struct Server {
    listener: TcpListener,
}

fn serve<S: Read + Write + Send + 'static>(mut ws: WebSocket<S>) -> i64 {
    let (out, outgoing) = channel::<Message>();
    let (arrived, incoming) = sync_channel(QUEUE);
    std::thread::spawn(move || {
        let mut held: Option<Incoming> = None;
        let mut closing = false;
        let would_block = |e: &tungstenite::Error| matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut));
        loop {
            loop {
                match outgoing.try_recv() {
                    Ok(message) => {
                        closing |= message.is_close();
                        match ws.send(message) {
                            Ok(()) => {}
                            Err(e) if would_block(&e) => {}
                            Err(_) => closing = true,
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        closing = true;
                        break;
                    }
                }
            }
            if let Some(message) = held.take() {
                match arrived.try_send(message) {
                    Ok(()) => {}
                    Err(TrySendError::Full(message)) => {
                        held = Some(message);
                        std::thread::sleep(TICK);
                        if closing {
                            return;
                        }
                        continue;
                    }
                    Err(TrySendError::Disconnected(_)) => closing = true,
                }
            }
            match ws.read() {
                Ok(Message::Text(t)) => held = Some(Incoming::Text(t.as_bytes().to_vec())),
                Ok(Message::Binary(b)) => held = Some(Incoming::Binary(b.to_vec())),
                Ok(_) => {}
                Err(e) if would_block(&e) => {
                    let _ = ws.flush();
                    // A peer that never answers a close is not waited for.
                    if closing {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = arrived.send(Incoming::Closed);
    });
    insert(Socket { out: Mutex::new(out), incoming: Mutex::new((incoming, false)) })
}

fn address(url: &str) -> Result<(String, u16), String> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("not a ws or wss URL: {url}"))?;
    let default = match scheme {
        "ws" => 80,
        "wss" => 443,
        _ => return Err(format!("not a ws or wss URL: {url}")),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port.parse().map_err(|_| format!("bad port in {url}"))?),
        _ => (authority, default),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return Err(format!("no host in {url}"));
    }
    Ok((host.to_string(), port))
}

#[no_mangle]
pub unsafe extern "C" fn keel_net_ws_connect(url: *const c_char) -> i64 {
    number(|| {
        let url = text(url)?;
        let (host, port) = address(url)?;
        let mut last = format!("{host} has no address");
        let mut stream = None;
        for at in (host.as_str(), port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))? {
            match TcpStream::connect_timeout(&at, HANDSHAKE) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = e.to_string(),
            }
        }
        let stream = stream.ok_or(last)?;
        stream.set_read_timeout(Some(HANDSHAKE)).map_err(|e| e.to_string())?;
        stream.set_write_timeout(Some(HANDSHAKE)).map_err(|e| e.to_string())?;
        // Choose the TLS implementation once, whatever else the program links.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (ws, _) = tungstenite::client_tls(url, stream).map_err(|e| e.to_string())?;
        if matches!(ws.get_ref(), MaybeTlsStream::Plain(_)) && url.starts_with("wss:") {
            return Err("TLS was not negotiated".into());
        }
        // Set on the socket being read: Windows does not carry it over from a cloned handle.
        let socket = match ws.get_ref() {
            MaybeTlsStream::Plain(s) => s,
            MaybeTlsStream::Rustls(s) => s.get_ref(),
            _ => return Err("unsupported TLS stream".into()),
        };
        socket.set_read_timeout(Some(TICK)).map_err(|e| e.to_string())?;
        Ok(serve(ws))
    })
}

/// Listen for WebSocket connections; `local` accepts only from this machine.
#[no_mangle]
pub extern "C" fn keel_net_ws_listen(port: i64, local: i64) -> i64 {
    number(|| {
        let port = u16::try_from(port).map_err(|_| "not a port number".to_string())?;
        let host = if local != 0 { "127.0.0.1" } else { "0.0.0.0" };
        let listener = TcpListener::bind((host, port)).map_err(|e| format!("listen {host}:{port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(insert(Server { listener }))
    })
}

#[no_mangle]
pub extern "C" fn keel_net_ws_port(id: i64) -> i64 {
    number(|| Ok(get::<Server>(id)?.listener.local_addr().map_err(|e| e.to_string())?.port() as i64))
}

/// The next connection's handle, or 0 if none arrived within `timeout_ms` (negative waits).
#[no_mangle]
pub extern "C" fn keel_net_ws_accept(id: i64, timeout_ms: i64) -> i64 {
    number(|| {
        let server = get::<Server>(id)?;
        let started = Instant::now();
        loop {
            match server.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
                    stream.set_read_timeout(Some(HANDSHAKE)).map_err(|e| e.to_string())?;
                    stream.set_write_timeout(Some(HANDSHAKE)).map_err(|e| e.to_string())?;
                    let ws = tungstenite::accept(stream).map_err(|e| format!("handshake: {e}"))?;
                    ws.get_ref().set_read_timeout(Some(TICK)).map_err(|e| e.to_string())?;
                    return Ok(serve(ws));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if timeout_ms >= 0 && started.elapsed() >= Duration::from_millis(timeout_ms as u64) {
                        return Ok(0);
                    }
                    std::thread::sleep(TICK);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_net_ws_send(id: i64, data: *const u8, len: i64, binary: i64) -> i64 {
    unit(|| {
        let data = slice(data, len).to_vec();
        let message = if binary != 0 {
            Message::Binary(data.into())
        } else {
            Message::Text(String::from_utf8(data).map_err(|_| "text messages are UTF-8".to_string())?.into())
        };
        let socket = get::<Socket>(id)?;
        let sent = lock(&socket.out).send(message);
        sent.map_err(|_| "the connection is closed".to_string())
    })
}

/// Wait up to `timeout_ms` (negative: as long as it takes). 0 nothing yet, 1 text, 2 binary,
/// 3 closed. A message's bytes are then there to take.
#[no_mangle]
pub extern "C" fn keel_net_ws_receive(id: i64, timeout_ms: i64) -> i64 {
    number(|| {
        let socket = get::<Socket>(id)?;
        let mut incoming = lock(&socket.incoming);
        if incoming.1 {
            return Ok(3);
        }
        let next = if timeout_ms < 0 {
            incoming.0.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            incoming.0.recv_timeout(Duration::from_millis(timeout_ms as u64))
        };
        let (kind, data) = match next {
            Ok(Incoming::Text(data)) => (1, data),
            Ok(Incoming::Binary(data)) => (2, data),
            Ok(Incoming::Closed) | Err(RecvTimeoutError::Disconnected) => {
                incoming.1 = true;
                (3, Vec::new())
            }
            Err(RecvTimeoutError::Timeout) => (0, Vec::new()),
        };
        BYTES.with(|b| *b.borrow_mut() = data);
        Ok(kind)
    })
}

/// How long the message `keel_net_ws_receive` left is.
#[no_mangle]
pub extern "C" fn keel_net_ws_length() -> i64 {
    BYTES.with(|b| b.borrow().len() as i64)
}

/// Say goodbye. Messages still arriving can be received until it reports closed.
#[no_mangle]
pub extern "C" fn keel_net_ws_close(id: i64) -> i64 {
    unit(|| {
        let socket = get::<Socket>(id)?;
        let _ = lock(&socket.out).send(Message::Close(None));
        Ok(())
    })
}
