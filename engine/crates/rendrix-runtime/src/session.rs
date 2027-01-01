//! A running window: engine + application document + the input state machine.
//!
//! `Session` is platform-independent. The window driver and the headless driver both feed it
//! pointer, wheel, touch, keyboard and text events; it turns them into events for the application
//! and default actions (focus, click activation, caret placement, text editing, Tab traversal).
//! A frame has two halves: [`Session::begin_frame`] queues what became due, the application
//! answers with a new view, and [`Session::finish_frame`] styles and lays it out.

use crate::spec::AppSpec;
use rendrix_core::{EditOp, Engine};
use rendrix_css::Cursor;
use rendrix_dom::{NodeId, NodeKind};
use rendrix_host::{App, Clipboard, EventData, GamepadState, Host, WindowCommand};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

/// Whether keys follow Mac conventions.
const MAC: bool = cfg!(target_os = "macos");

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

/// A key press as the platform reported it.
#[derive(Debug, Clone, Default)]
pub struct KeyInput {
    /// The key's meaning (`"a"`, `"Enter"`, `"ArrowLeft"`, …).
    pub key: String,
    /// The physical key (`"KeyA"`, `"Enter"`, …).
    pub code: String,
    /// Text the key produced, if any.
    pub text: Option<String>,
    pub repeat: bool,
    pub mods: Mods,
}

/// The system's clipboard.
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
pub struct SystemClipboard(Option<arboard::Clipboard>);
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
impl SystemClipboard {
    pub fn new() -> Self {
        SystemClipboard(arboard::Clipboard::new().ok())
    }
}
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}
#[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
impl Clipboard for SystemClipboard {
    fn get(&mut self) -> String {
        self.0.as_mut().and_then(|c| c.get_text().ok()).unwrap_or_default()
    }
    fn set(&mut self, text: &str) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.set_text(text.to_string());
        }
    }
}
/// Android and iOS have no system-clipboard backend here: copy and paste stay inside the app.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub type SystemClipboard = rendrix_host::MemoryClipboard;

#[derive(Debug, Clone, Default)]
pub struct FrameInfo {
    /// The engine produced a new display list.
    pub repainted: bool,
    /// Another frame is needed right away (animations, `frame` listeners).
    pub continuous: bool,
    /// Runtime-clock seconds at which something time-driven needs attention.
    pub next_wake_s: Option<f64>,
    pub cursor: Option<Cursor>,
    /// The window should close; `quit` ends the application.
    pub close: bool,
    pub quit: bool,
    pub title: Option<String>,
    pub resize: Option<(f32, f32)>,
    /// Additional desktop window commands queued for the native window driver.
    pub window_commands: Vec<WindowCommand>,
    /// A text control has focus: show the soft keyboard / enable the IME.
    pub text_input: bool,
}

struct ClickState {
    time: Instant,
    pos: (f32, f32),
    count: u32,
}

#[derive(Default)]
struct InputState {
    pos: (f32, f32),
    hover: Option<NodeId>,
    pressed: Option<NodeId>,
    buttons: u32,
    mods: Mods,
    last_click: Option<ClickState>,
    /// Text-control drag selection: (control, anchor byte offset).
    drag: Option<(NodeId, usize)>,
    /// Range input being dragged: (control, value when the drag started).
    range_drag: Option<(NodeId, String)>,
    /// A `resize` grip being dragged: (element, pointer start, border-box size at the start).
    resize_drag: Option<(NodeId, (f32, f32), (f32, f32))>,
    /// A 3D scene whose camera is being dragged: (element, last position, time of the last move).
    orbit: Option<(NodeId, (f32, f32), Instant)>,
    /// A text control with edits not yet announced with a `change` event.
    edit_dirty: Option<NodeId>,
    space_down_on: Option<NodeId>,
    window_focused: bool,
    /// Active touch points (multi-touch), oldest first.
    touches: Vec<TouchPoint>,
    /// Events being sent come from a finger.
    touch_mode: bool,
    /// Inertial scroll after a flick.
    fling: Option<Fling>,
    /// Scroll moved content under the pointer; re-hit-test hover once `engine.update` rebuilds hit boxes.
    hover_dirty: bool,
}

/// Finger travel (CSS px) before a touch stops being a tap and becomes a pan.
const TOUCH_SLOP: f32 = 10.0;
/// A stationary touch held this long fires `contextmenu` (long press).
const LONG_PRESS: std::time::Duration = std::time::Duration::from_millis(500);

struct TouchPoint {
    id: u32,
    start: (f32, f32),
    pos: (f32, f32),
    target: Option<NodeId>,
    t0: Instant,
    last_t: Instant,
    /// Smoothed finger velocity in px/s.
    vel: (f32, f32),
    panning: bool,
    /// `pointercancel` was sent (the gesture became scrolling): no more pointer events.
    pointer_cancelled: bool,
    /// A `pointerdown` listener prevents the default action: no scroll, no tap.
    prevented: bool,
    long_press_fired: bool,
    /// Pan allowed by `touch-action` at the touch target: bit 1 = x, 2 = y.
    pan_mask: u8,
    /// Value at touch start when the target is a range input.
    range_start: Option<String>,
    /// The finger is dragging the range thumb (it can no longer pan).
    sliding: bool,
}

struct Fling {
    pos: (f32, f32),
    vel: (f32, f32),
    last: Instant,
}

/// One frame's end-to-end timing and GPU counters, recorded in a bounded ring buffer while
/// `measure_gpu` is set.
#[derive(Debug, Clone, Copy)]
pub struct TimelineSample {
    pub frame: u64,
    pub style_micros: u64,
    pub layout_micros: u64,
    pub paint_micros: u64,
    pub cpu_micros: u64,
    pub gpu_micros: Option<u64>,
    pub draws: u32,
    pub passes: u32,
    pub layers: u32,
    pub layers_reused: u32,
    pub damaged_pixels: u64,
    pub pixels: u64,
    pub texture_bytes: u64,
}

/// Maximum number of frames retained in [`Session::timeline`].
pub const MAX_TIMELINE_FRAMES: usize = 180;

pub struct Session {
    pub engine: Rc<RefCell<Engine>>,
    pub app: App,
    input: InputState,
    last_cursor: Option<Cursor>,
    title: String,
    pub name: String,
    /// The modal container (`aria-modal="true"`) that currently owns the keyboard, if any.
    modal_scope: Option<NodeId>,
    /// `Document::tree_epoch` at the last focus/semantics sync.
    synced_tree_epoch: u64,
    /// Set while someone wants graphics numbers: frames are then timed on the GPU and reported.
    pub measure_gpu: bool,
    /// What the last frame drew and the renderer's texture memory, while `measure_gpu` is set.
    pub rendered: Option<(rendrix_gfx::renderer::FrameStats, u64)>,
    /// Bounded ring buffer of recent frame timings (populated only while `measure_gpu` is set).
    pub timeline: std::collections::VecDeque<TimelineSample>,
    /// The developer-tools panel, when devtools were asked for.
    pub devtools: Option<Box<crate::devtools::Devtools>>,
}

/// Does this element act as a control through `role` alone (a `<div role=button>` and friends)?
/// Such elements take the same activation keys as the native controls they imitate.
fn aria_control_role(doc: &rendrix_dom::Document, n: NodeId) -> bool {
    doc.get_attr(n, "role").map(|r| r.trim().to_ascii_lowercase()).is_some_and(|r| {
        matches!(
            r.as_str(),
            "button" | "checkbox" | "switch" | "tab" | "link" | "menuitem" | "menuitemcheckbox" | "menuitemradio" | "option" | "radio"
        )
    })
}

impl Session {
    /// A window's document, ready for its first view.
    pub fn new(spec: &AppSpec, clipboard: Box<dyn Clipboard>, viewport: (f32, f32, f32)) -> Session {
        let doc = rendrix_dom::Document::parse(&spec.html);
        let mut engine = Engine::with_document(doc, spec.assets.provider());
        engine.set_viewport(viewport.0, viewport.1, viewport.2);
        let engine = Rc::new(RefCell::new(engine));
        let host = Rc::new(RefCell::new(Host::new(engine.clone(), &spec.name, clipboard)));
        Session {
            engine,
            app: App::new(host),
            input: InputState { window_focused: true, ..Default::default() },
            last_cursor: None,
            title: spec.window_title(),
            name: spec.name.clone(),
            modal_scope: None,
            synced_tree_epoch: 0,
            measure_gpu: false,
            rendered: None,
            timeline: std::collections::VecDeque::new(),
            devtools: None,
        }
    }

    /// Run `f` on the devtools panel, if there is one.
    pub fn with_devtools<R>(&mut self, f: impl FnOnce(&mut crate::devtools::Devtools, &mut Session) -> R) -> Option<R> {
        let mut panel = self.devtools.take()?;
        let out = f(&mut panel, self);
        self.devtools = Some(panel);
        Some(out)
    }

    /// Note what the renderer drew last, if anyone is looking.
    pub fn observe(&mut self, rendered: Option<(rendrix_gfx::renderer::FrameStats, u64)>) {
        self.rendered = rendered.filter(|_| self.measure_gpu);
        if let Some((f, texture_bytes)) = self.rendered {
            let s = self.engine.borrow().stats.clone();
            if self.timeline.len() >= MAX_TIMELINE_FRAMES {
                self.timeline.pop_front();
            }
            self.timeline.push_back(TimelineSample {
                frame: s.frames,
                style_micros: s.last_style_micros,
                layout_micros: s.last_layout_micros,
                paint_micros: s.last_paint_micros,
                cpu_micros: f.cpu_micros,
                gpu_micros: f.gpu_micros.map(|v| v as u64),
                draws: f.draws as u32,
                passes: f.passes as u32,
                layers: f.layers as u32,
                layers_reused: f.layers_reused as u32,
                damaged_pixels: f.damaged_pixels,
                pixels: f.pixels,
                texture_bytes,
            });
        }
    }

    /// Continue on another device after losing one. The renderer that goes with it starts empty, so
    /// everything it needs is queued again.
    pub fn replace_gpu(&mut self, ctx: rendrix_gfx::GpuContext) {
        self.engine.borrow_mut().restage_images();
        self.app.attach_gpu(ctx);
    }

    /// The system's light or dark appearance (`prefers-color-scheme` and the `theme` event).
    pub fn set_dark(&mut self, dark: bool) {
        self.app.set_dark(dark);
    }

    /// Read every stylesheet again after files changed on disk.
    pub fn reload_styles(&mut self, version: u64) {
        let mut e = self.engine.borrow_mut();
        let links = e.doc.query_selector_all(e.doc.root(), "link[rel=stylesheet]").unwrap_or_default();
        for n in links {
            let href = e.doc.get_attr(n, "href").unwrap_or("").split('?').next().unwrap_or("").to_string();
            e.doc.set_attr(n, "href", &format!("{href}?v={version}"));
        }
    }

    pub fn now_s(&self) -> f64 {
        self.app.host.borrow().now_ms() / 1000.0
    }

    pub fn resize(&mut self, width: f32, height: f32, scale: f32) {
        self.engine.borrow_mut().set_viewport(width, height, scale);
        self.app.viewport_changed();
    }

    // ------------------------------------------------------------------------------------
    // Event plumbing
    // ------------------------------------------------------------------------------------

    /// What every event says about the pointer and the modifier keys.
    fn base(&self) -> EventData {
        let m = self.input.mods;
        EventData { x: self.input.pos.0 as f64, y: self.input.pos.1 as f64, buttons: self.input.buttons, touch: self.input.touch_mode, ctrl: m.ctrl, shift: m.shift, alt: m.alt, meta: m.meta, ..Default::default() }
    }

    fn dispatch(&mut self, ty: &str, target: Option<NodeId>) -> bool {
        let data = self.base();
        self.app.dispatch(ty, target, data)
    }

    fn dispatch_button(&mut self, ty: &str, target: Option<NodeId>, button: u32, detail: u32) -> bool {
        let data = self.base().button(button, detail);
        self.app.dispatch(ty, target, data)
    }

    fn dispatch_finger(&mut self, ty: &str, target: Option<NodeId>, id: u32) -> bool {
        let data = EventData { pointer_id: id + 2, ..self.base() };
        self.app.dispatch(ty, target, data)
    }

    /// A `touch*` event for one finger; `detail` says how many fingers are down.
    fn dispatch_touch(&mut self, ty: &str, target: Option<NodeId>, id: u32) -> bool {
        let data = EventData { pointer_id: id + 2, detail: self.input.touches.len() as u32, ..self.base() };
        self.app.dispatch(ty, target, data)
    }

    /// Files dragged over or dropped on the window at the pointer.
    pub fn files(&mut self, ty: &str, x: f32, y: f32, paths: &[String]) -> bool {
        self.input.pos = (x, y);
        let target = self.engine.borrow().hit_test(x, y).or_else(|| self.engine.borrow().doc.body());
        let data = EventData { files: paths.to_vec(), ..self.base() };
        self.app.dispatch(ty, target, data)
    }

    fn elements_on_path(&self, id: Option<NodeId>) -> Vec<NodeId> {
        let e = self.engine.borrow();
        match id {
            Some(n) => e.doc.event_path(n).into_iter().filter(|x| matches!(e.doc.node(*x).kind, NodeKind::Element(_))).collect(),
            None => vec![],
        }
    }

    fn set_hover(&mut self, new: Option<NodeId>) {
        let old = self.input.hover;
        if old == new {
            return;
        }
        let (old_path, new_path) = (self.elements_on_path(old), self.elements_on_path(new));
        if let Some(o) = old {
            self.dispatch("pointerout", Some(o));
            self.dispatch("mouseout", Some(o));
            for n in old_path.iter().filter(|n| !new_path.contains(n)) {
                self.dispatch("pointerleave", Some(*n));
                self.dispatch("mouseleave", Some(*n));
            }
        }
        self.engine.borrow_mut().doc.set_hover_chain(new);
        self.input.hover = new;
        if let Some(n) = new {
            self.dispatch("pointerover", Some(n));
            self.dispatch("mouseover", Some(n));
            for e in new_path.iter().rev().filter(|e| !old_path.contains(e)) {
                self.dispatch("pointerenter", Some(*e));
                self.dispatch("mouseenter", Some(*e));
            }
        }
    }

    /// The 3D scene at a node whose camera controls satisfy `wanted`.
    fn scene_controls(&self, target: Option<NodeId>, wanted: impl Fn(&rendrix_gfx::scene3d_fx::Controls) -> bool) -> Option<NodeId> {
        let n = target?;
        let e = self.engine.borrow();
        e.display_list().scenes.as_ref()?.get(n as u64).filter(|s| wanted(&s.controls)).map(|_| n)
    }

    fn change_view(&mut self, scene: NodeId, change: impl FnOnce(&mut rendrix_gfx::scene3d_fx::Controls)) {
        let mut e = self.engine.borrow_mut();
        // The scene may have gone away in the middle of a drag.
        if e.scenes_mut().with_controls(scene as u64, change).is_ok() {
            e.doc.dirty.paint = true;
        }
    }

    fn orbit_start(&mut self, scene: NodeId, x: f32, y: f32) {
        self.input.orbit = Some((scene, (x, y), Instant::now()));
        self.change_view(scene, |c| c.grab());
    }

    fn orbit_move(&mut self, x: f32, y: f32) {
        let Some((scene, (x0, y0), last)) = self.input.orbit else { return };
        if (x, y) == (x0, y0) {
            return;
        }
        let now = Instant::now();
        self.input.orbit = Some((scene, (x, y), now));
        // The same gesture turns the view equally far at any size of the element.
        let height = self.engine.borrow().element_rect(scene).map_or(1.0, |r| r[3].max(1.0));
        let dt = now.duration_since(last).as_secs_f32();
        self.change_view(scene, |c| c.turn((x - x0) / height, (y - y0) / height, dt));
    }

    fn orbit_end(&mut self) {
        if let Some((scene, _, last)) = self.input.orbit.take() {
            let still = last.elapsed().as_secs_f32();
            self.change_view(scene, |c| c.release(still));
        }
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) {
        self.pointer_move_inner(x, y, true);
    }

    fn pointer_move_inner(&mut self, x: f32, y: f32, emit_pointer: bool) {
        self.input.pos = (x, y);
        if self.with_devtools(|d, s| d.pointer_move(s, x, y)) == Some(true) {
            return;
        }
        self.engine.borrow_mut().set_pointer(x, y);
        let target = self.engine.borrow().hit_test(x, y);
        self.set_hover(target);
        if let Some(t) = target {
            if emit_pointer {
                self.dispatch("pointermove", Some(t));
            }
            self.dispatch("mousemove", Some(t));
        }
        if let Some(id) = self.input.range_drag.as_ref().map(|d| d.0) {
            self.slide_range(id, x, y);
        }
        if !self.input.touch_mode {
            self.orbit_move(x, y);
        }
        if let Some((id, (x0, y0), (w0, h0))) = self.input.resize_drag {
            self.engine.borrow_mut().resize_to(id, w0 + x - x0, h0 + y - y0);
        }
        if let Some((c, anchor)) = self.input.drag {
            let off = self.engine.borrow().text_offset_at(c, x, y);
            if let Some(off) = off {
                self.engine.borrow_mut().doc.set_selection(c, anchor, off);
                self.engine.borrow_mut().reset_caret();
            }
        }
    }

    /// Move a range input to the pointer position, announcing `input` if the value changed.
    fn slide_range(&mut self, id: NodeId, x: f32, y: f32) {
        let v = self.engine.borrow().range_value_at(id, x, y);
        if let Some(v) = v {
            self.input_range(id, v);
        }
    }

    fn input_range(&mut self, id: NodeId, v: f64) -> bool {
        let changed = self.engine.borrow_mut().doc.set_range_value(id, v);
        if changed {
            self.app.fire_input(id, None);
        }
        changed
    }

    /// Fire `change` if a finished range interaction left a different value.
    fn commit_range(&mut self, id: NodeId, start: &str) {
        if self.engine.borrow().doc.value(id) != start {
            self.app.fire_change(id);
        }
    }

    /// A discrete user adjustment of a range input (keyboard or assistive technology):
    /// `input` and `change` fire together. No-op on disabled controls.
    pub fn adjust_range(&mut self, id: NodeId, v: f64) {
        if self.engine.borrow().doc.has_attr(id, "disabled") {
            return;
        }
        if self.input_range(id, v) {
            self.app.fire_change(id);
        }
    }

    /// Assistive-technology increment (`steps > 0`) or decrement of a range input.
    pub fn nudge_range(&mut self, id: NodeId, steps: f64) {
        let state = self.engine.borrow().doc.range_state(id);
        if let Some(r) = state {
            self.adjust_range(id, r.value + steps * r.arrow_step());
        }
    }

    fn focus_target(&self, mut n: NodeId) -> Option<NodeId> {
        let e = self.engine.borrow();
        loop {
            if e.doc.is_focusable(n) {
                return Some(n);
            }
            match e.doc.parent(n) {
                Some(p) if e.doc.element(p).is_some() => n = p,
                _ => return None,
            }
        }
    }

    fn move_focus(&mut self, to: Option<NodeId>) {
        let current = self.engine.borrow().doc.focused();
        if current == to {
            return;
        }
        if let Some(dirty) = self.input.edit_dirty.take() {
            if Some(dirty) != to {
                self.app.fire_change(dirty);
            }
        }
        self.app.set_focus(to);
    }

    pub fn pointer_down(&mut self, x: f32, y: f32, button: u32) {
        self.input.fling = None;
        self.pointer_down_inner(x, y, button, true);
    }

    fn pointer_down_inner(&mut self, x: f32, y: f32, button: u32, emit_pointer: bool) {
        self.input.pos = (x, y);
        if self.with_devtools(|d, s| d.pointer_down(s, x, y)) == Some(true) {
            return;
        }
        let target = self.engine.borrow().hit_test(x, y);
        self.set_hover(target);
        let bit = match button {
            0 => 1,
            1 => 4,
            2 => 2,
            _ => 0,
        };
        self.input.buttons |= bit;
        if button == 0 {
            self.engine.borrow_mut().set_pointer_down(true);
        }
        let Some(t) = target else {
            self.move_focus(None);
            return;
        };
        if button == 0 {
            self.engine.borrow_mut().doc.set_active_chain(Some(t));
            self.input.pressed = Some(t);
        }
        // Click counting for `event.detail` on pointerdown/pointerup/click and double/triple-click selection.
        let count = if button == 0 {
            let now = Instant::now();
            let count = match &self.input.last_click {
                Some(c) if now.duration_since(c.time).as_millis() < 450 && (c.pos.0 - x).abs() < 5.0 && (c.pos.1 - y).abs() < 5.0 => c.count + 1,
                _ => 1,
            };
            self.input.last_click = Some(ClickState { time: now, pos: (x, y), count });
            count
        } else {
            1
        };
        // Both are delivered even when the first prevents the default, as in a browser.
        let ok_pointer = !emit_pointer || self.dispatch_button("pointerdown", Some(t), button, count);
        let ok_mouse = self.dispatch_button("mousedown", Some(t), button, count);
        if !(ok_pointer && ok_mouse) || button != 0 {
            return;
        }
        // The `resize` grip takes the drag before focus or text selection see it.
        let grip = self.engine.borrow().resize_grip_at(x, y);
        if let Some(g) = grip {
            let rect = self.engine.borrow().element_rect(g);
            if let Some(r) = rect {
                self.input.resize_drag = Some((g, (x, y), (r[2], r[3])));
                return;
            }
        }
        if let Some(scene) = self.scene_controls(target, |c| c.drag).filter(|_| !self.input.touch_mode) {
            self.orbit_start(scene, x, y);
        }
        // Pointer focus suppresses :focus-visible (keyboard focus shows it).
        self.engine.borrow_mut().doc.focus_modality_keyboard = false;
        let f = self.focus_target(t);
        self.move_focus(f);
        if let Some(f) = f {
            if f == t && self.engine.borrow().doc.is_range_input(f) {
                let start = self.engine.borrow().doc.value(f);
                self.input.range_drag = Some((f, start));
                self.slide_range(f, x, y);
            }
            let is_text = self.engine.borrow().doc.is_text_control(f);
            if is_text {
                let off = self.engine.borrow().text_offset_at(f, x, y).unwrap_or(0);
                let value = self.engine.borrow().doc.value(f);
                let (a, b) = match count {
                    1 => (off, off),
                    2 => word_bounds(&value, off),
                    _ => (0, value.len()),
                };
                self.engine.borrow_mut().doc.set_selection(f, a, b);
                self.engine.borrow_mut().reset_caret();
                self.input.drag = if count == 1 { Some((f, off)) } else { None };
            }
        }
    }

    pub fn pointer_up(&mut self, x: f32, y: f32, button: u32) {
        self.pointer_up_inner(x, y, button, true);
    }

    fn pointer_up_inner(&mut self, x: f32, y: f32, button: u32, emit_pointer: bool) {
        self.input.pos = (x, y);
        if self.with_devtools(|d, _| d.pointer_up()) == Some(true) {
            return;
        }
        let target = self.engine.borrow().hit_test(x, y);
        let bit = match button {
            0 => 1,
            1 => 4,
            2 => 2,
            _ => 0,
        };
        self.input.buttons &= !bit;
        if button == 0 {
            self.engine.borrow_mut().set_pointer_down(false);
        }
        self.input.drag = None;
        if button == 0 {
            self.input.resize_drag = None;
            if !self.input.touch_mode {
                self.orbit_end();
            }
        }
        if let Some(t) = target {
            let up_count = if button == 0 { self.input.last_click.as_ref().map(|c| c.count).unwrap_or(1) } else { 1 };
            if emit_pointer {
                self.dispatch_button("pointerup", Some(t), button, up_count);
            }
            self.dispatch_button("mouseup", Some(t), button, up_count);
        }
        if button == 0 {
            if let Some((id, start)) = self.input.range_drag.take() {
                self.commit_range(id, &start);
            }
            self.engine.borrow_mut().doc.set_active_chain(None);
            let pressed = self.input.pressed.take();
            if let (Some(p), Some(t)) = (pressed, target) {
                // `click` goes to the nearest common ancestor of the press and release targets.
                let common = {
                    let e = self.engine.borrow();
                    let pa = e.doc.event_path(p);
                    e.doc.event_path(t).into_iter().find(|n| pa.contains(n) && e.doc.element(*n).is_some())
                };
                if let Some(c) = common {
                    let count = self.input.last_click.as_ref().map(|c| c.count).unwrap_or(1);
                    self.dispatch_button("click", Some(c), 0, count);
                    if count == 2 {
                        self.dispatch_button("dblclick", Some(c), 0, 2);
                    }
                }
            }
        } else if button == 2 {
            if let Some(t) = target {
                self.dispatch_button("contextmenu", Some(t), 2, 0);
            }
        } else if button == 1 {
            if let Some(t) = target {
                self.dispatch_button("auxclick", Some(t), 1, 1);
            }
        }
    }

    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        self.input.fling = None;
        self.input.pos = (x, y);
        let target = self.engine.borrow().hit_test(x, y).or_else(|| self.engine.borrow().doc.body());
        let allowed = {
            let data = EventData { dx: dx as f64, dy: dy as f64, ..self.base() };
            self.app.dispatch("wheel", target, data)
        };
        if let Some(scene) = self.scene_controls(target, |c| c.zoom).filter(|_| allowed && dy != 0.0) {
            self.change_view(scene, |c| c.zoom_by((dy * 0.002).exp()));
            return;
        }
        if allowed {
            let scrolled = self.engine.borrow_mut().scroll_by(x, y, dx, dy);
            if scrolled {
                self.input.hover_dirty = true;
                self.app.flush_scroll_events();
            }
        }
    }

    // ------------------------------------------------------------------------------------
    // Touch (phones, tablets, touch screens)
    //
    // `pointerdown/move/up` while the finger is down; a drag past the slop scrolls the nearest
    // scroller (with a flick fling) and sends `pointercancel`; a tap clicks; a long press sends
    // `contextmenu`. Hover never sticks after a tap. `touch-action` limits which axes may pan, and
    // a `pointerdown` listener that prevents the default turns panning and taps off.
    // ------------------------------------------------------------------------------------

    /// Effective `touch-action` pan mask at a node: the intersection along the ancestor chain.
    fn pan_mask_at(&self, n: Option<NodeId>) -> u8 {
        let e = self.engine.borrow();
        let mut mask = 7u8;
        let mut cur = n;
        while let Some(id) = cur {
            if let Some(s) = e.style_of(id) {
                mask &= s.touch_action;
            }
            cur = e.doc.parent(id);
        }
        mask & 3
    }

    pub fn touch_start(&mut self, id: u32, x: f32, y: f32) {
        self.input.fling = None;
        self.input.pos = (x, y);
        self.input.touch_mode = true;
        let target = self.engine.borrow().hit_test(x, y);
        let primary = self.input.touches.is_empty();
        if primary {
            self.set_hover(target);
        }
        let now = Instant::now();
        let mut pan_mask = self.pan_mask_at(target);
        let range_start = target.and_then(|t| {
            let e = self.engine.borrow();
            (e.doc.is_range_input(t) && !e.doc.has_attr(t, "disabled")).then(|| e.doc.value(t))
        });
        if let (Some(_), Some(t)) = (&range_start, target) {
            // Movement along the track drags the thumb; the other axis may still pan.
            pan_mask &= if self.engine.borrow().range_orientation(t).0 { 1 } else { 2 };
        }
        // A scene with camera controls takes the drag instead of the scroller around it.
        if let Some(scene) = self.scene_controls(target, |c| c.drag) {
            pan_mask = 0;
            if primary {
                self.orbit_start(scene, x, y);
            }
        }
        self.input.touches.push(TouchPoint { id, start: (x, y), pos: (x, y), target, t0: now, last_t: now, vel: (0.0, 0.0), panning: false, pointer_cancelled: false, prevented: false, long_press_fired: false, pan_mask, range_start, sliding: false });
        self.input.buttons |= 1;
        if let Some(t) = target {
            if primary {
                self.engine.borrow_mut().doc.set_active_chain(Some(t));
                self.input.pressed = Some(t);
            }
            let ok_pointer = self.dispatch_finger("pointerdown", Some(t), id);
            let ok_touch = self.dispatch_touch("touchstart", Some(t), id);
            if !(ok_pointer && ok_touch) {
                if let Some(tp) = self.input.touches.iter_mut().find(|t| t.id == id) {
                    tp.prevented = true;
                }
            }
        }
        self.input.touch_mode = false;
    }

    pub fn touch_move(&mut self, id: u32, x: f32, y: f32) {
        let Some(i) = self.input.touches.iter().position(|t| t.id == id) else { return };
        self.input.pos = (x, y);
        let now = Instant::now();
        let (prev, target) = {
            let tp = &mut self.input.touches[i];
            let dt = now.duration_since(tp.last_t).as_secs_f32().max(0.001);
            let inst = ((x - tp.pos.0) / dt, (y - tp.pos.1) / dt);
            // Exponential smoothing keeps a final slow-down from being lost in a single noisy sample.
            tp.vel = if tp.vel == (0.0, 0.0) { inst } else { (tp.vel.0 * 0.4 + inst.0 * 0.6, tp.vel.1 * 0.4 + inst.1 * 0.6) };
            let prev = tp.pos;
            tp.pos = (x, y);
            tp.last_t = now;
            (prev, tp.target)
        };
        if (x, y) == prev {
            return;
        }
        self.input.touch_mode = true;
        let (cancelled, panning) = {
            let tp = &self.input.touches[i];
            (tp.pointer_cancelled, tp.panning)
        };
        if let Some(t) = target {
            if !cancelled && !self.dispatch_finger("pointermove", Some(t), id) {
                self.input.touches[i].prevented = true;
            }
            if !self.dispatch_touch("touchmove", Some(t), id) {
                self.input.touches[i].prevented = true;
            }
        }
        let slide = {
            let tp = &mut self.input.touches[i];
            let (dx, dy) = ((x - tp.start.0).abs(), (y - tp.start.1).abs());
            let vertical = target.is_some_and(|t| self.engine.borrow().range_orientation(t).0);
            let (along, across) = if vertical { (dy, dx) } else { (dx, dy) };
            if tp.range_start.is_some() && !tp.panning && !tp.prevented && along > 4.0 && along > across {
                tp.sliding = true;
                tp.pan_mask = 0;
            }
            tp.sliding
        };
        if slide {
            if let Some(t) = target {
                self.slide_range(t, x, y);
            }
        }
        if let Some((scene, ..)) = self.input.orbit {
            match self.input.touches.as_slice() {
                _ if self.input.touches[i].prevented => {}
                [_] => self.orbit_move(x, y),
                // Two fingers zoom by the change of the distance between them.
                [a, b, ..] if i < 2 => {
                    let other = if i == 0 { b.pos } else { a.pos };
                    let apart = |p: (f32, f32)| (p.0 - other.0).hypot(p.1 - other.1).max(8.0);
                    let factor = apart(prev) / apart((x, y));
                    self.change_view(scene, |c| if c.zoom { c.zoom_by(factor) });
                }
                _ => {}
            }
        }
        let (prevented, start, pan_mask) = {
            let tp = &self.input.touches[i];
            (tp.prevented, tp.start, tp.pan_mask)
        };
        if !prevented {
            if !panning && pan_mask != 0 && ((x - start.0).powi(2) + (y - start.1).powi(2)).sqrt() > TOUCH_SLOP {
                self.input.touches[i].panning = true;
                if let Some(t) = target {
                    if !cancelled {
                        self.dispatch_finger("pointercancel", Some(t), id);
                    }
                }
                self.input.touches[i].pointer_cancelled = true;
                self.engine.borrow_mut().doc.set_active_chain(None);
                self.input.pressed = None;
            }
            if self.input.touches[i].panning && i == 0 {
                let dx = if pan_mask & 1 != 0 { prev.0 - x } else { 0.0 };
                let dy = if pan_mask & 2 != 0 { prev.1 - y } else { 0.0 };
                if dx != 0.0 || dy != 0.0 {
                    if self.engine.borrow_mut().scroll_by(x, y, dx, dy) {
                        self.app.flush_scroll_events();
                    }
                }
            }
        }
        self.input.touch_mode = false;
    }

    pub fn touch_end(&mut self, id: u32, x: f32, y: f32) {
        self.touch_finish(id, x, y, false);
    }

    /// The system took the touch (palm rejection, gesture, app switch): no tap, no fling.
    pub fn touch_cancel(&mut self, id: u32) {
        let pos = self.input.touches.iter().find(|t| t.id == id).map(|t| t.pos);
        if let Some((x, y)) = pos {
            self.touch_finish(id, x, y, true);
        }
    }

    fn touch_finish(&mut self, id: u32, x: f32, y: f32, cancelled: bool) {
        let Some(i) = self.input.touches.iter().position(|t| t.id == id) else { return };
        let mut tp = self.input.touches.remove(i);
        tp.pos = (x, y);
        self.input.pos = (x, y);
        self.input.touch_mode = true;
        let released = match tp.target.filter(|_| !tp.pointer_cancelled) {
            Some(t) => self.dispatch_finger(if cancelled { "pointercancel" } else { "pointerup" }, Some(t), id),
            None => true,
        };
        let ended = match tp.target {
            Some(t) => self.dispatch_touch(if cancelled { "touchcancel" } else { "touchend" }, Some(t), id),
            None => true,
        };
        if let (true, Some(t), Some(start)) = (tp.sliding, tp.target, tp.range_start.as_deref()) {
            self.commit_range(t, start);
        }
        let last = self.input.touches.is_empty();
        if last {
            self.orbit_end();
        } else if let (Some((_, pos, _)), [rest]) = (&mut self.input.orbit, self.input.touches.as_slice()) {
            // Carry on from the finger that is left, without a jump.
            *pos = rest.pos;
        }
        let moved = ((x - tp.start.0).powi(2) + (y - tp.start.1).powi(2)).sqrt() > TOUCH_SLOP;
        if last {
            self.input.buttons &= !1;
            self.engine.borrow_mut().doc.set_active_chain(None);
            self.input.pressed = None;
        }
        let is_tap = !cancelled && last && !tp.panning && !tp.prevented && !tp.long_press_fired && released && ended && !moved;
        if is_tap {
            // Focus, caret, `click` and the compatibility mouse events; the pointer events were
            // sent while the finger was down.
            self.pointer_move_inner(x, y, false);
            self.pointer_down_inner(x, y, 0, false);
            self.pointer_up_inner(x, y, 0, false);
        } else if !cancelled && last && tp.panning && !tp.prevented {
            let v = tp.vel;
            // A finger that stopped before lifting must not fling: require a recent movement sample.
            let fresh = Instant::now().duration_since(tp.last_t).as_millis() < 80;
            let (vx, vy) = (if tp.pan_mask & 1 != 0 { v.0 } else { 0.0 }, if tp.pan_mask & 2 != 0 { v.1 } else { 0.0 });
            if fresh && (vx * vx + vy * vy).sqrt() > 120.0 {
                self.input.fling = Some(Fling { pos: (x, y), vel: (vx.clamp(-6000.0, 6000.0), vy.clamp(-6000.0, 6000.0)), last: Instant::now() });
            }
        }
        if last {
            self.set_hover(None);
        }
        self.input.touch_mode = false;
    }

    /// Whether a finger is currently down (drivers keep the frame loop awake for flings/long press).
    pub fn touching(&self) -> bool {
        !self.input.touches.is_empty()
    }

    fn step_fling(&mut self) -> bool {
        let Some(f) = self.input.fling.as_mut() else { return false };
        let now = Instant::now();
        let dt = now.duration_since(f.last).as_secs_f32().clamp(0.0, 0.05);
        f.last = now;
        // Finger-velocity to content delta is the inverse sign; friction is about 0.95 per 60 Hz frame.
        let (dx, dy) = (-f.vel.0 * dt, -f.vel.1 * dt);
        let decay = (-3.0 * dt).exp();
        f.vel = (f.vel.0 * decay, f.vel.1 * decay);
        let (pos, slow) = (f.pos, (f.vel.0 * f.vel.0 + f.vel.1 * f.vel.1).sqrt() < 20.0);
        let moved = self.engine.borrow_mut().scroll_by(pos.0, pos.1, dx, dy);
        if moved {
            self.input.hover_dirty = true;
        }
        if moved {
            self.app.flush_scroll_events();
        }
        if !moved || slow {
            self.input.fling = None;
            return false;
        }
        true
    }

    /// Fire `contextmenu` for touches held past [`LONG_PRESS`]. Returns time until the next one is due.
    fn step_long_press(&mut self) -> Option<std::time::Duration> {
        let now = Instant::now();
        let mut due: Vec<Option<NodeId>> = Vec::new();
        let mut next: Option<std::time::Duration> = None;
        for tp in self.input.touches.iter_mut() {
            if tp.panning || tp.prevented || tp.long_press_fired {
                continue;
            }
            if ((tp.pos.0 - tp.start.0).powi(2) + (tp.pos.1 - tp.start.1).powi(2)).sqrt() > TOUCH_SLOP {
                continue;
            }
            let held = now.duration_since(tp.t0);
            if held >= LONG_PRESS {
                tp.long_press_fired = true;
                due.push(tp.target);
            } else {
                let left = LONG_PRESS - held;
                next = Some(next.map_or(left, |n| n.min(left)));
            }
        }
        for target in due.into_iter().flatten() {
            self.input.touch_mode = true;
            self.dispatch_button("contextmenu", Some(target), 2, 0);
            self.input.touch_mode = false;
        }
        next
    }

    // ------------------------------------------------------------------------------------
    // Safe area, on-screen keyboard, gamepads
    // ------------------------------------------------------------------------------------

    /// Notch / system-bar insets in CSS px, exposed to CSS as `env(safe-area-inset-*)`.
    pub fn set_safe_area(&mut self, top: f32, right: f32, bottom: f32, left: f32) {
        self.engine.borrow_mut().set_safe_area([top.max(0.0), right.max(0.0), bottom.max(0.0), left.max(0.0)]);
    }

    /// On-screen keyboard height in CSS px (`env(keyboard-inset-height)`); 0 when hidden. When it
    /// opens over a focused text control the control is scrolled into view.
    pub fn set_keyboard_height(&mut self, height: f32) {
        let was = self.engine.borrow().keyboard_h;
        self.engine.borrow_mut().set_keyboard_inset(height.max(0.0));
        if height > 0.0 && was <= 0.0 && self.wants_text_input() {
            let focused = self.engine.borrow().doc.focused();
            if let Some(n) = focused {
                self.app.scroll_into_view(n, "start", false);
            }
        }
    }

    /// A text control has focus: drivers should show the soft keyboard / enable the IME.
    pub fn wants_text_input(&self) -> bool {
        let e = self.engine.borrow();
        e.doc.focused().is_some_and(|n| e.doc.is_text_control(n))
    }

    /// Touch points the device supports (0 = no touch screen).
    pub fn set_max_touch_points(&mut self, n: u32) {
        self.app.host.borrow_mut().max_touch_points = n;
    }

    /// Report the current state of gamepad `index` (`None` = disconnected), in the W3C standard
    /// layout. Drivers call this every frame; changes of the connection become events.
    pub fn set_gamepad(&mut self, index: usize, state: Option<GamepadState>) {
        let prev = {
            let mut h = self.app.host.borrow_mut();
            if h.gamepads.len() <= index {
                if state.is_none() {
                    return;
                }
                h.gamepads.resize(index + 1, None);
            }
            std::mem::replace(&mut h.gamepads[index], state.clone())
        };
        self.app.gamepad_changed(index, prev.as_ref(), state.as_ref());
    }

    // ------------------------------------------------------------------------------------
    // Keyboard
    // ------------------------------------------------------------------------------------

    pub fn set_mods(&mut self, mods: Mods) {
        self.input.mods = mods;
    }

    fn key_event(&mut self, ty: &str, k: &KeyInput, target: Option<NodeId>) -> bool {
        self.input.mods = k.mods;
        let data = EventData { key: k.key.clone(), code: k.code.clone(), repeat: k.repeat, ..self.base() };
        self.app.dispatch(ty, target, data)
    }

    fn key_target(&self) -> Option<NodeId> {
        let e = self.engine.borrow();
        e.doc.focused().or_else(|| e.doc.body())
    }

    /// Returns whether the application let the default action happen.
    pub fn key_down(&mut self, k: KeyInput) -> bool {
        if self.with_devtools(|d, s| d.key(s, &k.key, k.mods.ctrl || k.mods.meta, k.mods.shift)) == Some(true) {
            return false;
        }
        let target = self.key_target();
        let allowed = self.key_event("keydown", &k, target);
        if allowed {
            self.default_key_action(&k, target);
        }
        allowed
    }

    /// The system's back gesture or button. It reaches `keydown` and `windowkey` listeners as
    /// the key `GoBack`; returns whether the application should leave, which is when none of
    /// them claimed it.
    pub fn back_requested(&mut self) -> bool {
        self.key_down(KeyInput { key: "GoBack".into(), code: "GoBack".into(), text: None, repeat: false, mods: self.input.mods })
    }

    pub fn key_up(&mut self, k: KeyInput) {
        let target = self.key_target();
        let allowed = self.key_event("keyup", &k, target);
        if k.key == " " && allowed {
            if let (Some(t), Some(down)) = (target, self.input.space_down_on.take()) {
                if t == down && self.is_click_on_space(t) {
                    self.dispatch_button("click", Some(t), 0, 0);
                }
            }
        }
    }

    fn is_click_on_space(&self, n: NodeId) -> bool {
        let e = self.engine.borrow();
        match e.doc.tag(n) {
            Some("button" | "summary") => true,
            Some("input") => matches!(e.doc.get_attr(n, "type").map(|t| t.to_ascii_lowercase()).as_deref(), Some("checkbox" | "radio" | "button" | "submit" | "reset")),
            _ => aria_control_role(&e.doc, n),
        }
    }

    /// The Tab order, restricted to `scope` (a modal container) when one is open.
    fn focusables_within(&self, scope: Option<NodeId>) -> Vec<NodeId> {
        let e = self.engine.borrow();
        let mut positive: Vec<(i32, NodeId)> = Vec::new();
        let mut zero: Vec<NodeId> = Vec::new();
        for n in e.doc.depth_first(e.doc.root()) {
            if !e.doc.is_tab_focusable(n) || e.element_rect(n).is_none() {
                continue;
            }
            if let Some(s) = scope {
                if !e.doc.contains(s, n) {
                    continue;
                }
            }
            match e.doc.get_attr(n, "tabindex").and_then(|t| t.trim().parse::<i32>().ok()) {
                Some(t) if t > 0 => positive.push((t, n)),
                Some(t) if t < 0 => {}
                _ => zero.push(n),
            }
        }
        positive.sort_by_key(|(t, _)| *t);
        positive.into_iter().map(|(_, n)| n).chain(zero).collect()
    }

    /// The topmost modal dialog, or painted container with `aria-modal="true"`. While one is open the
    /// Tab order stays inside it; the topmost wins when dialogs nest.
    pub fn modal_scope(&self) -> Option<NodeId> {
        if let Some(dialog) = self.app.top_modal() {
            return Some(dialog);
        }
        let e = self.engine.borrow();
        let doc = &e.doc;
        // No element has ever carried `aria-modal`: skip the whole-tree walk.
        if !doc.has_aria_modal {
            return None;
        }
        let mut scope = None;
        for n in doc.depth_first(doc.root()) {
            if doc.get_attr(n, "aria-modal").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")) && e.element_rect(n).is_some() {
                scope = Some(n);
            }
        }
        scope
    }

    /// Keep focus meaningful across DOM mutation: if the focused element (or the dialog holding it)
    /// went away, hand focus back to the control that opened it, and when a modal dialog is open
    /// pull focus into it. Runs only when the document's semantics may have changed.
    fn sync_focus(&mut self) {
        let epoch = self.engine.borrow().doc.tree_epoch;
        if epoch == self.synced_tree_epoch {
            return;
        }
        self.synced_tree_epoch = epoch;
        self.engine.borrow_mut().doc.repair_focus();
        let scope = self.modal_scope();
        let opened = scope.is_some() && scope != self.modal_scope;
        self.modal_scope = scope;
        let Some(scope) = scope.filter(|_| opened) else { return };
        let outside = {
            let e = self.engine.borrow();
            e.doc.focused().is_none_or(|f| !e.doc.contains(scope, f))
        };
        if outside {
            if let Some(first) = self.focusables_within(Some(scope)).first().copied() {
                self.engine.borrow_mut().doc.focus_modality_keyboard = true;
                self.move_focus(Some(first));
            }
        }
    }

    fn default_key_action(&mut self, k: &KeyInput, target: Option<NodeId>) {
        let m = k.mods;
        if k.key == "Tab" && !m.ctrl && !m.alt {
            self.engine.borrow_mut().doc.focus_modality_keyboard = true;
            let list = self.focusables_within(self.modal_scope());
            if list.is_empty() {
                return;
            }
            let cur = self.engine.borrow().doc.focused();
            let pos = cur.and_then(|c| list.iter().position(|n| *n == c));
            let next = match (pos, m.shift) {
                (Some(i), false) => list[(i + 1) % list.len()],
                (Some(i), true) => list[(i + list.len() - 1) % list.len()],
                (None, false) => list[0],
                (None, true) => list[list.len() - 1],
            };
            self.move_focus(Some(next));
            return;
        }
        // Escape dismisses the constraint-validation bubble, and nothing else.
        if k.key == "Escape" && !m.ctrl && !m.alt && !m.meta && self.engine.borrow_mut().dismiss_validation_bubble(None) {
            return;
        }
        let Some(t) = target else { return };
        let (is_text, tag) = {
            let e = self.engine.borrow();
            (e.doc.is_text_control(t) && e.doc.element(t).is_some_and(|el| el.flags.focus), e.doc.tag(t).map(str::to_string))
        };
        if is_text {
            self.text_key(k, t, tag.as_deref() == Some("textarea"));
            return;
        }
        // Select popup keyboard support: arrows/Home/End move selection and fire
        // input+change immediately (no native popup list in Rendrix).
        if tag.as_deref() == Some("select") {
            let step: Option<i32> = match k.key.as_str() {
                "ArrowDown" => Some(1),
                "ArrowUp" => Some(-1),
                "Home" => Some(-1000000),
                "End" => Some(1000000),
                _ => None,
            };
            if let Some(d) = step {
                let changed = {
                    let mut e = self.engine.borrow_mut();
                    // Descendant options in document order.
                    let mut options: Vec<NodeId> = Vec::new();
                    for n in e.doc.depth_first(t) {
                        if e.doc.tag(n) == Some("option") {
                            options.push(n);
                        }
                    }
                    if options.is_empty() {
                        false
                    } else {
                        let cur = options.iter().position(|n| e.doc.has_attr(*n, "selected")).unwrap_or(0);
                        // Skip disabled options.
                        let mut next = cur as i32;
                        if d.abs() >= 1000000 {
                            next = if d < 0 { 0 } else { options.len() as i32 - 1 };
                        } else {
                            for _ in 0..options.len() {
                                next = (next + d).clamp(0, options.len() as i32 - 1);
                                if !e.doc.has_attr(options[next as usize], "disabled") {
                                    break;
                                }
                                if next == 0 || next as usize == options.len() - 1 {
                                    break;
                                }
                            }
                        }
                        let ni = next.clamp(0, options.len() as i32 - 1) as usize;
                        if ni == cur {
                            false
                        } else {
                            for (i, n) in options.iter().enumerate() {
                                if i == ni {
                                    e.doc.set_attr(*n, "selected", "");
                                } else {
                                    e.doc.remove_attr(*n, "selected");
                                }
                            }
                            true
                        }
                    }
                };
                if changed {
                    self.app.fire_input(t, None);
                    self.app.fire_change(t);
                }
                if k.key == "ArrowDown" || k.key == "ArrowUp" || k.key == "Home" || k.key == "End" {
                    return;
                }
            }
        }
        if !m.ctrl && !m.alt && !m.meta {
            let state = self.engine.borrow().doc.range_state(t);
            if let Some(r) = state {
                // Arrows move the thumb the way they point along the track; across it, up and
                // right increase.
                let (vertical, reversed) = self.engine.borrow().range_orientation(t);
                let (right_up, down_increases) = match (vertical, reversed) {
                    (false, false) => (true, false),
                    (false, true) => (false, false),
                    (true, false) => (true, true),
                    (true, true) => (true, false),
                };
                let step = |forward: bool| Some(r.value + if forward { r.arrow_step() } else { -r.arrow_step() });
                let next = match k.key.as_str() {
                    "ArrowRight" => step(right_up),
                    "ArrowLeft" => step(!right_up),
                    "ArrowDown" => step(down_increases),
                    "ArrowUp" => step(!down_increases),
                    "PageUp" => Some(r.value + r.page_step()),
                    "PageDown" => Some(r.value - r.page_step()),
                    "Home" => Some(r.min),
                    "End" => Some(r.max),
                    _ => None,
                };
                if let Some(v) = next {
                    self.adjust_range(t, v);
                    return;
                }
            }
        }
        // Activation keys on buttons, checkboxes, radios and links, including elements that
        // only carry the role.
        let role_control = aria_control_role(&self.engine.borrow().doc, t);
        match (k.key.as_str(), tag.as_deref()) {
            ("Enter", Some("button" | "a" | "summary")) => {
                self.dispatch_button("click", Some(t), 0, 0);
            }
            ("Enter", Some("input")) => {
                let ty = self.engine.borrow().doc.get_attr(t, "type").map(|x| x.to_ascii_lowercase());
                if matches!(ty.as_deref(), Some("button" | "submit" | "reset" | "checkbox" | "radio")) {
                    self.dispatch_button("click", Some(t), 0, 0);
                }
            }
            ("Enter", _) if role_control => {
                self.dispatch_button("click", Some(t), 0, 0);
            }
            (" ", Some(_)) if self.is_click_on_space(t) => self.input.space_down_on = Some(t),
            _ => {}
        }
        // Keyboard scrolling of the document / focused scroller.
        let (vw, vh) = self.engine.borrow().viewport;
        let step = match k.key.as_str() {
            "ArrowDown" if MAC && m.meta => Some(1.0e9),
            "ArrowUp" if MAC && m.meta => Some(-1.0e9),
            "ArrowDown" => Some(40.0),
            "ArrowUp" => Some(-40.0),
            "PageDown" => Some(vh * 0.9),
            "PageUp" => Some(-vh * 0.9),
            " " if !self.is_click_on_space(t) => Some(if m.shift { -vh * 0.9 } else { vh * 0.9 }),
            "Home" => Some(-1.0e9),
            "End" => Some(1.0e9),
            _ => None,
        };
        if let Some(dy) = step {
            if self.engine.borrow_mut().scroll_by(vw / 2.0, vh / 2.0, 0.0, dy) {
                self.input.hover_dirty = true;
                self.app.flush_scroll_events();
            }
        }
    }

    fn text_key(&mut self, k: &KeyInput, id: NodeId, multiline: bool) {
        let m = k.mods;
        // On Windows/Linux, AltGr arrives as Ctrl+Alt; do not treat it as a shortcut modifier.
        let altgr = !MAC && m.ctrl && m.alt;
        let cmd = (m.ctrl && !altgr) || m.meta;
        let word = (m.ctrl || m.alt) && !altgr;
        let mut value_change: Option<Option<String>> = None;
        // On a Mac, Command takes the arrows and Backspace to the end of the line or text.
        let far = MAC && m.meta;
        if far && k.key == "Backspace" {
            let mut e = self.engine.borrow_mut();
            if e.doc.element(id).is_some_and(|el| el.form.selection_start == el.form.selection_end) {
                e.edit(id, EditOp::Home { shift: true });
            }
        }
        let op = match k.key.as_str() {
            "ArrowLeft" if far => Some(EditOp::Home { shift: m.shift }),
            "ArrowRight" if far => Some(EditOp::End { shift: m.shift }),
            "ArrowUp" if far => Some(EditOp::TextStart { shift: m.shift }),
            "ArrowDown" if far => Some(EditOp::TextEnd { shift: m.shift }),
            "Backspace" if far => Some(EditOp::Backspace { word: false }),
            "Backspace" => Some(EditOp::Backspace { word }),
            "Delete" => Some(EditOp::Delete { word }),
            "ArrowLeft" => Some(EditOp::Left { shift: m.shift, word }),
            "ArrowRight" => Some(EditOp::Right { shift: m.shift, word }),
            "ArrowUp" => Some(EditOp::Up { shift: m.shift }),
            "ArrowDown" => Some(EditOp::Down { shift: m.shift }),
            "Home" => Some(EditOp::Home { shift: m.shift }),
            "End" => Some(EditOp::End { shift: m.shift }),
            "a" | "A" if cmd => Some(EditOp::SelectAll),
            "z" | "Z" if cmd && !m.shift => Some(EditOp::Undo),
            "z" | "Z" if cmd && m.shift => Some(EditOp::Redo),
            "y" | "Y" if cmd => Some(EditOp::Redo),
            "Enter" if multiline => Some(EditOp::Insert("\n".into())),
            _ => None,
        };
        if let Some(op) = op {
            let inserted = if let EditOp::Insert(s) = &op { Some(s.clone()) } else { None };
            let r = self.engine.borrow_mut().edit(id, op);
            if r.value_changed {
                value_change = Some(inserted);
            }
        } else if k.key == "Enter" {
            // Single-line field: commit, then implicit form submission.
            if let Some(d) = self.input.edit_dirty.take() {
                self.app.fire_change(d);
            }
            self.app.submit_form(id);
        } else if cmd && matches!(k.key.as_str(), "c" | "C" | "x" | "X") {
            let (text, cut) = {
                let e = self.engine.borrow();
                let Some(el) = e.doc.element(id) else { return };
                let v = e.doc.value(id);
                let (a, b) = (el.form.selection_start.min(el.form.selection_end), el.form.selection_start.max(el.form.selection_end));
                (v.get(a..b).unwrap_or("").to_string(), matches!(k.key.as_str(), "x" | "X"))
            };
            if !text.is_empty() {
                self.app.host.borrow_mut().clipboard.set(&text);
                if cut {
                    let r = self.engine.borrow_mut().edit(id, EditOp::Backspace { word: false });
                    if r.value_changed {
                        value_change = Some(None);
                    }
                }
            }
        } else if cmd && matches!(k.key.as_str(), "v" | "V") {
            let text = self.app.host.borrow_mut().clipboard.get();
            if !text.is_empty() {
                let r = self.engine.borrow_mut().edit(id, EditOp::Insert(text.clone()));
                if r.value_changed {
                    value_change = Some(Some(text));
                }
            }
        } else if let Some(text) = k.text.as_ref().filter(|t| !cmd && !t.chars().any(|c| c.is_control())) {
            let r = self.engine.borrow_mut().edit(id, EditOp::Insert(text.clone()));
            if r.value_changed {
                value_change = Some(Some(text.clone()));
            }
        }
        if let Some(data) = value_change {
            self.input.edit_dirty = Some(id);
            self.app.fire_input(id, data.as_deref());
        }
    }

    /// Committed text from an input method.
    pub fn text_commit(&mut self, text: &str) {
        let Some(id) = self.engine.borrow().doc.focused().filter(|n| self.engine.borrow().doc.is_text_control(*n)) else { return };
        let r = self.engine.borrow_mut().edit(id, EditOp::Insert(text.to_string()));
        if r.value_changed {
            self.input.edit_dirty = Some(id);
            self.app.fire_input(id, Some(text));
        }
    }

    /// Caret rectangle of the focused text control in viewport coordinates (for IME placement).
    pub fn caret_rect(&self) -> Option<[f32; 4]> {
        let e = self.engine.borrow();
        let id = e.doc.focused().filter(|n| e.doc.is_text_control(*n))?;
        let content = e.content_of(id)?;
        let (ox, oy, w) = e.text_origin(id)?;
        let single = e.doc.tag(id) == Some("input");
        let sel = e.doc.element(id)?.form.selection_end;
        let (cx, cy, ch) = e.caret_geometry(&content, if single { None } else { Some(w) }, sel);
        Some([ox + cx, oy + cy, 1.0, ch])
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        if self.input.window_focused != focused {
            self.app.announce(if focused { "windowfocus" } else { "windowblur" }, EventData::default());
        }
        self.input.window_focused = focused;
        if !focused {
            self.input.buttons = 0;
            self.input.drag = None;
            self.input.range_drag = None;
            self.input.resize_drag = None;
            self.input.pressed = None;
            self.input.space_down_on = None;
            self.engine.borrow_mut().doc.set_active_chain(None);
        }
        self.engine.borrow_mut().reset_caret();
    }

    // ------------------------------------------------------------------------------------
    // Frames
    // ------------------------------------------------------------------------------------

    /// Run timers without producing a frame. Returns when the next one is due (session seconds).
    pub fn pump(&mut self) -> Option<f64> {
        self.app.tick().next_timer_ms.map(|ms| ms / 1000.0)
    }

    /// First half of a frame: queue what became due. Returns whether the application has
    /// something to handle before the frame is drawn.
    pub fn begin_frame(&mut self) -> bool {
        self.app.tick();
        self.app.animation_frame();
        self.app.has_events()
    }

    /// Both halves at once, for a document nobody updates in between.
    pub fn frame(&mut self) -> FrameInfo {
        self.begin_frame();
        self.finish_frame()
    }

    /// Second half of a frame: style, layout and paint.
    pub fn finish_frame(&mut self) -> FrameInfo {
        let now = self.now_s();
        self.app.present_gpu();
        let flinging = self.step_fling();
        let long_press_due = self.step_long_press();
        let mut info = self.engine.borrow_mut().update(now);
        self.app.after_layout();
        // 3D scenes: prune scenes of dead nodes, re-arm on backing-size changes.
        rendrix_host::scene3d::sync_scenes(&mut self.engine.borrow_mut());
        if self.engine.borrow().has_pending_changes() {
            let mut e = self.engine.borrow_mut();
            let second = e.update(now);
            info.repainted |= second.repainted;
            info.animating |= second.animating;
            info.next_wake = second.next_wake.or(info.next_wake);
        }
        if self.input.hover_dirty {
            self.input.hover_dirty = false;
            let t = self.engine.borrow().hit_test(self.input.pos.0, self.input.pos.1);
            self.set_hover(t);
            if self.engine.borrow().has_pending_changes() {
                let mut e = self.engine.borrow_mut();
                let third = e.update(now);
                info.repainted |= third.repainted;
                info.animating |= third.animating;
                info.next_wake = third.next_wake.or(info.next_wake);
            }
        }
        self.sync_focus();
        let mut out = FrameInfo { repainted: info.repainted, ..Default::default() };
        let tick = self.app.tick_info();
        out.continuous = info.animating || tick.wants_frame || self.engine.borrow().needs_update() || flinging;
        out.text_input = self.wants_text_input();
        let timer = tick.next_timer_ms.map(|ms| ms / 1000.0);
        out.next_wake_s = match (timer, info.next_wake) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(d) = long_press_due {
            out.next_wake_s = Some(out.next_wake_s.map_or(now + d.as_secs_f64(), |w| w.min(now + d.as_secs_f64())));
        }
        if tick.pending_io {
            out.next_wake_s = Some(out.next_wake_s.map_or(now + 0.016, |w| w.min(now + 0.016)));
        }
        // Cursor from the element under the pointer.
        let c = self.engine.borrow().cursor_at(self.input.pos.0, self.input.pos.1);
        if self.last_cursor != Some(c) {
            self.last_cursor = Some(c);
            out.cursor = Some(c);
        }
        for cmd in self.app.take_window_commands() {
            match cmd {
                WindowCommand::SetTitle(t) => {
                    self.title = t.clone();
                    out.title = Some(t);
                }
                WindowCommand::Resize(w, h) => out.resize = Some((w, h)),
                WindowCommand::Close => out.close = true,
                WindowCommand::Quit => out.quit = true,
                other => out.window_commands.push(other),
            }
        }
        out
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn set_title(&mut self, title: &str) {
        self.title = title.to_owned();
    }

    pub fn display_list(&self) -> std::cell::Ref<'_, Engine> {
        self.engine.borrow()
    }

    /// First element matching a selector (for scripted drivers).
    pub fn query(&self, selector: &str) -> Option<NodeId> {
        let e = self.engine.borrow();
        e.doc.query_selector(e.doc.root(), selector).ok().flatten()
    }

    /// Centre of an element in viewport coordinates.
    pub fn center_of(&self, id: NodeId) -> Option<(f32, f32)> {
        self.engine.borrow().element_rect(id).map(|r| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0))
    }
}

fn word_bounds(s: &str, at: usize) -> (usize, usize) {
    let at = at.min(s.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = at;
    while start > 0 {
        let prev = s[..start].chars().next_back().unwrap();
        if !is_word(prev) {
            break;
        }
        start -= prev.len_utf8();
    }
    let mut end = at;
    while let Some(c) = s[end..].chars().next() {
        if !is_word(c) {
            break;
        }
        end += c.len_utf8();
    }
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_receives_click_and_updates_without_replacing_element() {
        use rendrix_host::{Listener, MemoryClipboard, VNode};
        let mut session = Session::new(&AppSpec::default(), Box::new(MemoryClipboard::default()), (400.0, 300.0, 1.0));
        let view = |label: &str| {
            let mut button = VNode::element("button");
            button.attrs.push(("id".into(), "counter".into()));
            button.on.push(Listener { kind: "click".into(), filter: String::new(), flags: 0, handler: 42 });
            button.kids.push(VNode::text(label));
            button
        };
        session.app.commit(view("0"));
        session.frame();
        let button = session.query("#counter").expect("mounted button");
        let (x, y) = session.center_of(button).expect("laid out button");
        session.pointer_down(x, y, 0);
        session.pointer_up(x, y, 0);
        let event = session.app.next_event().expect("click delivered");
        assert_eq!(event.handler, 42);
        assert_eq!(event.data.kind, "click");
        session.app.commit(view("1"));
        session.frame();
        assert_eq!(session.query("#counter"), Some(button));
        assert_eq!(session.engine.borrow().doc.text_content(button), "1");
    }

    /// A session that shows one scene, 200 by 200 at the top left.
    fn with_scene(json: &str) -> (Session, NodeId) {
        use rendrix_host::{MemoryClipboard, VNode};
        let mut session = Session::new(&AppSpec::default(), Box::new(MemoryClipboard::default()), (400.0, 300.0, 1.0));
        let mut scene = VNode::element("rendrix-scene");
        scene.attrs.push(("id".into(), "scene".into()));
        scene.attrs.push(("style".into(), "display:block;position:absolute;left:0;top:0;width:200px;height:200px".into()));
        scene.scene = Some(json.into());
        session.app.commit(scene);
        session.frame();
        let node = session.query("#scene").expect("mounted scene");
        (session, node)
    }

    fn eye(session: &Session, node: NodeId) -> [f32; 3] {
        session.engine.borrow().display_list().scenes.as_ref().unwrap().get(node as u64).unwrap().view_camera().position.to_array()
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn dragging_and_scrolling_a_scene_with_controls_moves_its_camera() {
        let (mut session, node) = with_scene(r#"{"camera":{"position":[0,0,5],"lookAt":[0,0,0],"controls":"orbit"},"meshes":[{"geo":{"kind":"box"}}]}"#);
        assert!(!session.app.tick_info().wants_frame, "a still scene needs no frames");
        // Moving without a button, or dragging outside, does nothing.
        session.pointer_move(50.0, 50.0);
        session.pointer_down(300.0, 250.0, 0);
        session.pointer_move(100.0, 100.0);
        session.pointer_up(100.0, 100.0, 0);
        assert!(near(eye(&session, node), [0.0, 0.0, 5.0]));
        session.pointer_down(100.0, 100.0, 0);
        session.pointer_move(50.0, 100.0);
        // A quarter of the height is 45 degrees; dragging left brings the right side into view.
        assert!(near(eye(&session, node), [3.5355, 0.0, 3.5355]), "{:?}", eye(&session, node));
        session.pointer_up(50.0, 100.0, 0);
        assert!(session.app.tick_info().wants_frame, "a flick coasts on");
        session.pointer_move(90.0, 90.0);
        assert!(near(eye(&session, node), [3.5355, 0.0, 3.5355]), "released scenes do not follow the pointer");

        let before = session.engine.borrow().display_list().scenes.as_ref().unwrap().get(node as u64).unwrap().controls;
        session.wheel(100.0, 100.0, 0.0, 200.0);
        assert!(session.engine.borrow().display_list().scenes.as_ref().unwrap().get(node as u64).unwrap().controls != before);
    }

    #[test]
    fn a_scene_without_controls_ignores_drags() {
        let (mut session, node) = with_scene(r#"{"camera":{"position":[0,0,5],"lookAt":[0,0,0]},"meshes":[{"geo":{"kind":"box"}}]}"#);
        session.pointer_down(100.0, 100.0, 0);
        session.pointer_move(20.0, 60.0);
        session.pointer_up(20.0, 60.0, 0);
        session.wheel(100.0, 100.0, 0.0, 200.0);
        assert!(near(eye(&session, node), [0.0, 0.0, 5.0]));
    }

    #[test]
    fn one_finger_turns_a_scene_and_two_zoom_it() {
        let (mut session, node) = with_scene(r#"{"camera":{"position":[0,0,5],"lookAt":[0,0,0],"controls":"orbit"},"meshes":[{"geo":{"kind":"box"}}]}"#);
        session.touch_start(1, 100.0, 100.0);
        session.touch_move(1, 50.0, 100.0);
        assert!(near(eye(&session, node), [3.5355, 0.0, 3.5355]), "{:?}", eye(&session, node));
        session.touch_start(2, 150.0, 100.0);
        // Twice as far apart: twice as close.
        session.touch_move(2, 250.0, 100.0);
        session.app.animation_frame();
        for _ in 0..30 {
            session.engine.borrow_mut().scenes_mut().step_view(node as u64, 0.05).unwrap();
        }
        let [x, y, z] = eye(&session, node);
        assert!(((x * x + y * y + z * z).sqrt() - 2.5).abs() < 0.02, "{x} {y} {z}");
        session.touch_end(2, 250.0, 100.0);
        session.touch_end(1, 50.0, 100.0);
        assert!(!session.touching());
    }

    #[test]
    fn moving_scenes_ask_for_frames_only_while_they_can_be_seen() {
        let moving = r#"{"camera":{"position":[0,0,5]},"meshes":[{"geo":{"kind":"box"},"motion":{"spin":90}}]}"#;
        let (mut session, node) = with_scene(moving);
        assert!(session.app.tick_info().wants_frame);
        session.app.animation_frame();
        std::thread::sleep(std::time::Duration::from_millis(20));
        session.app.animation_frame();
        let time = |s: &Session| s.engine.borrow().display_list().scenes.as_ref().unwrap().get(node as u64).unwrap().time;
        assert!(time(&session) > 0.01);
        // People who asked for less motion get a still picture.
        session.engine.borrow_mut().set_reduced_motion(true);
        let still = time(&session);
        assert!(!session.app.tick_info().wants_frame);
        session.app.animation_frame();
        assert_eq!(time(&session), still);
        session.engine.borrow_mut().set_reduced_motion(false);
        session.engine.borrow_mut().doc.set_attr(node, "style", "display:none");
        session.frame();
        assert!(!session.app.tick_info().wants_frame);
    }

    #[test]
    fn word_selection_bounds() {
        assert_eq!(word_bounds("hello big world", 7), (6, 9));
        assert_eq!(word_bounds("hello", 0), (0, 5));
        assert_eq!(word_bounds("a  b", 2), (2, 2));
    }
}
