//! Regression guards that belong to no one feature: restyle equivalence, box determinism,
//! allocation and shaping budgets, first-frame telemetry, mocked dialogs and the shape of the
//! accessibility tree.

mod common;

use common::*;

use rendrix_host::{DialogOptions, VNode};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountingAlloc;

thread_local! {
    /// Bytes allocated by *this* thread; tests run on parallel threads, so a process-wide counter
    /// would attribute other tests' allocations to whichever is measuring.
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            // `try_with`: live TLS is unavailable while a thread is being torn down.
            let _ = ALLOCATED.try_with(|n| n.set(n.get() + layout.size()));
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn allocated() -> usize {
    ALLOCATED.with(|n| n.get())
}

fn paragraph(text: &str) -> VNode {
    el("p.t", [t(text)])
}

#[test]
fn restyle_equivalence_across_resize_with_static_sheets() {
    let css = "body{margin:0} #a{width:120px;height:30px;color:rgb(10,20,30)} .row{display:flex;gap:8px}";
    let mut s = session(css, el("body", [el("div.row", [el("div#a", [t("hi")])])]));
    let snap = |s: &mut rendrix_runtime::Session| {
        s.frame();
        let n = id(s, "#a");
        let e = s.engine.borrow();
        (e.computed_value(n, "width"), e.computed_value(n, "color"), e.display_list().items.len())
    };
    let before = snap(&mut s);
    s.resize(360.0, 300.0, 1.0);
    let resized = snap(&mut s);
    s.resize(400.0, 300.0, 1.0);
    let back = snap(&mut s);
    assert_eq!(before, resized, "static sheets carry no viewport dependency: resize must not restyle");
    assert_eq!(before, back);
}

#[test]
fn box_tree_build_is_deterministic() {
    let rects = || {
        let css = "body{margin:0} .c{display:flex;width:200px} .c div{flex:1;height:20px}";
        let mut s = session(css, el("body", [el("div.c", [el("div", []), el("div", [])])]));
        s.frame();
        let e = s.engine.borrow();
        let mut out: Vec<[f32; 4]> = e.doc.depth_first(e.doc.root()).into_iter().filter_map(|n| e.element_rect(n)).collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (out, e.display_list().items.len())
    };
    assert_eq!(rects(), rects());
}

#[test]
fn allocation_and_shape_budgets() {
    let view = || el("body", [paragraph("Some shaped text for the paragraph cache")]);
    let mut s = session("body{margin:0} .t{font-size:14px;width:300px}", view());
    // Idle: nothing changed, so no new shapes and bounded allocation.
    let (a0, sh0) = (allocated(), s.engine.borrow().text_system().shape_count);
    s.frame();
    let (idle_alloc, idle_shapes) = (allocated() - a0, s.engine.borrow().text_system().shape_count - sh0);
    assert_eq!(idle_shapes, 0, "idle frame must not shape");
    assert!(idle_alloc < 256 * 1024, "idle frame allocated {idle_alloc} bytes");
    // Committing an unchanged view is as cheap.
    let next = view();
    let (a, sh) = (allocated(), s.engine.borrow().text_system().shape_count);
    s.app.commit(next);
    s.frame();
    assert_eq!(s.engine.borrow().text_system().shape_count - sh, 0, "an unchanged commit must not shape");
    assert!(allocated() - a < 256 * 1024, "an unchanged commit allocated {} bytes", allocated() - a);
    // Repeated hover frames reuse the paragraph cache and stay bounded.
    s.pointer_move(10.0, 10.0);
    let (a1, sh1) = (allocated(), s.engine.borrow().text_system().shape_count);
    for _ in 0..5 {
        s.pointer_move(11.0, 10.0);
        s.pointer_move(10.0, 10.0);
        s.frame();
    }
    let (hover_alloc, hover_shapes) = (allocated() - a1, s.engine.borrow().text_system().shape_count - sh1);
    assert_eq!(hover_shapes, 0, "hover must hit the paragraph cache");
    assert!(hover_alloc < 1024 * 1024, "5 hover frames allocated {hover_alloc} bytes");
    let e = s.engine.borrow();
    let text = e.text_system();
    assert!(text.hit_rate() >= 0.0 && text.hit_rate() <= 1.0);
    assert!(text.cache_len() <= rendrix_gfx::text::PARA_CACHE_CAP);
}

#[test]
fn first_frame_breakdown_is_latched_and_idle_frames_do_not_reshape() {
    let view = el("body", [paragraph("Startup telemetry paragraph one"), paragraph("Startup telemetry paragraph two")]);
    let mut s = session("body{margin:0} .t{font-size:14px;width:200px}", view);
    let first = s.engine.borrow().stats.clone();
    assert!(first.first_style_micros > 0, "first restyle is measured");
    assert!(first.first_box_build_micros > 0, "first box build is measured");
    assert!(first.first_taffy_layout_micros > 0, "first Taffy layout is measured");
    assert!(first.first_paint_micros > 0, "first paint is measured");
    assert!(first.first_text_shape_micros > 0, "first text shaping is measured");
    assert!(first.shape_count > 0, "first frame shaped the text");
    for _ in 0..4 {
        s.frame();
    }
    let later = s.engine.borrow().stats.clone();
    assert_eq!(later.first_style_micros, first.first_style_micros);
    assert_eq!(later.first_box_build_micros, first.first_box_build_micros);
    assert_eq!(later.first_taffy_layout_micros, first.first_taffy_layout_micros);
    assert_eq!(later.first_text_shape_micros, first.first_text_shape_micros);
    assert_eq!(later.first_paint_micros, first.first_paint_micros);
    assert_eq!(s.engine.borrow().text_system().shape_count, first.shape_count, "idle frames do not reshape");
}

#[test]
fn a_mocked_dialog_answers_without_os_ui() {
    let mut s = session("", el("body", []).on("signal"));
    let ask = |s: &mut rendrix_runtime::Session, mock: Option<Vec<String>>| {
        s.app.host.borrow_mut().set_dialog_mock(Some(mock));
        s.app.host.borrow_mut().open_dialog("picked", DialogOptions::default());
        s.pump();
        s.frame();
        events(s)
    };
    let got = ask(&mut s, Some(vec!["/tmp/picked.txt".into()]));
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((got[0].kind.as_str(), got[0].name.as_str()), ("signal", "picked"));
    assert_eq!(got[0].files, ["/tmp/picked.txt"]);
    assert_eq!(got[0].data, "/tmp/picked.txt");
    // Cancelling is an answer with no files, not an error.
    let got = ask(&mut s, None);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].files.is_empty() && got[0].data.is_empty());
}

#[test]
fn a11y_tree_shape() {
    let view = el("body", [
        el("label", [t("Your name")]).a("for", "name"),
        el("input#name", []).a("type", "text").a("value", "Ada"),
        el("button#go", [t("Go")]).on("click"),
    ]);
    let mut s = session("", view);
    let update = rendrix_host::a11y::build_tree(&s.app.host.borrow());
    assert!(update.tree.is_some());
    let by_role = |role: accesskit::Role| update.nodes.iter().filter(|(_, n)| n.role() == role).count();
    assert_eq!(by_role(accesskit::Role::Window), 1);
    assert_eq!(by_role(accesskit::Role::Button), 1);
    assert_eq!(by_role(accesskit::Role::TextInput), 1);
    assert_eq!(by_role(accesskit::Role::Label), 1);
    let named: Vec<&str> = update.nodes.iter().filter_map(|(_, n)| n.label()).collect();
    assert!(named.contains(&"Go") && named.contains(&"Your name"), "{named:?}");
    assert!(update.nodes.iter().any(|(_, n)| n.value() == Some("Ada")));
    // Every non-root node has bounds.
    for (id, node) in &update.nodes {
        if id.0 != 0 {
            let b = node.bounds().expect("every node reports bounds");
            assert!(b.x1 > b.x0 && b.y1 > b.y0, "empty bounds for {id:?}");
        }
    }
    // One assistive action through the session entry points: a click at the button's centre.
    click(&mut s, "#go");
    assert_eq!(log(&mut s), ["click:go"]);
}
