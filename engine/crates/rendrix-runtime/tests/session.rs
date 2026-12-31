//! Platform-independent integration tests: a view tree driven through `Session` with the same
//! input calls the window driver makes.

mod common;

use common::*;
use rendrix_host::VNode;
use rendrix_runtime::session::{KeyInput, Mods};
use rendrix_runtime::Session;
use std::time::Duration;

const CSS: &str = "body{margin:0;font:14px sans-serif} .row{display:flex;gap:8px;padding:8px} \
  button{width:90px;height:30px} button:hover{background:#0a0} input{width:160px;height:24px} \
  #list{height:100px;overflow:auto} #list div{height:30px} #far{margin-top:900px;height:20px}";

fn page() -> VNode {
    let button = |id: &str, label: &str| el(&format!("button#{id}"), [t(label)]).on("click mouseenter mouseleave keydown");
    let input = |id: &str| el(&format!("input#{id}"), []).on("input change focus blur");
    el("body", [
        el("div.row", [
            button("a", "A"),
            button("b", "B"),
            input("name").a("placeholder", "type here"),
            input("other"),
            el("label#lbl", [t("check me")]).a("for", "chk"),
            el("input#chk", []).a("type", "checkbox").on("change"),
        ]),
        el("textarea#ta", []).a("style", "width:200px;height:60px"),
        el("div#list", (1..=8).map(|i| el("div", [t(&i.to_string())]))).on("scroll"),
        el("div#far", []),
    ])
}

fn start() -> Session {
    session(CSS, page())
}

/// What happened since the last call, one word for each event a listener heard.
fn take(s: &mut Session) -> String {
    events(s)
        .into_iter()
        .map(|e| match e.kind.as_str() {
            "click" => format!("click:{}:{}", e.target, e.detail),
            "mouseenter" => format!("enter:{}", e.target),
            "mouseleave" => format!("leave:{}", e.target),
            "input" | "change" if e.target == "chk" => format!("chk:{}", e.checked),
            "input" => format!("input:{}:{}:{}", e.target, e.value, e.data),
            "change" => format!("change:{}:{}", e.target, e.value),
            "keydown" => format!("keydown-on-{}:{}", e.target, e.key),
            k => format!("{k}:{}", e.target),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn tap(s: &mut Session, x: f32, y: f32) {
    s.pointer_down(x, y, 0);
    s.pointer_up(x, y, 0);
}

fn key(s: &mut Session, k: KeyInput) {
    s.key_down(k.clone());
    s.key_up(k);
}

fn matches(s: &Session, selector: &str) -> bool {
    exists(s, selector)
}

fn scroll_top(s: &mut Session, selector: &str) -> f32 {
    s.frame();
    let n = id(s, selector);
    s.engine.borrow().get_scroll(n).1
}

fn page_scroll(s: &mut Session) -> f32 {
    s.frame();
    let root = s.engine.borrow().doc.document_element().unwrap();
    s.engine.borrow().get_scroll(root).1
}

#[test]
fn hover_click_and_activation_flow_through_dom_events() {
    let mut s = start();
    let (ax, ay) = center(&mut s, "#a");
    let (bx, by) = center(&mut s, "#b");
    s.pointer_move(ax, ay);
    assert!(matches(&s, "#a:hover"));
    s.pointer_move(bx, by);
    assert!(!matches(&s, "#a:hover") && matches(&s, "#b:hover"));
    assert_eq!(style(&mut s, "#b", "background-color"), "rgb(0, 170, 0)", "pseudo-class styles apply from real pointer state");
    tap(&mut s, bx, by);
    tap(&mut s, bx, by);
    assert_eq!(take(&mut s), "enter:a leave:a enter:b click:b:1 click:b:2");
    // Press on one element, release on another: click goes to the common ancestor, not to either button.
    s.pointer_down(ax, ay, 0);
    s.pointer_up(bx, by, 0);
    assert!(!take(&mut s).contains("click"));
    // Clicking the label toggles the checkbox it points to.
    let (lx, ly) = center(&mut s, "#lbl");
    tap(&mut s, lx, ly);
    let chk = id(&s, "#chk");
    assert!(s.engine.borrow().doc.is_checked(chk));
    assert!(take(&mut s).ends_with("chk:true"));
}

#[test]
fn keyboard_focus_tab_order_and_typing() {
    let mut s = start();
    let (nx, ny) = center(&mut s, "#name");
    tap(&mut s, nx, ny);
    assert_eq!(active(&s), "name");
    typed(&mut s, "héllo");
    s.key_down(press("Backspace"));
    assert_eq!(value(&s, "#name"), "héll");
    // Navigation and selection keys.
    s.key_down(press("Home"));
    s.key_down(with(shift(), "ArrowRight"));
    typed(&mut s, "J");
    assert_eq!(value(&s, "#name"), "Jéll");
    let so_far = take(&mut s);
    assert!(so_far.contains("input:name:h:h"), "input events carry the inserted text: {so_far}");
    assert!(so_far.contains("input:name:héll:"), "a deletion is an input event too: {so_far}");
    // Tab moves focus forward, fires change on the field being left, then focus on the next.
    s.key_down(press("Tab"));
    assert_eq!(active(&s), "other");
    let left = take(&mut s);
    assert!(left.contains("change:name:Jéll blur:name focus:other"), "{left}");
    s.key_down(with(shift(), "Tab"));
    assert_eq!(active(&s), "name");
}

#[test]
fn a_prevented_key_cancels_its_default_handling() {
    let view = |prevent: bool| {
        let body = el("body", [el("button#a", [t("A")]), el("button#b", [t("B")])]);
        if prevent {
            let mut body = body.on_flags("keydown", rendrix_host::events::PREVENT);
            body.on[0].filter = "tab".into();
            body
        } else {
            body
        }
    };
    let mut s = session(CSS, view(true));
    s.key_down(press("Tab"));
    assert_eq!(active(&s), "", "preventDefault on keydown stops focus from moving");
    commit(&mut s, view(false));
    s.key_down(press("Tab"));
    assert_eq!(active(&s), "a");
}

#[test]
fn enter_and_space_activate_focused_buttons() {
    let mut s = start();
    s.key_down(press("Tab"));
    assert_eq!(active(&s), "a");
    take(&mut s);
    s.key_down(press("Enter"));
    s.key_down(press(" "));
    s.key_up(press(" "));
    let log = take(&mut s);
    assert!(log.contains("keydown-on-a:Enter click:a:0 keydown-on-a: "), "{log}");
    assert_eq!(log.split(' ').filter(|w| w.starts_with("click:a")).count(), 2, "Enter and Space each activate once: {log}");
}

#[test]
fn clipboard_and_selection_editing() {
    let mut s = start();
    let (nx, ny) = center(&mut s, "#name");
    tap(&mut s, nx, ny);
    typed(&mut s, "copy me");
    s.key_down(with(ctrl(), "a"));
    s.key_down(with(ctrl(), "c"));
    let name = id(&s, "#name");
    let selection = s.engine.borrow().doc.element(name).map(|e| (e.form.selection_start, e.form.selection_end));
    assert_eq!(selection, Some((0, 7)));
    s.key_down(with(ctrl(), "x"));
    assert_eq!(value(&s, "#name"), "");
    s.key_down(with(ctrl(), "v"));
    s.key_down(with(ctrl(), "v"));
    assert_eq!(value(&s, "#name"), "copy mecopy me");
    s.key_down(with(ctrl(), "a"));
    typed(&mut s, "one two");
    take(&mut s);
    s.app.set_focus(None);
    assert!(take(&mut s).contains("blur:name"));
}

#[test]
fn textarea_multiline_editing_and_ime_commit() {
    let mut s = start();
    let (x, y) = center(&mut s, "#ta");
    tap(&mut s, x, y);
    typed(&mut s, "ab");
    s.key_down(press("Enter"));
    typed(&mut s, "cd");
    s.text_commit("日本");
    assert_eq!(value(&s, "#ta"), "ab\ncd日本");
    assert_eq!(value(&s, "#ta").chars().count(), 7);
}

#[test]
fn wheel_scrolls_the_innermost_container_then_the_document() {
    let mut s = start();
    let (lx, ly) = center(&mut s, "#list");
    s.wheel(lx, ly, 0.0, 70.0);
    assert_eq!(scroll_top(&mut s, "#list"), 70.0);
    // Scroll the list to its end; further wheel input falls through to the document.
    s.wheel(lx, ly, 0.0, 1000.0);
    assert_eq!(scroll_top(&mut s, "#list"), 140.0, "clamped: 8*30 - 100");
    assert_eq!(page_scroll(&mut s), 0.0);
    s.wheel(lx, ly, 0.0, 120.0);
    assert_eq!(page_scroll(&mut s), 120.0, "list is at its end so the page scrolls");
    // What has scrolled into that place is what gets hit there.
    assert!(s.engine.borrow().hit_test(20.0, 10.0).is_some());
}

#[test]
fn wheel_event_can_be_cancelled_by_the_page() {
    let body = el("body", [el("div", []).a("style", "height:2000px")]).on_flags("wheel", rendrix_host::events::PREVENT);
    let mut s = session(CSS, body);
    s.wheel(50.0, 250.0, 0.0, 200.0);
    assert_eq!(page_scroll(&mut s), 0.0);
    assert_eq!(events(&mut s).iter().map(|e| e.dy).collect::<Vec<_>>(), [200.0]);
}

#[test]
fn timers_and_frames_drive_updates() {
    let mut body = el("body", [el("div#out", [t("idle")])]).on("frame every");
    body.on.iter_mut().find(|l| l.kind == "every").unwrap().filter = "10".into();
    let mut s = session(CSS, body);
    let (mut frames, mut ticks) = (0, 0);
    for _ in 0..40 {
        s.frame();
        for e in events(&mut s) {
            match e.kind.as_str() {
                "frame" => frames += 1,
                "every" => ticks += 1,
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(frames >= 3, "frame events keep coming while asked for: {frames}");
    assert!(ticks >= 2, "a timer fires repeatedly: {ticks}");
}

#[test]
fn focus_visible_follows_input_modality() {
    let css = "body{margin:0} button{width:60px;height:30px} button:focus-visible{background:rgb(0,255,0)}";
    let mut s = session(css, el("body", [el("button#a", [t("A")]), el("button#b", [t("B")])]));
    let (ax, ay) = center(&mut s, "#a");
    tap(&mut s, ax, ay);
    assert_eq!(active(&s), "a");
    assert!(!matches(&s, "#a:focus-visible"));
    assert_ne!(style(&mut s, "#a", "background-color"), "rgb(0, 255, 0)");
    s.key_down(press("Tab"));
    assert_eq!(active(&s), "b");
    assert!(matches(&s, "#b:focus-visible"));
    assert_eq!(style(&mut s, "#b", "background-color"), "rgb(0, 255, 0)");
}

const RANGE_CSS: &str = "body{margin:0} input{display:block;margin:0;width:216px}";

fn ranges(value: &str, max: &str) -> VNode {
    let range = |id: &str| el(&format!("input#{id}"), []).a("type", "range").on("input change");
    el("body", [range("r").a("min", "0").a("max", max).a("step", "10").a("value", value), range("off").a("disabled", "").a("value", "20")])
}

fn range_log(s: &mut Session) -> String {
    events(s).into_iter().map(|e| format!("{}:{}:{}", e.kind, e.target, e.value)).collect::<Vec<_>>().join(" ")
}

#[test]
fn range_pointer_drag_fires_input_then_one_change() {
    let mut s = session(RANGE_CSS, ranges("100", "200"));
    let (x, y) = center(&mut s, "#r");
    // Thumb travel is 200px (216 wide, 16px thumb): one CSS px is one unit.
    s.pointer_move(x, y);
    s.pointer_down(x + 50.0, y, 0);
    assert_eq!(range_log(&mut s), "input:r:150");
    s.pointer_move(x + 52.0, y);
    assert_eq!(range_log(&mut s), "", "same step, no event");
    s.pointer_move(x + 500.0, y + 200.0);
    s.pointer_up(x + 500.0, y + 200.0, 0);
    assert_eq!(range_log(&mut s), "input:r:200 change:r:200", "drag continues outside the control");
    s.pointer_move(x - 100.0, y);
    assert_eq!(range_log(&mut s), "", "released");
}

#[test]
fn range_touch_drag_and_tap() {
    let mut s = session(RANGE_CSS, ranges("100", "200"));
    let (x, y) = center(&mut s, "#r");
    s.touch_start(0, x, y);
    s.touch_move(0, x + 30.0, y + 1.0);
    s.touch_move(0, x + 60.0, y + 2.0);
    s.touch_end(0, x + 60.0, y + 2.0);
    assert_eq!(range_log(&mut s), "input:r:130 input:r:160 change:r:160");
    s.touch_start(0, x - 40.0, y);
    s.touch_end(0, x - 40.0, y);
    assert_eq!(range_log(&mut s), "input:r:60 change:r:60");
}

#[test]
fn range_keyboard_attributes_and_disabled() {
    let mut s = session(RANGE_CSS, ranges("100", "200"));
    let r = id(&s, "#r");
    s.app.set_focus(Some(r));
    for (k, want) in [("ArrowRight", "110"), ("ArrowUp", "120"), ("ArrowLeft", "110"), ("ArrowDown", "100"), ("PageUp", "120"), ("PageDown", "100"), ("End", "200"), ("Home", "0")] {
        key(&mut s, press(k));
        assert_eq!(range_log(&mut s), format!("input:r:{want} change:r:{want}"), "{k}");
    }
    key(&mut s, press("ArrowLeft"));
    assert_eq!(range_log(&mut s), "", "at the minimum");
    // A value the application sets is snapped to the step and clamped, silently.
    commit(&mut s, ranges("74", "200"));
    assert_eq!(value(&s, "#r"), "70");
    commit(&mut s, ranges("74", "50"));
    assert_eq!(value(&s, "#r"), "50");
    assert_eq!(range_log(&mut s), "", "application changes are silent");
    let (x, y) = center(&mut s, "#off");
    tap(&mut s, x + 60.0, y);
    assert_eq!(range_log(&mut s), "");
    assert_eq!(value(&s, "#off"), "20");
}

#[test]
fn range_accessibility_role_and_value() {
    let mut s = session(RANGE_CSS, ranges("100", "200"));
    let r = id(&s, "#r");
    let tree = rendrix_host::a11y::build_tree(&s.app.host.borrow());
    let node = &tree.nodes.iter().find(|(n, _)| *n == rendrix_host::a11y::node_id(r)).unwrap().1;
    assert_eq!(node.role(), accesskit::Role::Slider);
    assert_eq!((node.numeric_value(), node.min_numeric_value(), node.max_numeric_value()), (Some(100.0), Some(0.0), Some(200.0)));
    assert!(node.supports_action(accesskit::Action::Increment));
    s.nudge_range(r, 1.0);
    assert_eq!(range_log(&mut s), "input:r:110 change:r:110");
}

#[test]
fn range_inputs_can_be_vertical_and_right_to_left() {
    let range = |id: &str, style: &str| el(&format!("input#{id}"), []).a("type", "range").a("step", "10").a("min", "0").a("max", "200").a("value", "100").a("style", style);
    let view = el("body", [
        range("v", "writing-mode: vertical-lr; height: 216px"),
        range("up", "writing-mode: vertical-lr; direction: rtl; height: 216px"),
        el("div", [range("h", "width: 216px")]).a("dir", "rtl"),
    ]);
    let mut s = session("body{margin:0}", view);
    // (control, pointer offset from its centre, value there)
    for (control, dx, dy, want) in [("#v", 0.0, 50.0, "150"), ("#up", 0.0, 50.0, "50"), ("#h", 50.0, 0.0, "50")] {
        let (x, y) = center(&mut s, control);
        tap(&mut s, x + dx, y + dy);
        assert_eq!(value(&s, control), want, "{control}");
    }
    let v = id(&s, "#v");
    let rect = s.engine.borrow().element_rect(v).unwrap();
    assert!(rect[2] < rect[3]);
    for (control, key_name, want) in [("#v", "ArrowDown", "160"), ("#v", "ArrowUp", "150"), ("#up", "ArrowUp", "60"), ("#up", "ArrowDown", "50"), ("#h", "ArrowLeft", "60"), ("#h", "ArrowRight", "50")] {
        let n = id(&s, control);
        s.app.set_focus(Some(n));
        key(&mut s, press(key_name));
        assert_eq!(value(&s, control), want, "{control} {key_name}");
    }
    let (x, y) = center(&mut s, "#v");
    s.touch_start(0, x, y);
    s.touch_move(0, x + 1.0, y + 40.0);
    s.touch_end(0, x + 1.0, y + 40.0);
    assert_eq!(value(&s, "#v"), "140");
}

#[test]
fn scroll_into_view_honours_scroll_padding_and_margin() {
    let css = "body{margin:0} #sc{height:200px;overflow:auto;scroll-padding-top:40px} #sc div{height:100px} #t{scroll-margin-top:10px}";
    let kid = |sel: &str| el(sel, []);
    let mut s = session(css, el("body", [el("div#sc", [kid("div"), kid("div"), kid("div"), kid("div#t"), kid("div"), kid("div")])]));
    let target = id(&s, "#t");
    s.app.scroll_into_view(target, "start", false);
    // #t starts at 300: 40px of header padding and 10px of margin stay above it.
    assert_eq!(scroll_top(&mut s, "#sc"), 250.0);
}

#[test]
fn a_view_transition_covers_the_next_commit_and_settles() {
    let view = |text: &str| el("body", [el("p#p", [t(text)]).a("style", "view-transition-name:title")]);
    let mut s = session("", view("old"));
    s.app.transition_next_commit();
    s.app.commit(view("new"));
    assert!(s.frame().continuous, "the transition is animating");
    assert_eq!(text_of(&s, "#p"), "new");
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(1500) && s.frame().continuous {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!s.frame().continuous, "the transition ends by itself");
}

#[cfg(target_os = "macos")]
#[test]
fn command_moves_and_deletes_to_the_end_of_the_line_on_a_mac() {
    let mut s = start();
    let (x, y) = center(&mut s, "#name");
    tap(&mut s, x, y);
    let cmd = |k: &str| with(Mods { meta: true, ..Default::default() }, k);
    typed(&mut s, "one two");
    s.key_down(cmd("ArrowLeft"));
    typed(&mut s, "<");
    s.key_down(cmd("ArrowRight"));
    typed(&mut s, ">");
    assert_eq!(value(&s, "#name"), "<one two>");
    s.key_down(press("ArrowLeft"));
    s.key_down(cmd("Backspace"));
    assert_eq!(value(&s, "#name"), ">");
    // In several lines, the arrows up and down reach the ends of the text.
    let (x, y) = center(&mut s, "#ta");
    tap(&mut s, x, y);
    typed(&mut s, "ab");
    s.key_down(press("Enter"));
    typed(&mut s, "cd");
    s.key_down(cmd("ArrowUp"));
    typed(&mut s, "<");
    s.key_down(cmd("ArrowDown"));
    typed(&mut s, ">");
    s.key_down(cmd("Backspace"));
    assert_eq!(value(&s, "#ta"), "<ab\n");
}

#[test]
fn the_system_appearance_reaches_styles() {
    let mut s = session("#a{width:10px} @media (prefers-color-scheme: dark){#a{width:20px}}", el("body", [el("div#a", [])]).on("theme"));
    for (dark, width) in [(true, "20px"), (true, "20px"), (false, "10px")] {
        s.set_dark(dark);
        assert_eq!(style(&mut s, "#a", "width"), width);
    }
    assert_eq!(events(&mut s).into_iter().map(|e| e.data).collect::<Vec<_>>(), ["dark", "light"], "one event for each change");
}

#[test]
fn mousedown_reports_click_count_and_wheel_fires_scroll_event() {
    let mut s = session(CSS, el("body", [
        el("button#a", [t("A")]).on("mousedown mouseup"),
        el("div#list", (1..=8).map(|i| el("div", [t(&i.to_string())]))).on("scroll"),
    ]));
    let (bx, by) = center(&mut s, "#a");
    for _ in 0..3 {
        tap(&mut s, bx, by);
    }
    let counts = |s: &mut Session| events(s).into_iter().map(|e| (e.kind, e.detail)).collect::<Vec<_>>();
    let got = counts(&mut s);
    let of = |kind: &str| got.iter().filter(|e| e.0 == kind).map(|e| e.1).collect::<Vec<_>>();
    assert_eq!(of("mousedown"), [1, 2, 3], "rapid clicks increment mousedown.detail");
    assert_eq!(of("mouseup"), [1, 2, 3], "mouseup.detail matches click count");
    // Clicking at a different position resets the click count to 1.
    tap(&mut s, bx + 20.0, by);
    assert_eq!(counts(&mut s), [("mousedown".to_string(), 1), ("mouseup".to_string(), 1)]);
    // Wheel scrolling dispatches a `scroll` event on the scrolled container.
    let (lx, ly) = center(&mut s, "#list");
    s.wheel(lx, ly, 0.0, 40.0);
    s.frame();
    assert_eq!(events(&mut s).into_iter().map(|e| e.kind).collect::<Vec<_>>(), ["scroll"]);
    assert_eq!(scroll_top(&mut s, "#list"), 40.0);
}
