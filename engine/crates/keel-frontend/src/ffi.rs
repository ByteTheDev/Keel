//! The rules every exported function follows: borrowed NUL-terminated strings in, a number or a
//! string out, `-1` with a readable message on failure, and no unwinding into C.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};

thread_local! {
    static ERROR: RefCell<CString> = RefCell::default();
    static TEXT: RefCell<CString> = RefCell::default();
}

fn c_string(s: &str) -> CString {
    CString::new(s.replace('\0', "\\0")).expect("NUL removed")
}

/// Borrow a string argument. Null or invalid UTF-8 reads as an error.
///
/// # Safety
/// `s` must be null or a NUL-terminated string that outlives the returned borrow.
pub unsafe fn text<'a>(s: *const c_char) -> Result<&'a str, String> {
    if s.is_null() {
        return Err("null string".into());
    }
    CStr::from_ptr(s).to_str().map_err(|_| "string is not UTF-8".to_string())
}

fn set_error(message: &str) {
    ERROR.with(|e| *e.borrow_mut() = c_string(message));
}

/// Run a fallible operation; its failure becomes `-1` and [`keel_ui_error`].
pub fn number(f: impl FnOnce() -> Result<i64, String>) -> i64 {
    set_error("");
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            set_error(&e);
            -1
        }
        Err(_) => {
            set_error("native frontend panicked");
            -1
        }
    }
}

pub fn unit(f: impl FnOnce() -> Result<(), String>) -> i64 {
    number(|| f().map(|()| 0))
}

pub fn float(f: impl FnOnce() -> Result<f64, String>) -> f64 {
    let mut out = 0.0;
    number(|| f().map(|v| {
        out = v;
        0
    }));
    out
}

/// A string result, valid until the next string-returning call on this thread. On failure it is
/// empty and [`keel_ui_error`] says why.
pub fn string(f: impl FnOnce() -> Result<String, String>) -> *const c_char {
    let mut out = String::new();
    number(|| f().map(|v| {
        out = v;
        0
    }));
    TEXT.with(|t| {
        *t.borrow_mut() = c_string(&out);
        t.borrow().as_ptr()
    })
}

/// Error from the last failed call on this thread; empty when it succeeded.
#[no_mangle]
pub extern "C" fn keel_ui_error() -> *const c_char {
    ERROR.with(|e| e.borrow().as_ptr())
}

// A Keel resource is its handle number. These give the number a type, and back.
macro_rules! identity {
    ($($name:ident)*) => { $( #[no_mangle] pub extern "C" fn $name(id: i64) -> i64 { id } )* };
}
identity!(keel_ui_adopt keel_ui_adopt_tray keel_ui_adopt_submenu keel_ui_adopt_dialog keel_ui_adopt_shader keel_ui_adopt_canvas keel_ui_adopt_spec keel_ui_adopt_material keel_ui_adopt_scene keel_ui_adopt_mesh keel_ui_adopt_animator keel_ui_id_animator keel_ui_adopt_node keel_ui_adopt_device keel_ui_adopt_buffer keel_ui_adopt_texture keel_ui_adopt_gpu_shader keel_ui_adopt_pipeline keel_ui_adopt_bindings keel_ui_adopt_bind_group keel_ui_adopt_read keel_ui_id_node keel_ui_id_shader keel_ui_id_canvas2d keel_ui_id_material keel_ui_id_scene keel_ui_id_mesh keel_ui_id_spec keel_ui_id_tray keel_ui_id_submenu keel_ui_id_file_dialog keel_ui_id_gpu_device keel_ui_id_gpu_buffer keel_ui_id_gpu_texture keel_ui_id_gpu_shader keel_ui_id_gpu_pipeline keel_ui_id_gpu_bindings keel_ui_id_gpu_bind_group keel_ui_id_gpu_read);
