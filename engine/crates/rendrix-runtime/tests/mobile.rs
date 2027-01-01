//! Mobile input: touch (tap / pan / fling / long press / multi-touch / `touch-action`), safe-area
//! and keyboard insets as `env()`, soft-keyboard intent, the back gesture and gamepads. Drives a
//! real `Session`, so it runs on a desktop with no device or emulator.

mod common;
use common::*;
use rendrix_host::VNode;
use rendrix_host::GamepadState;
use rendrix_runtime::Session;
use std::time::Duration;

const CSS: &str = "body{margin:0} #list{height:300px;overflow-y:auto} .row{height:50px} #btn{width:100px;height:40px}
  #pad{width:100px;height:100px;touch-action:none} #bar{height:20px;padding-top:env(safe-area-inset-top,0px);padding-bottom:env(keyboard-inset-height,0px)}
  #btn:hover{color:red}";

fn view() -> VNode {
    el("body", [
        el("button#btn", [t("tap")]).on("pointerdown pointerup pointercancel touchstart touchend mousedown mouseup click contextmenu"),
        el("input#name", []),
        el("div#pad", []).on("pointermove pointercancel touchmove"),
        el("div#bar", []),
        el("div#list", (1..=12).map(|i| el("div.row", [t(&i.to_string())]))),
    ])
}

fn page() -> Session {
    session_sized(CSS, view(), (360, 640))
}

fn scroll_top(s: &mut Session) -> f32 {
    s.frame();
    let n = id(s, "#list");
    let top = s.engine.borrow().get_scroll(n).1;
    top
}

fn kinds(s: &mut Session) -> Vec<String> {
    events(s).into_iter().map(|e| e.kind).collect()
}

#[test]
fn tap_sends_pointer_touch_then_compat_mouse_and_click_without_sticky_hover() {
    let mut s = page();
    let (x, y) = center(&mut s, "#btn");
    s.touch_start(0, x, y);
    s.touch_end(0, x, y);
    s.frame();
    let got: Vec<(String, bool)> = events(&mut s).into_iter().map(|e| (e.kind, e.touch)).collect();
    let order: Vec<&str> = got.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(order, ["pointerdown", "touchstart", "pointerup", "touchend", "mousedown", "mouseup", "click"], "event order");
    assert!(got.iter().all(|e| e.1), "every event of a tap says it came from touch: {got:?}");
    // Hover must not stick after a tap on touch devices.
    let n = id(&s, "#btn");
    assert!(!s.engine.borrow().doc.matches(n, ":hover").unwrap());
}

#[test]
fn prevent_default_on_touchstart_suppresses_compat_click() {
    let mut v = view();
    v.kids[0].on.retain(|l| l.kind != "touchstart");
    v.kids[0] = v.kids[0].clone().on_flags("touchstart", rendrix_host::events::PREVENT);
    let mut s = session_sized(CSS, v, (360, 640));
    let (x, y) = center(&mut s, "#btn");
    s.touch_start(0, x, y);
    s.touch_end(0, x, y);
    s.frame();
    let got = kinds(&mut s);
    assert!(!got.iter().any(|k| k == "click" || k == "mousedown"), "no compat events when touchstart is prevented: {got:?}");
}

#[test]
fn drag_scrolls_the_list_cancels_the_pointer_and_does_not_click() {
    let mut s = page();
    let (x, y) = center(&mut s, "#list");
    assert_eq!(scroll_top(&mut s), 0.0);
    s.touch_start(0, x, y);
    for i in 1..=10 {
        s.touch_move(0, x, y - 12.0 * i as f32);
    }
    s.touch_end(0, x, y - 120.0);
    let top = scroll_top(&mut s);
    // The pan moved the content 120px; the quick release may add a little inertia on the next frame.
    assert!(top >= 119.0, "finger moved 120px up → content scrolls at least 120px, got {top}");
    assert!(!kinds(&mut s).iter().any(|k| k == "click"), "a drag does not click");
}

#[test]
fn flick_continues_scrolling_with_inertia_then_stops() {
    let mut s = page();
    let (x, y) = center(&mut s, "#list");
    s.touch_start(0, x, y + 100.0);
    // A fast swipe: 8 samples a few ms apart.
    for i in 1..=8 {
        std::thread::sleep(Duration::from_millis(4));
        s.touch_move(0, x, y + 100.0 - 18.0 * i as f32);
    }
    s.touch_end(0, x, y + 100.0 - 18.0 * 8.0);
    let released = scroll_top(&mut s);
    let mut moving = true;
    for _ in 0..120 {
        std::thread::sleep(Duration::from_millis(8));
        if !s.frame().continuous {
            moving = false;
            break;
        }
    }
    let after = scroll_top(&mut s);
    assert!(after > released + 20.0, "fling should carry past the release point: released at {released}, ended at {after}");
    assert!(!moving || after >= 300.0, "fling must decay to a stop (or hit the end)");
}

#[test]
fn touch_action_none_blocks_panning_and_keeps_pointer_events() {
    let mut s = page();
    let (x, y) = center(&mut s, "#pad");
    s.touch_start(0, x, y);
    for i in 1..=6 {
        s.touch_move(0, x + 8.0 * i as f32, y);
    }
    s.touch_end(0, x + 48.0, y);
    let got = kinds(&mut s);
    assert!(got.iter().any(|k| k == "pointermove") && !got.iter().any(|k| k == "pointercancel"), "pointer events keep flowing under touch-action:none: {got:?}");
    assert_eq!(style(&mut s, "#pad", "touch-action"), "none");
}

#[test]
fn long_press_fires_contextmenu_and_not_click() {
    let mut s = page();
    let (x, y) = center(&mut s, "#btn");
    s.touch_start(0, x, y);
    std::thread::sleep(Duration::from_millis(560));
    s.frame();
    s.touch_end(0, x, y);
    let got = kinds(&mut s);
    assert!(got.iter().any(|k| k == "contextmenu"), "long press → contextmenu: {got:?}");
    assert!(!got.iter().any(|k| k == "click"), "long press must not click: {got:?}");
}

#[test]
fn multi_touch_reports_all_touches() {
    let mut s = session_sized(CSS, el("body", [el("div#area", []).a("style", "height:200px").on("touchstart")]), (360, 640));
    s.touch_start(0, 50.0, 20.0);
    s.touch_start(1, 60.0, 20.0);
    // The typed events carry one finger each; together they name every finger that is down.
    let all = events(&mut s);
    assert_eq!(all.iter().map(|e| e.detail).collect::<Vec<_>>(), [1, 2], "how many fingers are down");
    let got: Vec<(u32, f64)> = all.into_iter().map(|e| (e.pointer_id, e.x)).collect();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_ne!(got[0].0, got[1].0, "each finger has its own pointer id: {got:?}");
    assert_eq!((got[0].1, got[1].1), (50.0, 60.0));
    s.set_max_touch_points(5);
    assert_eq!(s.app.host.borrow().max_touch_points, 5);
    s.touch_cancel(0);
    s.touch_cancel(1);
    assert!(!s.touching());
}

#[test]
fn safe_area_and_keyboard_insets_resolve_in_css_env() {
    let mut s = page();
    let pad = |s: &mut Session| format!("{} {}", style(s, "#bar", "padding-top"), style(s, "#bar", "padding-bottom"));
    assert_eq!(pad(&mut s), "0px 0px", "env() falls back to 0 with no insets");
    s.set_safe_area(47.0, 0.0, 34.0, 0.0);
    s.set_keyboard_height(291.0);
    assert_eq!(pad(&mut s), "47px 291px");
    s.set_keyboard_height(0.0);
    assert_eq!(pad(&mut s), "47px 0px");
}

#[test]
fn text_input_intent_follows_focus_for_the_soft_keyboard() {
    let mut s = page();
    assert!(!s.frame().text_input);
    let (x, y) = center(&mut s, "#name");
    s.touch_start(0, x, y);
    s.touch_end(0, x, y);
    assert!(s.frame().text_input, "tapping an <input> should ask for the keyboard");
    let (bx, by) = center(&mut s, "#btn");
    s.touch_start(0, bx, by);
    s.touch_end(0, bx, by);
    assert!(!s.frame().text_input, "focus left the field → hide the keyboard");
}

#[test]
fn jitter_within_slop_still_taps() {
    let mut s = page();
    let (x, y) = center(&mut s, "#btn");
    s.touch_start(0, x, y);
    // 3px of finger wobble stays inside the 10px slop: still a tap.
    s.touch_move(0, x + 3.0, y - 2.0);
    s.touch_end(0, x + 3.0, y - 2.0);
    s.frame();
    let got = kinds(&mut s);
    assert!(got.iter().any(|k| k == "click"), "sub-slop movement must still tap: {got:?}");
    assert!(!got.iter().any(|k| k == "pointercancel"), "no pan, no cancel: {got:?}");
}

#[test]
fn touch_cancel_produces_no_click_and_no_fling() {
    let mut v = view();
    v.kids[4] = v.kids[4].clone().on("touchstart touchcancel touchend click");
    let mut s = session_sized(CSS, v, (360, 640));
    let (x, y) = center(&mut s, "#list");
    s.touch_start(0, x, y);
    for i in 1..=6 {
        s.touch_move(0, x, y - 15.0 * i as f32);
    }
    s.touch_cancel(0);
    s.frame();
    // A cancelled gesture scrolls nothing further and never synthesises a tap.
    assert!(!s.frame().continuous, "cancelled gesture must not start a fling");
    let got = kinds(&mut s);
    assert!(got.iter().any(|k| k == "touchcancel") && !got.iter().any(|k| k == "click" || k == "touchend"), "{got:?}");
    assert!(!s.touching());
}

fn pad(id: &str) -> GamepadState {
    GamepadState { id: id.into(), buttons: vec![0.0; 17], axes: vec![0.0; 4] }
}

fn gamepad_page() -> Session {
    session("", el("body", [el("div", []).on("gamepadconnected gamepaddisconnected")]))
}

#[test]
fn repeat_gamepad_poll_with_same_state_fires_nothing() {
    let mut s = gamepad_page();
    s.set_gamepad(0, Some(pad("Pad")));
    // The driver polls every loop turn: identical snapshots must be silent.
    s.set_gamepad(0, Some(pad("Pad")));
    s.set_gamepad(0, Some(pad("Pad")));
    assert_eq!(kinds(&mut s), ["gamepadconnected"]);
    s.set_gamepad(0, None);
    s.set_gamepad(0, None);
    assert_eq!(kinds(&mut s), ["gamepaddisconnected"]);
}

#[test]
fn gamepad_connect_state_and_disconnect() {
    let mut s = gamepad_page();
    assert!(s.app.host.borrow().gamepads.iter().flatten().next().is_none());
    let mut p = pad("Test Pad");
    s.set_gamepad(0, Some(p.clone()));
    let got: Vec<(String, u32, String)> = events(&mut s).into_iter().map(|e| (e.kind, e.detail, e.data)).collect();
    assert_eq!(got, [("gamepadconnected".to_string(), 0, "Test Pad".to_string())]);
    p.buttons[0] = 1.0;
    p.axes[1] = -0.75;
    s.set_gamepad(0, Some(p.clone()));
    assert_eq!(s.app.host.borrow().gamepads[0], Some(p));
    s.set_gamepad(0, None);
    assert_eq!(kinds(&mut s), ["gamepaddisconnected"]);
    assert!(s.app.host.borrow().gamepads.iter().flatten().next().is_none());
}

#[test]
fn mobile_user_agent_sheet_keeps_content_clear_of_system_bars() {
    let css = format!("{}body{{margin:0}} #a{{height:10px}}", rendrix_css::ua::MOBILE_USER_AGENT_CSS);
    let mut s = session_sized(&css, el("body", [el("div#a", [])]), (360, 640));
    s.set_safe_area(40.0, 0.0, 20.0, 8.0);
    s.frame();
    let n = id(&s, "#a");
    let r = s.engine.borrow().element_rect(n).unwrap();
    assert_eq!([r[0], r[1], r[2]], [8.0, 40.0, 352.0]);
}

#[test]
fn back_gesture_leaves_the_app_unless_the_page_cancels_it() {
    let mut s = page();
    assert!(s.back_requested());
    let mut s = session("", el("body", [el("div", []).on_flags("windowkey", rendrix_host::events::PREVENT)]));
    assert!(!s.back_requested());
}
