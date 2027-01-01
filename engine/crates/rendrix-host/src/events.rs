//! What an application hears: event data, the listeners a view declares, and messages from other
//! threads.

use rendrix_dom::NodeId;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

/// A message posted to the application by name, from any thread.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Signal {
    pub name: String,
    pub data: String,
    pub files: Vec<String>,
}

/// Messages waiting for the application. Posting wakes the event loop.
#[derive(Default)]
pub struct Signals {
    queue: Mutex<VecDeque<Signal>>,
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Signals {
    pub fn post(&self, signal: Signal) {
        lock(&self.queue).push_back(signal);
        let waker = lock(&self.waker).clone();
        if let Some(wake) = waker {
            wake();
        }
    }

    pub fn set_waker(&self, waker: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.waker) = Some(waker);
    }

    pub fn take(&self) -> Vec<Signal> {
        lock(&self.queue).drain(..).collect()
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.queue).is_empty()
    }
}

/// Everything an event can carry. Fields an event does not use keep their zero values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventData {
    pub kind: String,
    /// `value` of the control the event came from; the chosen item of a tray menu.
    pub value: String,
    pub checked: bool,
    pub key: String,
    pub code: String,
    /// Text an `input` event inserted, a signal's payload, `open`/`closed` of a `toggle`.
    pub data: String,
    /// The signal, timer, animation or shortcut that caused the event; else the target's `name`.
    pub name: String,
    /// `id` attribute of the element the event happened on.
    pub target: String,
    /// Pointer position in the window, then inside the listening element.
    pub x: f64,
    pub y: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    /// Wheel distance.
    pub dx: f64,
    pub dy: f64,
    /// Size of the listening element, or of the window for `resize`.
    pub width: f64,
    pub height: f64,
    pub button: u32,
    pub buttons: u32,
    /// Click count.
    pub detail: u32,
    pub pointer_id: u32,
    pub touch: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub repeat: bool,
    /// Seconds since the window opened, and since the previous `frame` event.
    pub time: f64,
    pub dt: f64,
    pub files: Vec<String>,
    /// Entries of a submitted form, in document order.
    pub fields: Vec<(String, String)>,
}

impl EventData {
    pub fn button(mut self, button: u32, detail: u32) -> EventData {
        (self.button, self.detail) = (button, detail);
        self
    }
}

/// Stop the element's default action.
pub const PREVENT: u8 = 1;
/// Do not tell the ancestors.
pub const STOP: u8 = 2;
/// Only when the event happened on the element itself.
pub const SELF: u8 = 4;

/// One `on` of a view: `handler` is the caller's number for what to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Listener {
    pub kind: String,
    /// Key combinations for key events, milliseconds for `every`, a name for `signal`.
    pub filter: String,
    pub flags: u8,
    pub handler: u32,
}

/// An event together with the listener it is for.
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub handler: u32,
    pub data: EventData,
}

/// Events that belong to the window rather than to an element: every listener hears them,
/// wherever it is in the tree.
pub fn is_global(kind: &str) -> bool {
    matches!(kind, "frame" | "every" | "resize" | "signal" | "theme" | "windowkey" | "closerequest" | "gamepadconnected" | "gamepaddisconnected" | "shortcut" | "trayclick" | "trayselect" | "notification" | "windowfocus" | "windowblur" | "gpu")
}

pub fn bubbles(kind: &str) -> bool {
    !matches!(
        kind,
        "pointerenter" | "pointerleave" | "mouseenter" | "mouseleave" | "focus" | "blur" | "scroll" | "toggle" | "beforetoggle" | "close" | "cancel" | "invalid" | "elementresize" | "visible" | "hidden" | "load" | "error" | "finish" | "pointercancel"
            | "loadstart" | "loadedmetadata" | "canplay" | "canplaythrough" | "play" | "pause" | "ended" | "seeking" | "seeked" | "timeupdate"
    )
}

/// Whether a listener can prevent the default action at all.
pub fn cancelable(kind: &str) -> bool {
    !matches!(kind, "pointerenter" | "pointerleave" | "mouseenter" | "mouseleave" | "touchcancel" | "focus" | "blur" | "focusin" | "focusout" | "input" | "change" | "scroll" | "toggle" | "close")
}

/// Does the key event match `combos`: `"ctrl+s, escape"`? `mod` is Command on a Mac and Control
/// elsewhere. Without modifiers in the combination none may be held, except Shift for a
/// character it produces.
pub fn key_matches(combos: &str, e: &EventData) -> bool {
    if combos.is_empty() {
        return true;
    }
    combos.split(',').any(|combo| {
        let (mut ctrl, mut shift, mut alt, mut meta) = (false, false, false, false);
        let mut key = "";
        for part in combo.trim().split_inclusive('+') {
            // A lone "+" is the plus key.
            let name = if part.len() > 1 { part.trim_end_matches('+').trim() } else { part };
            match name.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "shift" => shift = true,
                "alt" | "option" => alt = true,
                "meta" | "cmd" | "command" | "super" => meta = true,
                "mod" => {
                    if cfg!(target_os = "macos") {
                        meta = true
                    } else {
                        ctrl = true
                    }
                }
                _ => key = name,
            }
        }
        let wanted = match key.to_ascii_lowercase().as_str() {
            "space" => " ".to_string(),
            "esc" => "escape".to_string(),
            "up" | "down" | "left" | "right" => format!("arrow{}", key.to_ascii_lowercase()),
            "plus" => "+".to_string(),
            k => k.to_string(),
        };
        let shifted_char = e.key.chars().count() == 1 && !e.key.chars().all(|c| c.is_alphabetic());
        e.key.to_lowercase() == wanted && (e.ctrl, e.alt, e.meta) == (ctrl, alt, meta) && (e.shift == shift || shifted_char && !shift)
    })
}

/// A listener with the element it was declared on.
#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    pub node: NodeId,
    pub listener: Listener,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: &str, ctrl: bool, shift: bool) -> EventData {
        EventData { key: key.into(), ctrl, shift, ..Default::default() }
    }

    #[test]
    fn combinations_match_keys_and_modifiers_exactly() {
        assert!(key_matches("ctrl+s", &key("s", true, false)));
        assert!(key_matches("ctrl+shift+S", &key("S", true, true)));
        assert!(!key_matches("ctrl+s", &key("s", false, false)));
        assert!(!key_matches("s", &key("s", true, false)));
        assert!(key_matches("enter, space", &key(" ", false, false)));
        assert!(key_matches("?", &key("?", false, true)));
        assert!(key_matches("ctrl++", &key("+", true, false)));
        assert!(key_matches("up", &key("ArrowUp", false, false)));
        assert!(!key_matches("a", &key("A", false, true)));
        assert!(key_matches("", &key("q", true, true)));
    }

    #[test]
    fn posting_from_another_thread_wakes_the_loop() {
        let signals = Arc::new(Signals::default());
        let woken = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let w = woken.clone();
        signals.set_waker(Arc::new(move || {
            w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        let s = signals.clone();
        std::thread::spawn(move || s.post(Signal { name: "done".into(), data: "42".into(), ..Default::default() })).join().unwrap();
        assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(signals.take()[0].data, "42");
        assert!(signals.is_empty());
    }
}
