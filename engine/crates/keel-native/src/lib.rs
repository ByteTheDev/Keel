//! The C interface behind Keel's `net`, `crypto` and `compress` modules.
//!
//! Strings come in NUL-terminated and borrowed. A call returns a number; `-1` means it failed and
//! [`keel_native_error`] says why. A call that produces bytes returns how many there are, and
//! the caller collects them with `..._take` on the same thread.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

mod archive;
mod compress;
mod crypto;
mod http;
mod integration;
mod logging;
mod machine;
mod system;
mod update;
mod udp;
mod wasm;
mod ws;

thread_local! {
    static ERROR: RefCell<CString> = RefCell::default();
    static TEXT: RefCell<CString> = RefCell::default();
    static BYTES: RefCell<Vec<u8>> = RefCell::default();
}

fn c_string(s: &str) -> CString {
    CString::new(s.replace('\0', "\\0")).expect("NUL removed")
}

fn number(f: impl FnOnce() -> Result<i64, String>) -> i64 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            ERROR.with(|slot| *slot.borrow_mut() = c_string(&e));
            -1
        }
        Err(_) => {
            ERROR.with(|slot| *slot.borrow_mut() = c_string("native call panicked"));
            -1
        }
    }
}

fn unit(f: impl FnOnce() -> Result<(), String>) -> i64 {
    number(|| f().map(|()| 0))
}

/// Keep `bytes` for the caller to take, returning how many there are.
fn bytes(f: impl FnOnce() -> Result<Vec<u8>, String>) -> i64 {
    number(|| {
        let out = f()?;
        let len = out.len() as i64;
        BYTES.with(|b| *b.borrow_mut() = out);
        Ok(len)
    })
}

/// # Safety
/// `s` must be null or NUL-terminated and outlive the borrow.
unsafe fn text<'a>(s: *const c_char) -> Result<&'a str, String> {
    if s.is_null() {
        return Err("null string".into());
    }
    CStr::from_ptr(s).to_str().map_err(|_| "string is not UTF-8".to_string())
}

/// # Safety
/// `data` must be valid for `len` bytes (it may be null when `len` is 0).
unsafe fn slice<'a>(data: *const u8, len: i64) -> &'a [u8] {
    if data.is_null() || len <= 0 {
        return &[];
    }
    std::slice::from_raw_parts(data, len as usize)
}

/// Objects behind handles. A handle may be used from any thread.
type Object = Arc<dyn Any + Send + Sync>;
static OBJECTS: Mutex<Option<HashMap<i64, Object>>> = Mutex::new(None);
static NEXT: AtomicI64 = AtomicI64::new(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn insert<T: Any + Send + Sync>(object: T) -> i64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    lock(&OBJECTS).get_or_insert_with(HashMap::new).insert(id, Arc::new(object));
    id
}

fn get<T: Any + Send + Sync>(id: i64) -> Result<Arc<T>, String> {
    let found = lock(&OBJECTS).as_ref().and_then(|all| all.get(&id).cloned());
    found.and_then(|o| o.downcast::<T>().ok()).ok_or_else(|| "this handle has been closed".to_string())
}

fn remove(id: i64) {
    // Dropped outside the lock: closing may take a moment.
    let object = lock(&OBJECTS).as_mut().and_then(|all| all.remove(&id));
    drop(object);
}

#[no_mangle]
pub extern "C" fn keel_native_release(id: i64) {
    remove(id);
}

#[no_mangle]
pub extern "C" fn keel_native_error() -> *const c_char {
    ERROR.with(|e| e.borrow().as_ptr())
}

/// Copy out what the last call on this thread produced.
///
/// # Safety
/// `out` must be valid for `len` bytes.
unsafe fn take(out: *mut u8, len: i64) -> i64 {
    number(|| {
        BYTES.with(|b| {
            let b = std::mem::take(&mut *b.borrow_mut());
            if len < b.len() as i64 {
                return Err("buffer too small".into());
            }
            if !b.is_empty() {
                std::ptr::copy_nonoverlapping(b.as_ptr(), out, b.len());
            }
            Ok(b.len() as i64)
        })
    })
}

// A Keel resource is its handle: these only give the number a type, and back.
macro_rules! handle {
    ($($adopt:ident $id:ident),*) => {$(
        #[no_mangle]
        pub extern "C" fn $adopt(id: i64) -> i64 {
            id
        }
        #[no_mangle]
        pub extern "C" fn $id(handle: i64) -> i64 {
            handle
        }
    )*};
}
handle!(
    keel_native_adopt_request keel_native_id_request,
    keel_native_adopt_response keel_native_id_response,
    keel_native_adopt_socket keel_native_id_socket,
    keel_native_adopt_server keel_native_id_server,
    keel_native_adopt_client keel_native_id_client,
    keel_native_adopt_logger keel_native_id_logger,
    keel_native_adopt_ipc_server keel_native_id_ipc_server,
    keel_native_adopt_ipc_connection keel_native_id_ipc_connection
);

// One name for each module that declares it.
/// # Safety
/// See [`take`].
#[no_mangle]
pub unsafe extern "C" fn keel_net_take(out: *mut u8, len: i64) -> i64 {
    take(out, len)
}
/// # Safety
/// See [`take`].
#[no_mangle]
pub unsafe extern "C" fn keel_crypto_take(out: *mut u8, len: i64) -> i64 {
    take(out, len)
}
/// # Safety
/// See [`take`].
#[no_mangle]
pub unsafe extern "C" fn keel_zip_take(out: *mut u8, len: i64) -> i64 {
    take(out, len)
}

#[cfg(test)]
mod tests;
