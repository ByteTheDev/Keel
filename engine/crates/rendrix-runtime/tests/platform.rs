//! Application-platform behaviour: dropped files, the accessibility snapshot, several windows.

mod common;

use common::*;

#[test]
fn file_drop_delivers_drag_events_with_paths() {
    let mut s = session("", el("body", [el("div#zone", []).a("style", "width:200px;height:100px").on("dragenter dragover drop")]));
    for kind in ["dragenter", "dragover", "drop"] {
        s.files(kind, 100.0, 50.0, &["/tmp/report.csv".to_string()]);
        let got = events(&mut s);
        assert_eq!(got.len(), 1, "{kind}: {got:?}");
        assert_eq!((got[0].kind.as_str(), got[0].target.as_str()), (kind, "zone"));
        assert_eq!(got[0].files, ["/tmp/report.csv"]);
        assert_eq!((got[0].x, got[0].y), (100.0, 50.0));
    }
}

#[test]
fn a11y_snapshot_lists_roles_names_and_focus() {
    let view = el("body", [el("h1", [t("Title")]), el("label", [t("Your name")]).a("for", "name"), el("input#name", []).a("type", "text"), el("button#go", [t("Go")])]);
    let mut s = session("", view);
    let go = id(&s, "#go");
    s.app.set_focus(Some(go));
    s.frame();
    let json: serde_json::Value = serde_json::from_str(&rendrix_host::a11y::snapshot_json(&s.app.host.borrow())).unwrap();
    let items = json.as_array().unwrap();
    let has = |role: &str, name: &str| items.iter().any(|n| n["role"] == role && (name.is_empty() || n["name"] == name));
    assert!(has("Window", ""), "{json}");
    assert!(has("Heading", "Title"), "{json}");
    assert!(has("TextInput", "Your name"), "{json}");
    assert!(has("Button", "Go"), "{json}");
    assert_eq!(rendrix_host::a11y::build_tree(&s.app.host.borrow()).focus, rendrix_host::a11y::node_id(go));
}

#[test]
fn window_nodes_are_taken_out_of_the_view_that_declares_them() {
    let mut view = el("body", [
        el("p", [t("main")]),
        el("window", [el("p", [t("second")])]).a("title", "Settings").a("width", "800").a("height", "600").key("settings"),
    ]);
    let windows = rendrix_runtime::shell::take_windows(&mut view);
    assert_eq!(windows.len(), 1);
    assert_eq!((windows[0].key.as_str(), windows[0].title.as_str(), windows[0].size), ("settings", "Settings", (800, 600)));
    assert_eq!(windows[0].view.tag, "body");
    assert_eq!(view.kids.len(), 1, "the main window keeps only its own elements");
}

#[test]
fn sessions_of_different_windows_are_isolated() {
    let view = |label: &str| el("body", [el("button#b", [t(label)]).on("click"), el("input#i", [])]);
    let mut a = session("", view("a"));
    let mut b = session("", view("b"));
    click(&mut a, "#b");
    assert_eq!(log(&mut a), ["click:b"]);
    assert!(log(&mut b).is_empty(), "events stay with their window");
    let field = id(&a, "#i");
    a.app.set_focus(Some(field));
    assert_eq!((active(&a), active(&b)), ("i".to_string(), String::new()));
    a.app.host.borrow_mut().clipboard.set("copied");
    assert_eq!(text_of(&a, "#b"), "a");
    // Closing one leaves the other working.
    drop(a);
    click(&mut b, "#b");
    assert_eq!(log(&mut b), ["click:b"]);
    assert_eq!(text_of(&b, "#b"), "b");
}

#[test]
fn the_system_appearance_reaches_styles() {
    let mut s = session("#a{width:10px} @media (prefers-color-scheme: dark){#a{width:20px}}", el("body", [el("div#a", [])]));
    for (dark, width) in [(true, "20px"), (true, "20px"), (false, "10px")] {
        s.set_dark(dark);
        assert_eq!(style(&mut s, "#a", "width"), width);
    }
}

#[test]
fn concurrent_sessions_release_their_documents() {
    std::thread::scope(|scope| {
        for thread in 0..4 {
            scope.spawn(move || {
                for cycle in 0..10 {
                    let mut s = session("", el("body", [el("button#b", [t(&format!("{thread}.{cycle}"))]).on("click")]));
                    click(&mut s, "#b");
                    assert_eq!(events(&mut s).len(), 1);
                    assert_eq!(text_of(&s, "#b"), format!("{thread}.{cycle}"));
                    let engine = std::rc::Rc::downgrade(&s.engine);
                    let host = std::rc::Rc::downgrade(&s.app.host);
                    drop(s);
                    assert!(engine.upgrade().is_none() && host.upgrade().is_none());
                }
            });
        }
    });
}

#[test]
fn one_window_never_draws_anothers_content() {
    let page = |color: &str| el("body", [el("div#a", []).a("style", &format!("width:40px;height:40px;background:{color}"))]);
    let Some(mut primary) = Screen::new("body{margin:0}", page("rgb(200,0,0)"), (64, 64)) else { return };
    primary.pixel(20, 20, [200, 0, 0, 255]);
    for _ in 0..3 {
        let Some(mut child) = Screen::new("body{margin:0}", page("rgb(0,0,200)"), (64, 64)) else { return };
        child.pixel(20, 20, [0, 0, 200, 255]);
        primary.pixel(20, 20, [200, 0, 0, 255]);
        drop(child);
        primary.pixel(20, 20, [200, 0, 0, 255]);
    }
}

#[test]
fn pixels_follow_an_interaction() {
    let view = |on: bool| el("body", [el("div#b", []).a("class", if on { "on" } else { "" }).on("click")]);
    let css = "body{margin:0;background:#000} #b{width:100px;height:60px;background:rgb(200,0,0)} #b.on{background:rgb(0,200,0)}";
    let Some(mut screen) = Screen::new(css, view(false), (200, 100)) else { return };
    screen.pixel(50, 30, [200, 0, 0, 255]);
    screen.pixel(150, 80, [0, 0, 0, 255]);
    click(&mut screen.s, "#b");
    assert_eq!(events(&mut screen.s).len(), 1);
    commit(&mut screen.s, view(true));
    screen.pixel(50, 30, [0, 200, 0, 255]);
    screen.pixel(150, 80, [0, 0, 0, 255]);
}
