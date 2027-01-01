//! A running application's document: which listeners a view declared, how input becomes events for
//! them, and the time-driven work around a frame.
//!
//! Events are queued as [`Delivery`]s for the application to handle; nothing here calls back into
//! it. Whether an event's default action runs is decided by the listener's declaration
//! (`prevent`), so the answer never has to wait for the application.

use crate::desktop::DesktopEvent;
use crate::events::{self, Bound, Delivery, EventData, Listener, PREVENT, SELF, STOP};
use crate::host::{GamepadState, Host, WindowCommand};
use crate::tree::VNode;
use crate::val::Val;
use rendrix_core::Engine;
use rendrix_dom::NodeId;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

/// How often desktop callbacks (tray, shortcuts, notifications) are polled for.
const DESKTOP_POLL_MS: f64 = 100.0;

/// When the application next needs the event loop.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickInfo {
    pub wants_frame: bool,
    pub next_timer_ms: Option<f64>,
    pub pending_io: bool,
}

struct Timer {
    node: NodeId,
    every: f64,
    due: f64,
}

/// What an element looked like when its size and visibility were last reported.
#[derive(Default, Clone, Copy, PartialEq)]
struct Observed {
    size: Option<(f32, f32)>,
    visible: Option<bool>,
}

pub struct App {
    /// A newer build of the application is waiting to take over.
    pub reload_requested: bool,
    pub host: Rc<RefCell<Host>>,
    pub engine: Rc<RefCell<Engine>>,
    pub(crate) listeners: HashMap<NodeId, Vec<Listener>>,
    /// Listeners of window-wide events, in document order.
    pub(crate) globals: Vec<Bound>,
    observed: HashMap<NodeId, Observed>,
    queue: VecDeque<Delivery>,
    timers: Vec<Timer>,
    last_frame: Option<f64>,
    pub(crate) root: Option<VNode>,
    /// The element the view is mounted on.
    pub(crate) root_node: Option<NodeId>,
    pub(crate) popovers: Vec<NodeId>,
    pub(crate) modals: Vec<NodeId>,
    pub(crate) picker: Option<crate::forms::Picker>,
    /// Images whose `load` or `error` is still to be reported.
    pub(crate) images: Vec<(NodeId, String)>,
    /// File inputs waiting for their dialog: signal name and element.
    pub(crate) file_inputs: Vec<(String, NodeId)>,
    pub(crate) file_values: HashMap<NodeId, Vec<String>>,
    /// Scene assets already loaded, by kind and id.
    pub(crate) scene_assets: HashMap<(NodeId, String), String>,
    /// Scenes with a model animation playing.
    pub(crate) animated_scenes: HashSet<NodeId>,
    pub(crate) transition: Option<u32>,
    /// The next commit is animated as a view transition.
    pub(crate) transition_next: bool,
    transition_ends: Option<(u32, f64)>,
    animations: HashMap<u64, (NodeId, String)>,
    pub(crate) next_id: u64,
    dark: bool,
}

impl App {
    pub fn new(host: Rc<RefCell<Host>>) -> App {
        let engine = host.borrow().engine.clone();
        let dark = engine.borrow().dark;
        App {
            host,
            engine,
            listeners: HashMap::new(),
            globals: Vec::new(),
            observed: HashMap::new(),
            queue: VecDeque::new(),
            reload_requested: false,
            timers: Vec::new(),
            last_frame: None,
            root: None,
            root_node: None,
            popovers: Vec::new(),
            modals: Vec::new(),
            picker: None,
            images: Vec::new(),
            file_inputs: Vec::new(),
            file_values: HashMap::new(),
            scene_assets: HashMap::new(),
            animated_scenes: HashSet::new(),
            transition: None,
            transition_next: false,
            transition_ends: None,
            animations: HashMap::new(),
            next_id: 0,
            dark,
        }
    }

    pub fn now_ms(&self) -> f64 {
        self.host.borrow().now_ms()
    }

    /// The next event for the application, in the order they happened.
    pub fn next_event(&mut self) -> Option<Delivery> {
        self.queue.pop_front()
    }

    /// Forward an already dispatched event, preserving its order.
    pub fn deliver(&mut self, event: Delivery) {
        self.queue.push_back(event);
    }

    pub fn has_events(&self) -> bool {
        !self.queue.is_empty()
    }

    // ----- dispatch -----

    pub(crate) fn set_listeners(&mut self, listeners: HashMap<NodeId, Vec<Listener>>, globals: Vec<Bound>) {
        self.listeners = listeners;
        let now = self.now_ms();
        let mut timers = Vec::new();
        for b in globals.iter().filter(|b| b.listener.kind == "every") {
            let every = b.listener.filter.parse::<f64>().unwrap_or(1000.0).max(1.0);
            if timers.iter().any(|t: &Timer| (t.node, t.every) == (b.node, every)) {
                continue;
            }
            // A timer the previous view already had keeps its rhythm.
            let due = self.timers.iter().find(|t| (t.node, t.every) == (b.node, every)).map_or(now + every, |t| t.due);
            timers.push(Timer { node: b.node, every, due });
        }
        self.timers = timers;
        if !globals.iter().any(|b| b.listener.kind == "frame") && self.animated_scenes.is_empty() && self.live_scenes().is_empty() {
            self.last_frame = None;
        }
        self.globals = globals;
        let live = &self.listeners;
        self.observed.retain(|n, _| live.contains_key(n));
    }

    /// Whether the view listens to a window-wide event.
    pub fn hears(&self, kind: &str) -> bool {
        self.globals.iter().any(|b| b.listener.kind == kind)
    }

    /// Fill in what depends on the listening element.
    fn localize(&self, node: NodeId, data: &EventData) -> EventData {
        let mut d = data.clone();
        if let Some(r) = self.engine.borrow().element_rect(node) {
            (d.offset_x, d.offset_y) = (d.x - r[0] as f64, d.y - r[1] as f64);
            (d.width, d.height) = (r[2] as f64, r[3] as f64);
        }
        d
    }

    /// Tell the listeners of a window-wide event.
    pub fn announce(&mut self, kind: &str, mut data: EventData) {
        data.kind = kind.to_string();
        if data.time == 0.0 {
            data.time = self.now_ms() / 1000.0;
        }
        for b in &self.globals {
            let l = &b.listener;
            let wanted = match kind {
                "windowkey" => events::key_matches(&l.filter, &data),
                "every" => l.filter == data.name,
                _ => l.filter.is_empty() || l.filter == data.name,
            };
            if l.kind == kind && wanted {
                // Handlers want the latest size or frame, not every one they were too slow for.
                if matches!(kind, "frame" | "resize") {
                    if let Some(d) = self.queue.iter_mut().find(|d| d.handler == l.handler && d.data.kind == kind) {
                        let dt = d.data.dt + data.dt;
                        d.data = EventData { dt, ..data.clone() };
                        continue;
                    }
                }
                self.queue.push_back(Delivery { handler: l.handler, data: data.clone() });
            }
        }
    }

    /// Send an event to an element and, if it bubbles, to its ancestors. Returns false when a
    /// listener prevents the default action.
    pub fn emit(&mut self, kind: &str, target: NodeId, mut data: EventData) -> bool {
        data.kind = kind.to_string();
        data.time = self.now_ms() / 1000.0;
        let path = {
            let e = self.engine.borrow();
            if !e.doc.is_alive(target) {
                return true;
            }
            data.target = e.doc.get_attr(target, "id").unwrap_or("").to_string();
            if data.name.is_empty() {
                data.name = e.doc.get_attr(target, "name").unwrap_or("").to_string();
            }
            if matches!(e.doc.tag(target), Some("input" | "select" | "textarea" | "button" | "option")) {
                data.value = if e.doc.tag(target) == Some("button") { e.doc.get_attr(target, "value").unwrap_or("").to_string() } else { e.doc.value(target) };
                data.checked = e.doc.is_checked(target);
            }
            if events::bubbles(kind) { e.doc.event_path(target) } else { vec![target] }
        };
        if let Some(files) = self.file_values.get(&target) {
            data.files = files.clone();
        }
        let key = matches!(kind, "keydown" | "keyup");
        let mut allowed = true;
        for node in path {
            let Some(list) = self.listeners.get(&node) else { continue };
            let mut stopped = false;
            let heard: Vec<Listener> = list.iter().filter(|l| l.kind == kind && (l.flags & SELF == 0 || node == target) && (!key || events::key_matches(&l.filter, &data))).cloned().collect();
            for l in heard {
                let data = self.localize(node, &data);
                self.queue.push_back(Delivery { handler: l.handler, data });
                // A key combination someone asked for is handled, as a menu shortcut is.
                let handled = kind == "keydown" && !l.filter.is_empty() && l.filter.contains('+');
                allowed &= !(l.flags & PREVENT != 0 || handled) || !events::cancelable(kind);
                stopped |= l.flags & STOP != 0;
            }
            if stopped {
                return allowed;
            }
        }
        if kind == "keydown" {
            let before = self.queue.len();
            self.announce("windowkey", data);
            if self.queue.len() > before {
                allowed = false;
            }
        }
        allowed
    }

    /// Input arriving from the platform. `None` addresses the window.
    pub fn dispatch(&mut self, kind: &str, target: Option<NodeId>, data: EventData) -> bool {
        let Some(mut target) = target else {
            self.announce(kind, data);
            return true;
        };
        if matches!(kind, "keydown" | "keyup") {
            // With nothing focused, keys start at the application's root element.
            let e = self.engine.borrow();
            if e.doc.focused().is_none() || Some(target) == e.doc.body() {
                target = self.root_node.unwrap_or(target);
            }
        }
        if kind == "pointerdown" {
            self.dismiss_picker_outside(target);
        }
        if self.picker_event(kind, target, &data) {
            return false;
        }
        if kind == "click" {
            return self.click(target, data);
        }
        let allowed = self.emit(kind, target, data.clone());
        if allowed && kind == "keydown" && data.key == "Escape" {
            self.escape();
        }
        allowed
    }

    /// Move focus, with the events that go with it. `None` clears it.
    pub fn set_focus(&mut self, to: Option<NodeId>) {
        let from = {
            let e = self.engine.borrow();
            if e.doc.focused() == to || to.is_some_and(|n| !e.doc.is_focusable(n)) {
                return;
            }
            e.doc.focused()
        };
        {
            let mut e = self.engine.borrow_mut();
            e.doc.set_focus(to);
            e.reset_caret();
        }
        if let Some(n) = from {
            self.engine.borrow_mut().dismiss_validation_bubble(Some(n));
            self.emit("blur", n, EventData::default());
            self.emit("focusout", n, EventData::default());
        }
        if let Some(n) = to {
            self.emit("focus", n, EventData::default());
            self.emit("focusin", n, EventData::default());
        }
    }

    /// The user edited a control.
    pub fn fire_input(&mut self, id: NodeId, inserted: Option<&str>) {
        self.engine.borrow_mut().dismiss_validation_bubble(Some(id));
        self.emit("input", id, EventData { data: inserted.unwrap_or("").to_string(), ..Default::default() });
    }

    pub fn fire_change(&mut self, id: NodeId) {
        self.emit("change", id, EventData::default());
    }

    // ----- time -----

    /// Run what is due: timers, media, messages, desktop callbacks and GPU completions.
    pub fn tick(&mut self) -> TickInfo {
        let now = self.now_ms();
        let mut due = Vec::new();
        for t in self.timers.iter_mut().filter(|t| t.due <= now) {
            // A late timer fires once, not once for every interval it missed.
            t.due = (t.due + t.every).max(now + 1.0);
            due.push((t.node, t.every));
        }
        self.forget_freed();
        let ticks: Vec<Delivery> = self
            .globals
            .iter()
            .filter(|b| b.listener.kind == "every" && due.contains(&(b.node, b.listener.filter.parse::<f64>().unwrap_or(1000.0).max(1.0))))
            .map(|b| Delivery { handler: b.listener.handler, data: EventData { kind: "every".into(), name: b.listener.filter.clone(), time: now / 1000.0, ..Default::default() } })
            .collect();
        self.queue.extend(ticks);
        for (node, event) in { let mut h = self.host.borrow_mut(); h.media_pump() } {
            self.emit(event, node, EventData::default());
        }
        let signals = self.host.borrow().signals.take();
        for s in signals {
            // Posted by the development runner when a new build is ready.
            if s.name == "\u{1}reload" {
                self.reload_requested = true;
                continue;
            }
            if self.file_answer(&s) {
                continue;
            }
            self.announce("signal", EventData { name: s.name, data: s.data, files: s.files, ..Default::default() });
        }
        let desktop = self.host.borrow_mut().take_desktop_events();
        for event in desktop {
            match event {
                DesktopEvent::Notification { id, kind } => self.announce("notification", EventData { name: id.to_string(), data: kind.name().to_string(), ..Default::default() }),
                DesktopEvent::Shortcut(name) => self.announce("shortcut", EventData { name, ..Default::default() }),
                DesktopEvent::TrayClick => self.announce("trayclick", EventData::default()),
                DesktopEvent::TraySelect(item) => {
                    let checked = self.host.borrow_mut().tray_item_checked(&item).unwrap_or(false);
                    self.announce("trayselect", EventData { name: item, checked, ..Default::default() });
                }
                DesktopEvent::PermissionChanged => self.announce("notification", EventData { data: "permission".into(), ..Default::default() }),
            }
        }
        if self.transition_ends.is_some_and(|(_, at)| at <= now) {
            if let Some((id, _)) = self.transition_ends.take() {
                self.engine.borrow_mut().end_view_transition(id);
                self.transition = None;
            }
        }
        self.report_images();
        self.report_animations();
        self.poll_gpu();
        self.tick_info()
    }

    /// Record finished asynchronous GPU work and tell whoever listens for `gpu` events.
    pub fn poll_gpu(&mut self) {
        let finished = {
            let host = self.host.borrow();
            let ctx = host.engine.borrow().gpu.clone();
            let finished = host.gpu.borrow_mut().poll(ctx.as_ref());
            finished
        };
        for (token, ok) in finished {
            self.host.borrow_mut().gpu_completions.insert(token, ok);
            self.announce("gpu", EventData { name: token.to_string(), data: if ok { "done" } else { "failed" }.into(), ..Default::default() });
        }
    }

    pub fn tick_info(&self) -> TickInfo {
        let h = self.host.borrow();
        let mut next = self.timers.iter().map(|t| t.due).chain(self.transition_ends.map(|t| t.1)).fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.min(t))));
        if h.desktop_needs_poll() {
            let poll = h.now_ms() + DESKTOP_POLL_MS;
            next = Some(next.map_or(poll, |t| t.min(poll)));
        }
        TickInfo {
            wants_frame: self.hears("frame") || !self.animated_scenes.is_empty() || !self.live_scenes().is_empty() || !h.window_commands.is_empty(),
            next_timer_ms: next,
            pending_io: !self.images.is_empty() || h.desktop_events_queued() || h.media.is_active() || !h.signals.is_empty() || h.gpu.borrow().busy(),
        }
    }

    /// Visible scenes that change by themselves: motion, water, particles, a drifting sky, or a
    /// camera that is still coasting. Under `prefers-reduced-motion` only the last kind counts.
    fn live_scenes(&self) -> Vec<NodeId> {
        let e = self.engine.borrow();
        let Some(scenes) = e.display_list().scenes.as_ref() else { return Vec::new() };
        let (w, h) = e.viewport;
        let visible = |n: &NodeId| e.element_rect(*n).is_some_and(|[x, y, rw, rh]| rw > 0.0 && rh > 0.0 && x < w && y < h && x + rw > 0.0 && y + rh > 0.0);
        scenes.live_ids(e.reduced_motion).map(|id| id as NodeId).filter(visible).collect()
    }

    /// Announce a frame to whoever animates.
    pub fn animation_frame(&mut self) {
        let live = self.live_scenes();
        if !self.hears("frame") && self.animated_scenes.is_empty() && live.is_empty() {
            self.last_frame = None;
            return;
        }
        let time = self.now_ms() / 1000.0;
        let dt = self.last_frame.map_or(0.0, |t| (time - t).clamp(0.0, 0.1));
        self.last_frame = Some(time);
        for n in self.animated_scenes.clone() {
            let stepped = self.host.borrow_mut().call("scene3d_step_animations", &[Val::Num(n as f64), Val::Num(dt)]);
            if !matches!(stepped, Ok(Val::Bool(true))) && dt > 0.0 {
                self.animated_scenes.remove(&n);
            }
        }
        let op = if self.engine.borrow().reduced_motion { "scene3d_step_view" } else { "scene3d_step_animations" };
        for n in live.into_iter().filter(|n| !self.animated_scenes.contains(n)) {
            // A scene that was removed since simply has nothing to step.
            let _ = self.host.borrow_mut().call(op, &[Val::Num(n as f64), Val::Num(dt)]);
        }
        let (width, height) = self.engine.borrow().viewport;
        self.announce("frame", EventData { time, dt, width: width as f64, height: height as f64, ..Default::default() });
    }

    pub fn viewport_changed(&mut self) {
        let (width, height) = self.engine.borrow().viewport;
        self.announce("resize", EventData { width: width as f64, height: height as f64, ..Default::default() });
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.engine.borrow_mut().set_dark(dark);
        if std::mem::replace(&mut self.dark, dark) != dark {
            self.announce("theme", EventData { data: if dark { "dark" } else { "light" }.into(), ..Default::default() });
        }
    }

    pub fn gamepad_changed(&mut self, index: usize, old: Option<&GamepadState>, new: Option<&GamepadState>) {
        let kind = match (old, new) {
            (None, Some(_)) => "gamepadconnected",
            (Some(_), None) => "gamepaddisconnected",
            _ => return,
        };
        let data = new.or(old).map(|g| g.id.clone()).unwrap_or_default();
        self.announce(kind, EventData { name: index.to_string(), data, detail: index as u32, ..Default::default() });
    }

    /// Report elements that changed size or came into view, for those who asked.
    pub fn after_layout(&mut self) {
        let watching: Vec<(NodeId, bool, bool)> = self
            .listeners
            .iter()
            .map(|(n, l)| (*n, l.iter().any(|l| l.kind == "elementresize"), l.iter().any(|l| l.kind == "visible" || l.kind == "hidden")))
            .filter(|w| w.1 || w.2)
            .collect();
        for (node, size, visibility) in watching {
            let old = self.observed.get(&node).copied().unwrap_or_default();
            let mut new = old;
            let rect = {
                let e = self.engine.borrow();
                if size {
                    new.size = e.box_sizes(node).map(|s| (s.0, s.1));
                }
                e.element_rect(node)
            };
            if visibility {
                let (w, h) = self.engine.borrow().viewport;
                new.visible = Some(rect.is_some_and(|r| r[0] < w && r[1] < h && r[0] + r[2] > 0.0 && r[1] + r[3] > 0.0));
            }
            if new == old {
                continue;
            }
            self.observed.insert(node, new);
            if new.size != old.size && new.size.is_some() {
                self.emit("elementresize", node, EventData::default());
            }
            if new.visible != old.visible && (new.visible == Some(true) || old.visible == Some(true)) {
                self.emit(if new.visible == Some(true) { "visible" } else { "hidden" }, node, EventData::default());
            }
        }
    }

    /// Tell scroll containers that they moved. Offsets are in `x` and `y`.
    pub fn flush_scroll_events(&mut self) {
        let moved = self.engine.borrow_mut().take_scrolled();
        for id in moved {
            let (x, y) = self.engine.borrow().get_scroll(id);
            let page = { let e = self.engine.borrow(); Some(id) == e.doc.document_element() || id == e.doc.root() };
            let target = if page { self.root_node.unwrap_or(id) } else { id };
            self.emit("scroll", target, EventData { x: x as f64, y: y as f64, ..Default::default() });
        }
    }

    fn report_images(&mut self) {
        if self.images.is_empty() {
            return;
        }
        let mut done = Vec::new();
        self.images.retain(|(node, src)| {
            let e = self.engine.borrow();
            if !e.doc.is_alive(*node) || e.doc.get_attr(*node, "src") != Some(src) {
                return false;
            }
            let state = e.image_entry(src).map(|i| i.is_decoded());
            if state != Some(false) {
                done.push((*node, state.is_some()));
            }
            state == Some(false)
        });
        for (node, ok) in done {
            self.emit(if ok { "load" } else { "error" }, node, EventData::default());
        }
    }

    // ----- animation -----

    /// Start a keyframe animation: frames are (offset 0..1, CSS declarations). When it ends the
    /// element gets a `finish` event carrying `name`.
    pub fn animate(&mut self, node: NodeId, name: &str, frames: &[(f32, String)], spec: rendrix_css::AnimationSpec, rate: f64) -> u64 {
        let mut frames: Vec<_> = frames.iter().map(|(at, css)| (at.clamp(0.0, 1.0), rendrix_css::parser::parse_declarations(css))).collect();
        frames.sort_by(|a, b| a.0.total_cmp(&b.0));
        let now = self.now_ms() / 1000.0;
        let id = {
            let mut e = self.engine.borrow_mut();
            e.set_time(now);
            let id = e.waapi_create(node, frames, spec);
            if rate != 1.0 {
                e.waapi_set_playback_rate(id, rate);
            }
            id
        };
        self.animations.insert(id, (node, name.to_string()));
        id
    }

    /// `play`, `pause`, `cancel`, `finish` or `reverse` the animations called `name` on `node`
    /// (every one with an empty name).
    pub fn control_animation(&mut self, node: NodeId, name: &str, command: &str) -> bool {
        let ids: Vec<u64> = self.animations.iter().filter(|(_, a)| a.0 == node && (name.is_empty() || a.1 == name)).map(|(id, _)| *id).collect();
        let now = self.now_ms() / 1000.0;
        let mut e = self.engine.borrow_mut();
        e.set_time(now);
        ids.into_iter().fold(false, |any, id| e.waapi_control(id, command) || any)
    }

    fn report_animations(&mut self) {
        let ended = self.engine.borrow_mut().take_web_anim_events();
        for (id, kind) in ended {
            // A finished animation that holds its last frame can still be replayed or cancelled.
            let held = kind == "finish" && self.engine.borrow().waapi_state(id).is_some();
            let entry = if held { self.animations.get(&id).cloned() } else { self.animations.remove(&id) };
            if let (Some((node, name)), "finish") = (entry, kind) {
                self.emit("finish", node, EventData { name, ..Default::default() });
            }
        }
    }

    /// Animate the difference the next commit makes.
    pub fn transition_next_commit(&mut self) {
        self.transition_next = true;
    }

    pub(crate) fn before_commit(&mut self) {
        if std::mem::take(&mut self.transition_next) && self.root.is_some() {
            if let Some((id, _)) = self.transition_ends.take() {
                self.engine.borrow_mut().end_view_transition(id);
            }
            let now = self.now_ms() / 1000.0;
            let mut e = self.engine.borrow_mut();
            e.set_time(now);
            self.transition = Some(e.capture_view_transition());
        }
    }

    pub(crate) fn after_commit(&mut self) {
        if let (Some(id), None) = (self.transition, self.transition_ends) {
            let now = self.now_ms();
            let mut e = self.engine.borrow_mut();
            e.set_time(now / 1000.0);
            let seconds = e.start_view_transition(id);
            self.transition_ends = Some((id, now + seconds * 1000.0 + 16.0));
        }
    }

    // ----- scrolling -----

    /// Scroll the nearest scroller so that `node` shows. `block` is `start`, `center`, `end` or
    /// `nearest`.
    pub fn scroll_into_view(&mut self, node: NodeId, block: &str, smooth: bool) {
        let now = self.now_ms() / 1000.0;
        let mut e = self.engine.borrow_mut();
        e.set_time(now);
        e.ensure_layout();
        let Some(r) = e.element_rect(node) else { return };
        let root = e.doc.document_element();
        let mut parent = e.doc.parent(node);
        while let Some(p) = parent {
            let is_root = Some(p) == root;
            let scrolls = e.scroll_metrics(p).is_some_and(|m| is_root || m.1 > m.3 + 0.5 && matches!(e.computed_value(p, "overflow-y").as_str(), "auto" | "scroll"));
            if !scrolls {
                parent = e.doc.parent(p);
                continue;
            }
            let (view_top, view_h) = if is_root { (0.0, e.viewport.1) } else { e.element_rect(p).map_or((0.0, e.viewport.1), |r| (r[1], r[3])) };
            let length = |v: String, basis: f32| match v.strip_suffix('%') {
                Some(p) => p.parse::<f32>().unwrap_or(0.0) / 100.0 * basis,
                None => v.trim_end_matches("px").parse().unwrap_or(0.0),
            };
            let top = r[1] - length(e.computed_value(node, "scroll-margin-top"), 0.0);
            let bottom = r[1] + r[3] + length(e.computed_value(node, "scroll-margin-bottom"), 0.0);
            let from = view_top + length(e.computed_value(p, "scroll-padding-top"), view_h);
            let to = view_top + view_h - length(e.computed_value(p, "scroll-padding-bottom"), view_h);
            let (x, y) = e.scroll_target(p);
            let y = match block {
                "center" => y + (top + bottom) / 2.0 - (from + to) / 2.0,
                "end" => y + bottom - to,
                "nearest" if top < from => y - (from - top),
                "nearest" if bottom > to => y + bottom - to,
                "nearest" => y,
                _ => y + top - from,
            };
            if smooth || e.prefers_smooth_scroll(p) {
                e.smooth_scroll_to(p, x, y);
            } else {
                e.set_scroll(p, x, y);
            }
            break;
        }
        drop(e);
        self.flush_scroll_events();
    }

    // ----- GPU -----

    /// Draw with `ctx` from now on. When it replaces a lost device, everything made with the old
    /// one is made again from the current view.
    pub fn attach_gpu(&mut self, ctx: rendrix_gfx::GpuContext) {
        let replaced = {
            let mut e = self.engine.borrow_mut();
            e.canvases.attach_gpu(ctx.clone());
            let replaced = e.gpu.replace(ctx).is_some();
            e.doc.dirty.paint = true;
            replaced
        };
        if replaced {
            let mut h = self.host.borrow_mut();
            h.gpu.borrow_mut().reset();
            h.shaders.reset();
            self.engine.borrow_mut().clear_effects();
            h.gpu_completions.clear();
        }
        self.restore_drawing(replaced);
        if replaced {
            self.announce("gpu", EventData { data: "restored".into(), ..Default::default() });
        }
    }

    /// Put what the application drew with the GPU API into its canvases.
    pub fn present_gpu(&mut self) {
        self.host.borrow().gpu.borrow_mut().present(&self.engine.borrow());
    }

    pub fn take_window_commands(&mut self) -> Vec<WindowCommand> {
        std::mem::take(&mut self.host.borrow_mut().window_commands)
    }

    /// Drop what is keyed by elements that no longer exist.
    pub(crate) fn forget_freed(&mut self) {
        let freed = self.engine.borrow_mut().take_freed_nodes();
        if freed.is_empty() {
            return;
        }
        let mut h = self.host.borrow_mut();
        for n in &freed {
            h.shaders.forget(*n);
            h.media.release(*n);
            self.file_values.remove(n);
        }
        drop(h);
        let gone = |n: &NodeId| freed.contains(n);
        self.animations.retain(|_, a| !gone(&a.0));
        self.popovers.retain(|n| !gone(n));
        self.modals.retain(|n| !gone(n));
        self.animated_scenes.retain(|n| !gone(n));
        self.scene_assets.retain(|k, _| !gone(&k.0));
        self.file_inputs.retain(|f| !gone(&f.1));
    }

    /// The modal dialog on top, if one is open.
    pub fn top_modal(&self) -> Option<NodeId> {
        self.modals.last().copied()
    }

    pub fn query(&self, selector: &str) -> Option<NodeId> {
        let e = self.engine.borrow();
        e.doc.query_selector(e.doc.root(), selector).ok().flatten()
    }
}
