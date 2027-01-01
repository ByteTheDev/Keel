//! UDP datagrams and name lookup.

use crate::*;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::Duration;

struct Socket {
    socket: UdpSocket,
    from: Mutex<String>,
}

#[no_mangle]
pub extern "C" fn keel_net_udp_bind(port: i64, local: i64) -> i64 {
    number(|| {
        let port = u16::try_from(port).map_err(|_| "not a port number".to_string())?;
        let host = if local != 0 { "127.0.0.1" } else { "0.0.0.0" };
        let socket = UdpSocket::bind((host, port)).map_err(|e| format!("bind {host}:{port}: {e}"))?;
        Ok(insert(Socket { socket, from: Mutex::default() }))
    })
}

#[no_mangle]
pub extern "C" fn keel_net_udp_port(id: i64) -> i64 {
    number(|| Ok(get::<Socket>(id)?.socket.local_addr().map_err(|e| e.to_string())?.port() as i64))
}

#[no_mangle]
pub unsafe extern "C" fn keel_net_udp_send(id: i64, host: *const c_char, port: i64, data: *const u8, len: i64) -> i64 {
    unit(|| {
        let port = u16::try_from(port).map_err(|_| "not a port number".to_string())?;
        let host = text(host)?;
        let socket = get::<Socket>(id)?;
        socket.socket.send_to(slice(data, len), (host, port)).map(drop).map_err(|e| format!("{host}:{port}: {e}"))
    })
}

/// 1 when a datagram arrived within `timeout_ms` (negative waits), 0 when none did. Its bytes are
/// then there to take and `keel_net_udp_from` says who sent it.
#[no_mangle]
pub extern "C" fn keel_net_udp_receive(id: i64, timeout_ms: i64) -> i64 {
    number(|| {
        let socket = get::<Socket>(id)?;
        let timeout = (timeout_ms >= 0).then(|| Duration::from_millis(timeout_ms.max(1) as u64));
        socket.socket.set_read_timeout(timeout).map_err(|e| e.to_string())?;
        let mut buf = vec![0; 65536];
        match socket.socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                buf.truncate(n);
                *lock(&socket.from) = from.to_string();
                BYTES.with(|b| *b.borrow_mut() = buf);
                Ok(1)
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(0),
            Err(e) => Err(e.to_string()),
        }
    })
}

#[no_mangle]
pub extern "C" fn keel_net_udp_from(id: i64) -> *const c_char {
    let from = get::<Socket>(id).map(|s| lock(&s.from).clone()).unwrap_or_default();
    TEXT.with(|t| {
        *t.borrow_mut() = c_string(&from);
        t.borrow().as_ptr()
    })
}

/// The addresses of a host name, one to a line.
#[no_mangle]
pub unsafe extern "C" fn keel_net_lookup(host: *const c_char) -> i64 {
    bytes(|| {
        let host = text(host)?;
        let mut found: Vec<String> = (host, 0).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.map(|a| a.ip().to_string()).collect();
        found.dedup();
        Ok(found.join("\n").into_bytes())
    })
}

#[no_mangle]
pub extern "C" fn keel_native_adopt_udp(id: i64) -> i64 {
    id
}
#[no_mangle]
pub extern "C" fn keel_native_id_udp(handle: i64) -> i64 {
    handle
}
