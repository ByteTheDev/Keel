//! C boundary for the native frontend used by Keel's `frontend` module.
//!
//! Window operations belong to the thread that opened the window. Builders ([`objects`]) may be
//! used from any thread. Strings passed in are borrowed for the call; strings returned stay
//! valid until the next string-returning call on the same thread.

pub mod ffi;
pub mod gpu;
pub mod objects;
mod dev;
pub mod models;
#[cfg(all(feature = "app-entry", any(target_os = "android", target_os = "ios")))]
mod entry;
mod ops;

use ffi::{float, number, string, text, unit};
use rendrix_host::{Delivery, EventData, Val};
use rendrix_runtime::shell::{Next, Shell};
use rendrix_runtime::spec::{document, AppSpec, Assets};
use rendrix_runtime::window::WindowShell;
use rendrix_runtime::Session;
use std::cell::RefCell;
use std::os::raw::c_char;

struct State {
    shell: Option<Box<dyn Shell>>,
    /// Ties the `Window` handle to the window it opened.
    window: i64,
    opened: i64,
    event: Delivery,
}

/// Reached only when the thread ends with a window still open (`keel_ui_window_drop` takes the
/// shell out first). The GPU cannot be torn down during thread-local destruction, so the window
/// is left for the operating system to reclaim.
impl Drop for State {
    fn drop(&mut self) {
        std::mem::forget(self.shell.take());
    }
}

thread_local! { static STATE: RefCell<State> = RefCell::new(State { shell: None, window: 0, opened: 0, event: no_event() }); }

fn no_event() -> Delivery {
    Delivery { handler: 0, data: EventData::default() }
}

fn state<T>(f: impl FnOnce(&mut State) -> Result<T, String>) -> Result<T, String> {
    STATE.with(|s| f(&mut *s.try_borrow_mut().map_err(|_| "the frontend is busy")?))
}

/// Run `f` on the session of the window the last event came from.
pub(crate) fn session<T>(f: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
    state(|s| f(s.shell.as_mut().ok_or("frontend is not open")?.session().ok_or("no window is available")?))
}

/// Run a named engine operation with already typed arguments.
pub(crate) fn host_call(op: &str, args: &[Val]) -> Result<Val, String> {
    session(|s| s.app.host.borrow_mut().call(op, args))
}

/// Find a directory of assets: from the working directory, in the project that `keel app` runs, or
/// beside the program, where `keel app package` puts it.
fn asset_dir(name: &str) -> std::io::Result<std::path::PathBuf> {
    let found = std::fs::canonicalize(name);
    let project = std::env::var_os("KEEL_APP_DIR").map(std::path::PathBuf::from);
    let beside = std::env::current_exe().and_then(std::fs::canonicalize).ok().and_then(|e| Some(e.parent()?.to_path_buf()));
    found.or_else(|e| [project, beside].into_iter().flatten().find_map(|dir| std::fs::canonicalize(dir.join(name)).ok()).ok_or(e))
}

/// Open one window on the calling thread and return its handle. `assets` is a directory for
/// relative image, font and media paths, or empty.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_open(title: *const c_char, css: *const c_char, assets: *const c_char, width: i64, height: i64) -> i64 {
    number(|| {
        let (title, css, assets) = (text(title)?, text(css)?, text(assets)?);
        state(|state| {
            if state.shell.is_some() {
                return Err("a frontend is already open on this thread".into());
            }
            if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
                return Err("window dimensions must be between 1 and 16384".into());
            }
            let assets = if assets.is_empty() {
                Assets::default()
            } else {
                let path = asset_dir(assets).map_err(|e| format!("asset directory '{assets}': {e}"))?;
                if !path.is_dir() {
                    return Err("asset path is not a directory".into());
                }
                Assets::from_dir(path)
            };
            let spec = AppSpec { name: title.into(), title: title.into(), width: width as u32, height: height as u32, assets, html: document(&[], css), ..Default::default() };
            state.shell = Some(match std::env::var_os("KEEL_UI_SCRIPT") {
                Some(path) => Box::new(rendrix_runtime::headless_native::HeadlessShell::open(spec, std::path::Path::new(&path))?),
                None => Box::new(WindowShell::open(spec)?),
            });
            dev::opened(state.shell.as_mut().and_then(|s| s.session()));
            state.opened += 1;
            state.window = state.opened;
            state.event = no_event();
            Ok(state.window)
        })
    })
}

/// Close the window. A stale or zero handle does nothing.
#[no_mangle]
pub extern "C" fn keel_ui_window_drop(window: i64) {
    let shell = STATE.with(|s| {
        let mut s = s.try_borrow_mut().ok()?;
        if s.window != window {
            return None;
        }
        s.window = 0;
        s.shell.take()
    });
    drop(shell);
    gpu::forget_session();
}

/// Wait for an event (1), a request for a view (2), or quit (0).
#[no_mangle]
pub extern "C" fn keel_ui_next() -> i64 {
    number(|| {
        state(|s| match s.shell.as_mut().ok_or("frontend is not open")?.next()? {
            Next::Event(event) => {
                s.event = event;
                Ok(1)
            }
            Next::Commit => Ok(2),
            Next::Quit => {
                dev::closing(s.shell.as_mut().and_then(|s| s.session()))?;
                Ok(0)
            }
        })
    })
}

/// Show a view built from [`objects`]; the node handle is consumed.
#[no_mangle]
pub extern "C" fn keel_ui_show(node: i64) -> i64 {
    unit(|| {
        let node = objects::take_node(node)?;
        state(|s| {
            let shell = s.shell.as_mut().ok_or("frontend is not open")?;
            shell.commit(node);
            dev::shown(shell.session());
            Ok(())
        })
    })
}

/// A string field of the last event.
#[no_mangle]
pub extern "C" fn keel_ui_event_text(field: i64) -> *const c_char {
    string(|| {
        state(|s| {
            let d = &s.event.data;
            Ok(match field {
                0 => &d.kind,
                1 => &d.value,
                2 => &d.key,
                3 => &d.code,
                4 => &d.data,
                5 => &d.name,
                6 => &d.target,
                _ => return Err("unknown event field".into()),
            }
            .to_string())
        })
    })
}

/// A numeric or boolean field of the last event.
#[no_mangle]
pub extern "C" fn keel_ui_event_num(field: i64) -> f64 {
    float(|| {
        state(|s| {
            let d = &s.event.data;
            Ok(match field {
                0 => s.event.handler as f64,
                1 => d.checked as u8 as f64,
                2 => d.x,
                3 => d.y,
                4 => d.dx,
                5 => d.dy,
                6 => d.width,
                7 => d.height,
                8 => d.button as f64,
                9 => d.ctrl as u8 as f64,
                10 => d.shift as u8 as f64,
                11 => d.alt as u8 as f64,
                12 => d.meta as u8 as f64,
                13 => d.repeat as u8 as f64,
                14 => d.time,
                15 => d.dt,
                16 => d.offset_x,
                17 => d.offset_y,
                18 => d.buttons as f64,
                19 => d.detail as f64,
                20 => d.pointer_id as f64,
                21 => d.touch as u8 as f64,
                22 => d.files.len() as f64,
                23 => d.fields.len() as f64,
                _ => return Err("unknown event field".into()),
            })
        })
    })
}

/// The `index`th file of the last event (drops and file dialogs).
#[no_mangle]
pub extern "C" fn keel_ui_event_file(index: i64) -> *const c_char {
    string(|| state(|s| Ok(usize::try_from(index).ok().and_then(|i| s.event.data.files.get(i)).cloned().unwrap_or_default())))
}

/// The name (`value` false) or value of the `index`th submitted form field.
#[no_mangle]
pub extern "C" fn keel_ui_event_field(index: i64, value: bool) -> *const c_char {
    string(|| {
        state(|s| Ok(usize::try_from(index).ok().and_then(|i| s.event.data.fields.get(i)).map(|f| if value { f.1.clone() } else { f.0.clone() }).unwrap_or_default()))
    })
}

#[cfg(test)]
mod tests;
