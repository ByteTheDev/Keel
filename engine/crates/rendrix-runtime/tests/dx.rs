//! Developer experience: what hot reload carries from one build of an application to the next.
//! Each "build" here is a fresh `Session`, as each real one is a fresh process.

mod common;

use common::*;
use rendrix_host::VNode;
use rendrix_runtime::reload::{self, UiState};

const CSS: &str = "body{margin:0} #list{height:100px;overflow:auto} #list div{height:30px} #tail{height:900px}";

fn view(heading: &str) -> VNode {
    el("body", [
        el("h1", [t(heading)]),
        el("input#name", []).on("input"),
        el("input", []).a("name", "secret").a("type", "password"),
        el("input#agree", []).a("type", "checkbox"),
        el("select#size", [el("option", [t("Small")]), el("option", [t("Large")])]),
        el("div#list", (1..=8).map(|i| el("div", [t(&i.to_string())]))),
        el("div#tail", []),
    ])
}

#[test]
fn what_the_user_did_survives_a_new_build() {
    let mut old = session(CSS, view("v1"));
    click(&mut old, "#name");
    typed(&mut old, "keep");
    old.key_down(press("ArrowLeft"));
    click(&mut old, "#agree");
    let secret = id(&old, "input[name=secret]");
    old.engine.borrow_mut().doc.set_form_value(secret, "hunter2");
    let size = id(&old, "#size");
    old.app.open_picker(size);
    old.frame();
    old.key_down(press("ArrowDown"));
    old.key_down(press("Enter"));
    assert_eq!(value(&old, "#size"), "Large");
    let list = id(&old, "#list");
    old.engine.borrow_mut().set_scroll(list, 0.0, 70.0);
    let root = old.engine.borrow().doc.document_element().unwrap();
    old.engine.borrow_mut().set_scroll(root, 0.0, 120.0);
    let name = id(&old, "#name");
    old.app.set_focus(Some(name));
    old.engine.borrow_mut().doc.set_selection(name, 1, 3);

    let state = reload::capture(&mut old);
    let written = serde_json::to_string(&state).unwrap();
    assert!(!written.contains("hunter2"), "passwords are not written to disk: {written}");
    let state: UiState = serde_json::from_str(&written).unwrap();

    // The new build has new code and markup, and starts from nothing.
    let mut new = session(CSS, view("v2"));
    reload::restore(&mut new, &state);
    assert_eq!(text_of(&new, "h1"), "v2");
    assert_eq!(value(&new, "#name"), "keep");
    assert_eq!(value(&new, "#size"), "Large");
    let agree = id(&new, "#agree");
    assert!(new.engine.borrow().doc.is_checked(agree));
    assert_eq!(active(&new), "name");
    let n = id(&new, "#name");
    assert_eq!(new.engine.borrow().doc.element(n).map(|e| (e.form.selection_start, e.form.selection_end)), Some((1, 3)));
    let list = id(&new, "#list");
    assert_eq!(new.engine.borrow().get_scroll(list).1, 70.0);
    let root = new.engine.borrow().doc.document_element().unwrap();
    assert_eq!(new.engine.borrow().get_scroll(root).1, 120.0);
}

#[test]
fn state_for_elements_that_are_gone_is_ignored() {
    let state = UiState {
        values: vec![("#gone".into(), "x".into(), false), ("@nobody\u{1f}".into(), "y".into(), true)],
        scroll: vec![("#gone".into(), 0.0, 50.0)],
        focus: Some("#gone".into()),
        ..Default::default()
    };
    let mut s = session(CSS, view("v2"));
    reload::restore(&mut s, &state);
    assert_eq!(value(&s, "#name"), "");
    assert_eq!(active(&s), "");
}

#[test]
fn the_reload_signal_is_for_the_runner_not_the_application() {
    let mut s = session("", el("body", []).on("signal"));
    let signals = s.app.host.borrow().signals.clone();
    signals.post(rendrix_host::events::Signal { name: reload::SIGNAL.into(), ..Default::default() });
    s.pump();
    s.frame();
    assert!(s.app.reload_requested);
    assert!(log(&mut s).is_empty());
}
