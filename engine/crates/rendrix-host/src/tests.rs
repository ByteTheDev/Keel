//! Native equivalents of core view, event and control behavior previously tested through JS.
use crate::{App, EventData, Host, Listener, MemoryClipboard, VNode};
use crate::events::{PREVENT, STOP};
use rendrix_core::{Engine, MapAssets};
use rendrix_dom::{Document, NodeId};
use std::cell::RefCell;
use std::rc::Rc;

fn app() -> App {
    let mut engine = Engine::with_document(Document::parse("<html><body></body></html>"), Box::new(MapAssets::default()));
    engine.set_viewport(400.0, 300.0, 1.0);
    let host = Host::new(Rc::new(RefCell::new(engine)), "test", Box::new(MemoryClipboard::default()));
    App::new(Rc::new(RefCell::new(host)))
}
fn element(tag: &str, id: &str) -> VNode {
    let mut node = VNode::element(tag);
    node.attrs.push(("id".into(), id.into()));
    node
}
fn listener(kind: &str, handler: u32, flags: u8) -> Listener {
    Listener { kind: kind.into(), handler, flags, filter: String::new() }
}
fn id(app: &App, name: &str) -> NodeId { app.engine.borrow().doc.get_element_by_id(name).unwrap() }
fn events(app: &mut App) -> Vec<u32> {
    let mut out = Vec::new();
    while let Some(event) = app.next_event() { out.push(event.handler); }
    out
}

#[test]
fn events_bubble_in_order_and_report_the_original_target() {
    let mut app = app();
    let mut root = element("div", "outer");
    root.on.push(listener("click", 2, 0));
    let mut button = element("button", "inner");
    button.on.push(listener("click", 1, 0));
    root.kids.push(button);
    app.commit(root);
    let target = id(&app, "inner");
    assert!(app.dispatch("click", Some(target), EventData::default()));
    let first = app.next_event().unwrap();
    let second = app.next_event().unwrap();
    assert_eq!((first.handler, second.handler), (1, 2));
    assert_eq!((first.data.target.as_str(), second.data.target.as_str()), ("inner", "inner"));
    assert!(app.next_event().is_none());
}

#[test]
fn stopped_events_do_not_reach_ancestors() {
    let mut app = app();
    let mut root = element("div", "outer");
    root.on.push(listener("click", 2, 0));
    let mut button = element("button", "inner");
    button.on.push(listener("click", 1, STOP));
    root.kids.push(button);
    app.commit(root);
    let target = id(&app, "inner");
    assert!(app.dispatch("click", Some(target), EventData::default()));
    assert_eq!(events(&mut app), [1]);
}

#[test]
fn checkbox_default_action_and_prevention_are_consistent() {
    let mut app = app();
    let mut check = element("input", "check");
    check.attrs.push(("type".into(), "checkbox".into()));
    check.on.push(listener("click", 1, 0));
    check.on.push(listener("change", 2, 0));
    app.commit(check.clone());
    let target = id(&app, "check");
    assert!(app.dispatch("click", Some(target), EventData::default()));
    assert!(app.engine.borrow().doc.is_checked(target));
    assert_eq!(events(&mut app), [1, 2]);
    check.on[0].flags = PREVENT;
    app.commit(check);
    assert!(!app.dispatch("click", Some(target), EventData::default()));
    assert!(app.engine.borrow().doc.is_checked(target));
    assert_eq!(events(&mut app), [1]);
}

#[test]
fn keyed_reordering_preserves_nodes_and_updates_text() {
    let mut app = app();
    let item = |key: &str, text: &str| {
        let mut node = element("li", key);
        node.key = key.into();
        node.kids.push(VNode::text(text));
        node
    };
    let mut list = element("ul", "list");
    list.kids = vec![item("a", "first"), item("b", "second")];
    app.commit(list.clone());
    let (a, b) = (id(&app, "a"), id(&app, "b"));
    list.kids = vec![item("b", "updated"), item("a", "first")];
    app.commit(list);
    let e = app.engine.borrow();
    assert_eq!(e.doc.get_element_by_id("a"), Some(a));
    assert_eq!(e.doc.get_element_by_id("b"), Some(b));
    assert_eq!(e.doc.text_content(b), "updated");
    assert_eq!(e.doc.text_content(e.doc.get_element_by_id("list").unwrap()), "updatedfirst");
}

#[test]
fn form_validates_before_submitting_and_delivers_field_values() {
    let mut app = app();
    let mut form = element("form", "form");
    form.on.push(listener("submit", 1, 0));
    let mut input = element("input", "name");
    input.attrs = vec![("id".into(), "name".into()), ("name".into(), "person".into()), ("required".into(), "".into())];
    input.on.push(listener("invalid", 2, 0));
    form.kids.push(input);
    app.commit(form);
    let (form, input) = (id(&app, "form"), id(&app, "name"));
    app.submit(form, None);
    assert_eq!(events(&mut app), [2]);
    app.engine.borrow_mut().doc.set_form_value(input, "Ada");
    app.submit(form, None);
    let event = app.next_event().expect("submitted");
    assert_eq!(event.handler, 1);
    assert_eq!(event.data.fields, [("person".to_string(), "Ada".to_string())]);
}

#[test]
fn modal_and_automatic_popovers_enter_and_leave_the_top_layer() {
    let mut app = app();
    let mut root = element("div", "root");
    let mut first = element("div", "first");
    first.attrs.push(("popover".into(), "auto".into()));
    let mut second = element("div", "second");
    second.attrs.push(("popover".into(), "auto".into()));
    let mut dialog = element("dialog", "dialog");
    dialog.on.push(listener("close", 9, 0));
    dialog.kids.push(element("button", "focus"));
    root.kids = vec![first, second, dialog];
    app.commit(root);
    let (first, second, dialog, focus) = (id(&app, "first"), id(&app, "second"), id(&app, "dialog"), id(&app, "focus"));
    assert!(app.set_popover(first, true));
    assert!(app.set_popover(second, true));
    assert!(!app.engine.borrow().doc.is_popover_open(first));
    assert!(app.engine.borrow().doc.is_popover_open(second));
    app.show_modal(dialog);
    assert_eq!(app.top_modal(), Some(dialog));
    assert_eq!(app.engine.borrow().doc.focused(), Some(focus));
    app.close_dialog(dialog, "done");
    assert_eq!(app.top_modal(), None);
    let closed = app.next_event().expect("close event");
    assert_eq!((closed.handler, closed.data.value.as_str()), (9, "done"));
}
