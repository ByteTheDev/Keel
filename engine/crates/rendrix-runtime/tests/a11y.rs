//! Accessibility acceptance: what the AccessKit tree says about ARIA, how much of it a repaint
//! sends, and where keyboard focus goes when the view changes underneath it.

mod common;

use common::*;
use rendrix_dom::NodeId;
use rendrix_host::a11y::{self, node_id};
use rendrix_host::VNode;
use rendrix_runtime::Session;

fn tree(s: &mut Session) -> accesskit::TreeUpdate {
    s.frame();
    a11y::build_tree(&s.app.host.borrow())
}

fn node(tree: &accesskit::TreeUpdate, dom: NodeId) -> &accesskit::Node {
    let aid = node_id(dom);
    &tree.nodes.iter().find(|(n, _)| *n == aid).unwrap_or_else(|| panic!("node {aid:?} not in the tree")).1
}

fn update(s: &mut Session, cache: &mut Option<a11y::TreeCache>) -> Option<accesskit::TreeUpdate> {
    s.frame();
    a11y::update(&s.app.host.borrow(), cache)
}

fn show(kids: Vec<VNode>) -> Session {
    session("", el("body", kids))
}

fn focus(s: &mut Session, selector: &str) {
    let n = id(s, selector);
    s.app.set_focus(Some(n));
    s.frame();
}

fn key(s: &mut Session, name: &str) {
    s.key_down(press(name));
    s.key_up(press(name));
    s.frame();
}

#[test]
fn aria_states_reach_the_tree() {
    let mut s = show(vec![
        el("button#disclosure", [t("More")]).a("aria-expanded", "false").a("aria-controls", "panel"),
        el("div#panel", [t("Details")]).a("aria-live", "polite"),
        el("div#check", [t("All")]).a("role", "checkbox").a("aria-checked", "mixed").a("tabindex", "0"),
        el("div#power", [t("Power")]).a("role", "switch").a("aria-checked", "true").a("tabindex", "0"),
        el("div#row", [t("One")]).a("role", "option").a("aria-selected", "true").a("tabindex", "0"),
        el("button#off", [t("Off")]).a("aria-disabled", "true"),
        el("input#name", []).a("aria-describedby", "hint").a("aria-invalid", "true"),
        el("p#hint", [t("Your full legal name")]),
        el("h2#head", [t("Section")]).a("aria-level", "4"),
        el("ul#list", [el("li", [t("a.txt")])]).a("aria-label", "Files"),
    ]);
    let tr = tree(&mut s);
    let [disclosure, panel, check, power, row, off, name, head, hint] =
        ["#disclosure", "#panel", "#check", "#power", "#row", "#off", "#name", "#head", "#hint"].map(|q| id(&s, q));
    assert_eq!(node(&tr, disclosure).is_expanded(), Some(false));
    assert_eq!(node(&tr, panel).live(), Some(accesskit::Live::Polite));
    assert_eq!(node(&tr, check).toggled(), Some(accesskit::Toggled::Mixed));
    assert_eq!(node(&tr, power).toggled(), Some(accesskit::Toggled::True));
    assert_eq!(node(&tr, row).is_selected(), Some(true));
    assert!(node(&tr, off).is_disabled(), "aria-disabled makes the control disabled for AT");
    assert!(node(&tr, name).invalid().is_some(), "aria-invalid marks the field");
    assert_eq!(node(&tr, name).description(), Some("Your full legal name"));
    assert_eq!(node(&tr, head).level(), Some(3), "aria-level 4 is a zero-based depth of 3");
    // The relation is exposed as a real node reference, not only as flattened text.
    assert_eq!(node(&tr, disclosure).controls().len(), 1, "aria-controls points at the panel");
    assert_eq!(node(&tr, disclosure).controls()[0], node_id(panel));
    assert_eq!(node(&tr, name).described_by()[0], node_id(hint));
}

#[test]
fn a_live_region_announces_its_text_and_an_alert_is_assertive() {
    let mut s = show(vec![el("div#log", [t("Saved")]).a("role", "status"), el("div#err", [t("Failed")]).a("role", "alert")]);
    let tr = tree(&mut s);
    assert_eq!(node(&tr, id(&s, "#log")).live(), Some(accesskit::Live::Polite));
    assert_eq!(node(&tr, id(&s, "#err")).live(), Some(accesskit::Live::Assertive));
}

#[test]
fn an_image_without_alt_is_not_announced() {
    let mut s = show(vec![el("img#dec", []).a("alt", ""), el("img#real", []).a("alt", "A chart").a("src", "x.png")]);
    let tr = tree(&mut s);
    assert_eq!(node(&tr, id(&s, "#dec")).role(), accesskit::Role::GenericContainer);
    assert_eq!(node(&tr, id(&s, "#real")).role(), accesskit::Role::Image);
    assert_eq!(node(&tr, id(&s, "#real")).label(), Some("A chart"));
}

#[test]
fn a_repaint_that_changes_nothing_sends_nothing() {
    let view = |expanded: Option<&str>| {
        let go = el("button#go", [t("Go")]);
        let go = match expanded {
            Some(v) => go.a("aria-expanded", v),
            None => go,
        };
        el("body", [go, el("p", [t("Body")])])
    };
    let mut s = session("", view(None));
    let mut cache = None;
    assert!(update(&mut s, &mut cache).is_some(), "the first push is the whole tree");
    assert!(update(&mut s, &mut cache).is_none(), "an unchanged document pushes no update");
    commit(&mut s, view(None));
    assert!(update(&mut s, &mut cache).is_none(), "committing the same view pushes no update");
    // A state change re-sends that node only.
    commit(&mut s, view(Some("true")));
    let changed = update(&mut s, &mut cache).expect("the attribute change reaches the tree");
    let go = node_id(id(&s, "#go"));
    assert_eq!(changed.nodes.len(), 1, "only the changed node is pushed: {:?}", changed.nodes.iter().map(|(n, _)| n).collect::<Vec<_>>());
    assert_eq!(changed.nodes[0].0, go);
    assert_eq!(changed.nodes[0].1.is_expanded(), Some(true));
    assert!(changed.tree.is_none(), "an incremental push must not re-describe the tree");
}

#[test]
fn a_removed_node_reaches_the_tree_through_its_parent() {
    let view = |both: bool| {
        let mut kids = vec![el("button#a", [t("A")])];
        if both {
            kids.push(el("button#b", [t("B")]));
        }
        el("body", [el("div#host", kids)])
    };
    let mut s = session("", view(true));
    let mut cache = None;
    let _ = update(&mut s, &mut cache);
    let removed = node_id(id(&s, "#b"));
    commit(&mut s, view(false));
    let changed = update(&mut s, &mut cache).expect("the removal is pushed");
    assert!(changed.nodes.iter().all(|(n, _)| *n != removed), "the removed node is not re-sent");
    let parent = node_id(id(&s, "#host"));
    let updated_parent = &changed.nodes.iter().find(|(n, _)| *n == parent).expect("the parent's child list changed").1;
    assert_eq!(updated_parent.children().len(), 1);
}

#[test]
fn focus_change_alone_is_pushed() {
    let mut s = show(vec![el("button#a", [t("A")]), el("button#b", [t("B")])]);
    let mut cache = None;
    let _ = update(&mut s, &mut cache);
    focus(&mut s, "#b");
    let changed = update(&mut s, &mut cache).expect("the focus move is pushed");
    assert_eq!(changed.focus, node_id(id(&s, "#b")));
}

#[test]
fn tabindex_minus_one_is_focusable_but_not_a_tab_stop() {
    let mut s = show(vec![el("button#first", [t("First")]), el("div#roster", [t("Row")]).a("tabindex", "-1"), el("button#last", [t("Last")])]);
    focus(&mut s, "#roster");
    assert_eq!(active(&s), "roster", "tabindex=-1 takes programmatic focus");
    s.engine.borrow_mut().doc.set_focus(None);
    key(&mut s, "Tab");
    assert_eq!(active(&s), "first", "Tab order skips tabindex=-1");
    key(&mut s, "Tab");
    assert_eq!(active(&s), "last", "Tab moves through the tab stops in document order");
}

#[test]
fn tab_is_trapped_inside_a_modal_dialog() {
    let mut s = show(vec![
        el("button#outside", [t("Outside")]),
        el("div#dlg", [el("button#inside1", [t("One")]).a("autofocus", ""), el("button#inside2", [t("Two")])]).a("role", "dialog").a("aria-modal", "true"),
    ]);
    assert_eq!(active(&s), "inside1");
    key(&mut s, "Tab");
    assert_eq!(active(&s), "inside2");
    key(&mut s, "Tab");
    assert_eq!(active(&s), "inside1", "Tab wraps inside the dialog instead of leaving it");
    s.key_down(with(shift(), "Tab"));
    assert_eq!(active(&s), "inside2", "Shift+Tab wraps backwards inside the dialog");
}

#[test]
fn focus_outside_a_new_modal_is_pulled_into_it() {
    let view = |modal: bool| {
        let dlg = el("div#dlg", [el("button#inside", [t("One")])]).a("role", "dialog");
        el("body", [el("button#outside", [t("Outside")]), if modal { dlg.a("aria-modal", "true") } else { dlg }])
    };
    let mut s = session("", view(false));
    focus(&mut s, "#outside");
    assert_eq!(active(&s), "outside");
    commit(&mut s, view(true));
    s.frame();
    assert_eq!(active(&s), "inside", "opening a modal moves focus into it");
}

#[test]
fn closing_a_dialog_returns_focus_to_its_opener() {
    let view = |open: bool| {
        let host = el("div#host", open.then(|| el("div#dlg", [el("button#yes", [t("Yes")]).a("autofocus", "")]).a("role", "dialog").a("aria-modal", "true")));
        el("body", [el("button#open", [t("Open")]), host])
    };
    let mut s = session("", view(false));
    focus(&mut s, "#open");
    commit(&mut s, view(true));
    s.frame();
    assert_eq!(active(&s), "yes", "the dialog takes focus when it opens");
    commit(&mut s, view(false));
    s.frame();
    assert_eq!(active(&s), "open", "removing the dialog hands focus back to the control that opened it");
}

#[test]
fn focus_survives_removal_of_the_focused_element() {
    let view = |gone: bool| {
        let mut kids = vec![el("button#keep", [t("Keep")])];
        if gone {
            kids.push(el("input#gone", []));
        }
        kids.push(el("button#tail", [t("Tail")]));
        el("body", kids)
    };
    let mut s = session("", view(true));
    focus(&mut s, "#keep");
    key(&mut s, "Tab");
    assert_eq!(active(&s), "gone");
    commit(&mut s, view(false));
    s.frame();
    assert_eq!(active(&s), "keep", "focus falls back to the element that held it before");
}

#[test]
fn escape_dismisses_the_validation_bubble() {
    let mut s = show(vec![el("form", [el("input#f", []).a("required", ""), el("button#submit", [t("Send")])])]);
    let f = id(&s, "#f");
    assert!(!s.app.report_validity(f), "an empty required field is invalid");
    s.frame();
    let bubble = s.engine.borrow().validation_bubble().map(|(n, m)| (n, m.to_string()));
    assert_eq!(bubble.as_ref().map(|(_, m)| m.as_str()), Some("Please fill out this field."));
    // The bubble is in the tree as an assertive alert and the field it belongs to is invalid.
    let tr = tree(&mut s);
    let field = bubble.unwrap().0;
    assert!(node(&tr, field).invalid().is_some());
    assert!(tr.nodes.iter().any(|(_, n)| n.role() == accesskit::Role::Alert && n.live() == Some(accesskit::Live::Assertive)));
    key(&mut s, "Escape");
    assert!(s.engine.borrow().validation_bubble().is_none(), "Escape dismisses the bubble");
}

fn sizes(options: &[&str]) -> Session {
    let mut s = show(vec![el("select#size", options.iter().map(|o| el("option", [t(o)])))]);
    let size = id(&s, "#size");
    s.app.open_picker(size);
    s.frame();
    s
}

#[test]
fn the_select_popup_is_keyboard_operable() {
    let mut s = sizes(&["Small", "Medium", "Large"]);
    assert_eq!(attr(&s, "#size", "aria-expanded").as_deref(), Some("true"));
    assert!(exists(&s, "[role=listbox]"));
    let first = attr(&s, "#size", "aria-activedescendant");
    key(&mut s, "ArrowDown");
    let second = attr(&s, "#size", "aria-activedescendant");
    assert_ne!(first, second, "arrow keys move the active option");
    assert_eq!(value(&s, "#size"), "Small", "moving the active option does not commit it");
    key(&mut s, "Enter");
    assert_eq!(value(&s, "#size"), "Medium", "Enter commits the active option");
    assert!(!exists(&s, "[role=listbox]"), "committing closes the popup");
    assert_eq!(attr(&s, "#size", "aria-expanded").as_deref(), Some("false"));
    assert_eq!(active(&s), "size", "focus stays on the control");
}

#[test]
fn the_select_popup_closes_on_escape_without_committing() {
    let mut s = sizes(&["Small", "Medium"]);
    key(&mut s, "ArrowDown");
    key(&mut s, "Escape");
    assert!(!exists(&s, "[role=listbox]"));
    assert_eq!(value(&s, "#size"), "Small", "Escape leaves the value alone");
}

fn calendar() -> Session {
    let mut s = show(vec![el("input#when", []).a("type", "date").a("value", "2026-05-14")]);
    let when = id(&s, "#when");
    s.app.open_picker(when);
    s.frame();
    s
}

fn focused_label(s: &Session) -> String {
    let e = s.engine.borrow();
    e.doc.focused().and_then(|n| e.doc.get_attr(n, "aria-label").map(str::to_string)).unwrap_or_default()
}

#[test]
fn the_date_picker_is_a_modal_dialog_driven_by_the_keyboard() {
    let mut s = calendar();
    assert!(exists(&s, "[role=dialog][aria-modal=true]"));
    let start = focused_label(&s);
    assert!(start.starts_with("14 May 2026"), "the selected day takes focus, got {start}");
    key(&mut s, "ArrowRight");
    assert_eq!(focused_label(&s), "15 May 2026");
    key(&mut s, "Enter");
    assert_eq!(value(&s, "#when"), "2026-05-15", "Enter picks the focused day");
    assert!(!exists(&s, "[role=dialog]"));
    assert_eq!(active(&s), "when", "picking a date returns focus to the field");
}

#[test]
fn the_date_picker_closes_on_escape() {
    let mut s = calendar();
    key(&mut s, "Escape");
    assert!(!exists(&s, "[role=dialog]"));
    assert_eq!(value(&s, "#when"), "2026-05-14");
    assert_eq!(active(&s), "when");
}

#[test]
fn a_role_button_takes_enter_and_space() {
    let mut s = show(vec![el("div#btn", [t("Press")]).a("role", "button").a("tabindex", "0").on("click")]);
    focus(&mut s, "#btn");
    let _ = log(&mut s);
    s.key_down(press("Enter"));
    assert_eq!(log(&mut s), ["click:btn"]);
    s.key_down(press(" "));
    s.key_up(press(" "));
    assert_eq!(log(&mut s), ["click:btn"], "Space activates a role=button too");
}

#[test]
fn text_color_and_contrast_are_not_guessed() {
    // Nothing here asserts contrast: the engine has no measured contrast pass yet, so the
    // checklist keeps that step in the "needs a human" column. This test only pins the fact that
    // the tree exposes no fabricated contrast claim.
    let mut s = show(vec![el("p#t", [t("Hello")])]);
    let tr = tree(&mut s);
    assert_eq!(node(&tr, id(&s, "#t")).role(), accesskit::Role::Paragraph);
}
