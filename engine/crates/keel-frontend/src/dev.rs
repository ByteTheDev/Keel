//! The application's side of `keel app dev`. The runner names two files in the environment: the
//! state handed from one build to the next, and a marker whose appearance asks this process to
//! write that state and quit. Without them none of this does anything.

use crate::ffi::{string, text, unit};
use rendrix_host::events::Signal;
use rendrix_runtime::reload::{self, UiState};
use rendrix_runtime::Session;
use std::cell::RefCell;
use std::os::raw::c_char;
use std::path::PathBuf;
use std::time::Duration;

const STATE: &str = "KEEL_DEV_STATE";
const MARKER: &str = "KEEL_DEV_RELOAD";

#[derive(Default)]
struct Dev {
    /// What the last build handed over, until the first view is shown.
    pending: Option<UiState>,
    /// What the application wants the next build to get.
    kept: String,
}

thread_local! { static DEV: RefCell<Dev> = RefCell::default(); }

fn path(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from)
}

/// A window opened: pick up the last build's state and watch for the next one.
pub(crate) fn opened(session: Option<&mut Session>) {
    let Some(state) = path(STATE) else { return };
    let pending: Option<UiState> = std::fs::read(&state).ok().and_then(|b| serde_json::from_slice(&b).ok());
    DEV.with(|d| {
        let mut d = d.borrow_mut();
        d.kept = pending.as_ref().map(|p| p.app.clone()).unwrap_or_default();
        d.pending = pending;
    });
    let (Some(marker), Some(session)) = (path(MARKER), session) else { return };
    let signals = session.app.host.borrow().signals.clone();
    // Ends with the process, which is also when the marker stops mattering.
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        if marker.exists() {
            signals.post(Signal { name: reload::SIGNAL.into(), ..Default::default() });
            return;
        }
    });
}

/// The first view is up: put the user's state back.
pub(crate) fn shown(session: Option<&mut Session>) {
    let Some(session) = session else { return };
    let Some(state) = DEV.with(|d| d.borrow_mut().pending.take()) else { return };
    reload::restore(session, &state);
    if let Some((x, y, w, h)) = state.window {
        let mut host = session.app.host.borrow_mut();
        let _ = host.call("window_resize", &[rendrix_host::Val::Num(w), rendrix_host::Val::Num(h)]);
        let _ = host.call("window_position", &[rendrix_host::Val::Num(x), rendrix_host::Val::Num(y)]);
    }
}

/// The loop is ending: if it is for a new build, write what it should get.
pub(crate) fn closing(session: Option<&mut Session>) -> Result<(), String> {
    let (Some(file), Some(session)) = (path(STATE), session) else { return Ok(()) };
    if !session.app.reload_requested {
        return Ok(());
    }
    let mut state = reload::capture(session);
    state.app = DEV.with(|d| d.borrow().kept.clone());
    let window: serde_json::Value = serde_json::from_str(&session.app.host.borrow().window_state_json).unwrap_or_default();
    let number = |key: &str| window[key].as_f64();
    if let (Some(x), Some(y), Some(w), Some(h)) = (number("x"), number("y"), number("width"), number("height")) {
        state.window = Some((x, y, w, h));
    }
    let bytes = serde_json::to_vec(&state).map_err(|e| e.to_string())?;
    std::fs::write(&file, bytes).map_err(|e| format!("cannot keep the state for the next build: {e}"))
}

/// What the previous build asked to keep, or "".
#[no_mangle]
pub extern "C" fn keel_ui_saved_state() -> *const c_char {
    string(|| Ok(DEV.with(|d| d.borrow().kept.clone())))
}

/// Remember `state` for the build that replaces this one under `keel app dev`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_keep_state(state: *const c_char) -> i64 {
    unit(|| {
        let state = text(state)?.to_string();
        DEV.with(|d| d.borrow_mut().kept = state);
        Ok(())
    })
}
