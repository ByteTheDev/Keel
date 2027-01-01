//! Hot reload: what survives when a rebuilt application takes over from the running one.
//!
//! A Keel application is native code, so a change to it means a new process. What the user sees
//! and typed is taken from the old window and put back into the new one: control values, focus,
//! scroll positions and the window's place, plus whatever the application itself asks to keep.
//! Elements are recognised by `id`, controls also by `name`.

use crate::session::Session;
use rendrix_dom::NodeId;
use serde::{Deserialize, Serialize};

/// The signal that asks an application in development to hand over to a new build.
pub const SIGNAL: &str = "\u{1}reload";

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiState {
    /// What the application chose to keep.
    pub app: String,
    /// (element, value, checked) of the controls the user can change.
    pub values: Vec<(String, String, bool)>,
    /// (element, x, y); the empty key is the page itself.
    pub scroll: Vec<(String, f32, f32)>,
    pub focus: Option<String>,
    /// Caret or selection of the focused field, in bytes.
    pub selection: Option<(usize, usize)>,
    /// Outer position and inner size of the window, in logical pixels.
    pub window: Option<(f64, f64, f64, f64)>,
}

fn key_of(s: &Session, n: NodeId) -> Option<String> {
    let e = s.engine.borrow();
    if let Some(id) = e.doc.get_attr(n, "id").filter(|v| !v.is_empty()) {
        return Some(format!("#{id}"));
    }
    let name = e.doc.get_attr(n, "name").filter(|v| !v.is_empty())?;
    // Radio buttons share a name and differ by value.
    let value = if matches!(e.doc.get_attr(n, "type"), Some("radio" | "checkbox")) { e.doc.get_attr(n, "value").unwrap_or("") } else { "" };
    Some(format!("@{name}\u{1f}{value}"))
}

fn elements(s: &Session) -> Vec<NodeId> {
    let e = s.engine.borrow();
    e.doc.query_selector_all(e.doc.root(), "*").unwrap_or_default()
}

fn find(s: &Session, key: &str) -> Option<NodeId> {
    elements(s).into_iter().find(|n| key_of(s, *n).as_deref() == Some(key))
}

fn kind(s: &Session, n: NodeId) -> (bool, bool) {
    let e = s.engine.borrow();
    let ty = e.doc.get_attr(n, "type").unwrap_or("");
    let control = matches!(e.doc.tag(n), Some("input" | "textarea" | "select")) && !matches!(ty, "file" | "button" | "submit" | "reset");
    (control, matches!(ty, "checkbox" | "radio"))
}

/// A `select` holds its choice in which option is `selected`.
fn choose(doc: &mut rendrix_dom::Document, select: NodeId, value: &str) {
    for o in doc.get_elements_by_tag_name(select, "option") {
        let own = doc.get_attr(o, "value").map_or_else(|| doc.text_content(o).trim().to_string(), str::to_string);
        if own == value {
            doc.set_attr(o, "selected", "");
        } else {
            doc.remove_attr(o, "selected");
        }
    }
}

pub fn capture(s: &mut Session) -> UiState {
    s.frame();
    let mut state = UiState::default();
    for n in elements(s) {
        let Some(key) = key_of(s, n) else { continue };
        let (control, checkable) = kind(s, n);
        let e = s.engine.borrow();
        if control {
            // Passwords are not written to disk.
            if e.doc.get_attr(n, "type") != Some("password") {
                state.values.push((key.clone(), if checkable { String::new() } else { e.doc.value(n) }, e.doc.is_checked(n)));
            }
        }
        let (x, y) = e.get_scroll(n);
        if (x, y) != (0.0, 0.0) {
            state.scroll.push((key, x, y));
        }
    }
    let page = {
        let e = s.engine.borrow();
        e.doc.document_element().map(|root| e.get_scroll(root))
    };
    if let Some((x, y)) = page.filter(|p| *p != (0.0, 0.0)) {
        state.scroll.push((String::new(), x, y));
    }
    let focused = s.engine.borrow().doc.focused();
    if let Some(n) = focused {
        state.focus = key_of(s, n);
        let e = s.engine.borrow();
        if e.doc.is_text_control(n) {
            state.selection = e.doc.element(n).map(|e| (e.form.selection_start, e.form.selection_end));
        }
    }
    state
}

/// Put `state` back into a window that has shown its first view.
pub fn restore(s: &mut Session, state: &UiState) {
    s.frame();
    for (key, value, checked) in &state.values {
        let Some(n) = find(s, key) else { continue };
        let (control, checkable) = kind(s, n);
        if !control {
            continue;
        }
        let mut e = s.engine.borrow_mut();
        if checkable {
            e.doc.set_checked(n, *checked);
        } else if e.doc.value(n) != *value {
            if e.doc.tag(n) == Some("select") {
                choose(&mut e.doc, n, value);
            } else {
                e.doc.set_form_value(n, value);
            }
        }
    }
    if let Some(n) = state.focus.as_deref().and_then(|k| find(s, k)) {
        s.app.set_focus(Some(n));
        if let Some((a, b)) = state.selection {
            s.engine.borrow_mut().doc.set_selection(n, a, b);
        }
    }
    s.frame();
    for (key, x, y) in &state.scroll {
        let n = if key.is_empty() { s.engine.borrow().doc.document_element() } else { find(s, key) };
        if let Some(n) = n {
            s.engine.borrow_mut().set_scroll(n, *x, *y);
        }
    }
    s.frame();
}
