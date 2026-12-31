//! HTTP and HTTPS requests.

use crate::*;
use std::io::Read;
use std::time::Duration;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Requests made through one client share its cookies, connections and proxy.
struct Client {
    agent: Mutex<ureq::Agent>,
}

fn agent(timeout: Duration, proxy: Option<ureq::Proxy>) -> ureq::Agent {
    // The body may take as long as it takes; `timeout` bounds connecting and each wait.
    let builder = ureq::AgentBuilder::new().timeout_connect(timeout).timeout_read(timeout).timeout_write(timeout);
    match proxy {
        Some(proxy) => builder.proxy(proxy).build(),
        None => builder.build(),
    }
}

#[no_mangle]
pub extern "C" fn keel_net_client() -> i64 {
    number(|| Ok(insert(Client { agent: Mutex::new(agent(DEFAULT_TIMEOUT, None)) })))
}

/// Send the client's later requests through `url`. Cookies collected so far are dropped.
#[no_mangle]
pub unsafe extern "C" fn keel_net_client_proxy(id: i64, url: *const c_char) -> i64 {
    unit(|| {
        let proxy = ureq::Proxy::new(text(url)?).map_err(|e| e.to_string())?;
        *lock(&get::<Client>(id)?.agent) = agent(DEFAULT_TIMEOUT, Some(proxy));
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_net_client_request(client: i64, method: *const c_char, url: *const c_char) -> i64 {
    number(|| {
        let shared = lock(&get::<Client>(client)?.agent).clone();
        let id = keel_net_request(method, url);
        if id < 0 {
            return Err(ERROR.with(|e| e.borrow().to_string_lossy().into_owned()));
        }
        *lock(&get::<Request>(id)?.agent) = Some(shared);
        Ok(id)
    })
}

struct Request {
    agent: Mutex<Option<ureq::Agent>>,
    method: String,
    url: String,
    parts: Mutex<(Vec<(String, String)>, Option<Vec<u8>>, Duration)>,
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Mutex<Box<dyn Read + Send + Sync>>,
}

#[no_mangle]
pub unsafe extern "C" fn keel_net_request(method: *const c_char, url: *const c_char) -> i64 {
    number(|| {
        let (method, url) = (text(method)?.to_ascii_uppercase(), text(url)?.to_string());
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(format!("not an http or https URL: {url}"));
        }
        Ok(insert(Request { agent: Mutex::new(None), method, url, parts: Mutex::new((Vec::new(), None, DEFAULT_TIMEOUT)) }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_net_request_header(id: i64, name: *const c_char, value: *const c_char) -> i64 {
    unit(|| {
        let (name, value) = (text(name)?, text(value)?);
        let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
        if name.is_empty() || !name.chars().all(token) || value.contains(['\r', '\n']) {
            return Err(format!("not a valid header: {name}"));
        }
        lock(&get::<Request>(id)?.parts).0.push((name.to_string(), value.to_string()));
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_net_request_body(id: i64, data: *const u8, len: i64) -> i64 {
    unit(|| {
        lock(&get::<Request>(id)?.parts).1 = Some(slice(data, len).to_vec());
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn keel_net_request_timeout(id: i64, ms: i64) -> i64 {
    unit(|| {
        lock(&get::<Request>(id)?.parts).2 = Duration::from_millis(ms.max(1) as u64);
        Ok(())
    })
}

/// Send, and wait for the response's headers. A status like 404 is a response, not a failure.
#[no_mangle]
pub extern "C" fn keel_net_send(id: i64) -> i64 {
    number(|| {
        let request = get::<Request>(id)?;
        let (headers, body, timeout) = lock(&request.parts).clone();
        let shared = lock(&request.agent).clone();
        let own = shared.is_none();
        let mut call = shared.unwrap_or_else(|| agent(timeout, None)).request(&request.method, &request.url);
        // A client's timeouts are its own; a request that asks for another gets it as a deadline.
        if !own && timeout != DEFAULT_TIMEOUT {
            call = call.timeout(timeout);
        }
        for (name, value) in &headers {
            call = call.set(name, value);
        }
        let result = match body {
            Some(body) => call.send_bytes(&body),
            None => call.call(),
        };
        let response = match result {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(e) => return Err(e.to_string()),
        };
        let headers = response
            .headers_names()
            .into_iter()
            .filter_map(|n| {
                let values = response.all(&n).join(", ");
                Some((n.to_ascii_lowercase(), values))
            })
            .collect();
        Ok(insert(Response { status: response.status(), headers, body: Mutex::new(response.into_reader()) }))
    })
}

#[no_mangle]
pub extern "C" fn keel_net_status(id: i64) -> i64 {
    number(|| Ok(get::<Response>(id)?.status as i64))
}

/// The header's value as bytes to take; `-1` when the response has no such header.
#[no_mangle]
pub unsafe extern "C" fn keel_net_header(id: i64, name: *const c_char) -> i64 {
    bytes(|| {
        let name = text(name)?.to_ascii_lowercase();
        let response = get::<Response>(id)?;
        response.headers.iter().find(|h| h.0 == name).map(|h| h.1.clone().into_bytes()).ok_or_else(|| format!("no header {name}"))
    })
}

/// Read some of the body; 0 at its end.
#[no_mangle]
pub unsafe extern "C" fn keel_net_read(id: i64, out: *mut u8, len: i64) -> i64 {
    number(|| {
        if out.is_null() || len <= 0 {
            return Err("empty buffer".into());
        }
        let response = get::<Response>(id)?;
        let out = std::slice::from_raw_parts_mut(out, len as usize);
        let mut body = lock(&response.body);
        body.read(out).map(|n| n as i64).map_err(|e| e.to_string())
    })
}

/// Write the rest of the body to a file, returning how many bytes that was.
#[no_mangle]
pub unsafe extern "C" fn keel_net_save(id: i64, path: *const c_char) -> i64 {
    number(|| {
        let path = text(path)?;
        let response = get::<Response>(id)?;
        let mut file = std::fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
        let mut body = lock(&response.body);
        std::io::copy(&mut *body, &mut file).map(|n| n as i64).map_err(|e| format!("{path}: {e}"))
    })
}
