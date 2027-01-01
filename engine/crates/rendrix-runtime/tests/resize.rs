//! `resize`: dragging the bottom-right grip of a textarea or scroll box resizes it.

mod common;
use common::*;

fn rect(s: &mut rendrix_runtime::Session, sel: &str) -> [f32; 4] {
    s.frame();
    let n = id(s, sel);
    let r = s.engine.borrow().element_rect(n).expect("box");
    r
}

#[test]
fn dragging_the_grip_resizes() {
    let css = "body{margin:0} textarea{width:100px;height:50px;padding:4px;border:1px solid} #v{resize:vertical;overflow:auto;width:80px;height:40px;margin-top:20px;box-sizing:border-box} #no{resize:both;width:30px;height:30px}";
    let mut s = session(css, el("body", [el("textarea#t", []), el("div#v", []), el("div#no", [])]));
    let r = rect(&mut s, "#t");
    let (gx, gy) = (r[0] + r[2] - 3.0, r[1] + r[3] - 3.0);
    assert_eq!(s.engine.borrow().cursor_at(gx, gy), rendrix_css::Cursor::NwseResize);
    s.pointer_down(gx, gy, 0);
    s.pointer_move(gx + 40.0, gy + 30.0);
    s.pointer_up(gx + 40.0, gy + 30.0, 0);
    let after = rect(&mut s, "#t");
    assert!((after[2] - (r[2] + 40.0)).abs() < 1.0 && (after[3] - (r[3] + 30.0)).abs() < 1.0, "{r:?} -> {after:?}");
    // Moving after release does nothing.
    s.pointer_move(gx + 90.0, gy + 90.0);
    assert_eq!(rect(&mut s, "#t"), after);

    let r = rect(&mut s, "#v");
    let (gx, gy) = (r[0] + r[2] - 2.0, r[1] + r[3] - 2.0);
    assert_eq!(s.engine.borrow().cursor_at(gx, gy), rendrix_css::Cursor::NsResize);
    s.pointer_down(gx, gy, 0);
    s.pointer_move(gx + 50.0, gy + 25.0);
    s.pointer_up(gx + 50.0, gy + 25.0, 0);
    let after = rect(&mut s, "#v");
    assert!((after[2] - r[2]).abs() < 0.5 && (after[3] - (r[3] + 25.0)).abs() < 1.0, "vertical only: {r:?} -> {after:?}");

    // `resize` needs a non-visible overflow on ordinary boxes.
    let r = rect(&mut s, "#no");
    assert_ne!(s.engine.borrow().cursor_at(r[0] + r[2] - 2.0, r[1] + r[3] - 2.0), rendrix_css::Cursor::NwseResize);
}
