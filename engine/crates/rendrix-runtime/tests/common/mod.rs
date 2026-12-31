//! Shared by the integration tests: views written as compactly as markup, a `Session` showing
//! them, and the events it delivers. An application is its view and what it does with events, so
//! this is all a test needs to stand in for one.
#![allow(dead_code)]

use rendrix_dom::NodeId;
use rendrix_host::{Listener, VNode};
use rendrix_runtime::session::{KeyInput, Mods};
use rendrix_runtime::spec::{document, AppSpec};
use rendrix_runtime::Session;

pub use rendrix_host::MemoryClipboard;

/// `el("button#go.primary", [t("Go")])`
pub fn el(selector: &str, kids: impl IntoIterator<Item = VNode>) -> VNode {
    let mut parts = selector.split(['#', '.']);
    let mut node = VNode::element(parts.next().unwrap());
    let mut at = node.tag.len();
    let mut classes = Vec::new();
    for part in parts {
        match &selector[at..at + 1] {
            "#" => node.attrs.push(("id".into(), part.into())),
            _ => classes.push(part),
        }
        at += part.len() + 1;
    }
    if !classes.is_empty() {
        node.attrs.push(("class".into(), classes.join(" ")));
    }
    node.kids = kids.into_iter().collect();
    node
}

pub fn t(text: &str) -> VNode {
    VNode::text(text)
}

pub trait Build {
    fn a(self, name: &str, value: &str) -> VNode;
    /// Listen for space-separated event kinds.
    fn on(self, kinds: &str) -> VNode;
    fn on_flags(self, kind: &str, flags: u8) -> VNode;
    fn key(self, key: &str) -> VNode;
}

impl Build for VNode {
    fn a(mut self, name: &str, value: &str) -> VNode {
        match self.attrs.iter_mut().find(|a| a.0 == name) {
            Some(a) => a.1 = value.into(),
            None => self.attrs.push((name.into(), value.into())),
        }
        self
    }
    fn on(mut self, kinds: &str) -> VNode {
        for kind in kinds.split_whitespace() {
            self.on.push(Listener { kind: kind.into(), filter: String::new(), flags: 0, handler: 1 });
        }
        self
    }
    fn on_flags(mut self, kind: &str, flags: u8) -> VNode {
        self.on.push(Listener { kind: kind.into(), filter: String::new(), flags, handler: 1 });
        self
    }
    fn key(mut self, key: &str) -> VNode {
        self.key = key.into();
        self
    }
}

pub fn session_sized(css: &str, view: VNode, (w, h): (u32, u32)) -> Session {
    let spec = AppSpec { name: "it".into(), width: w, height: h, html: document(&[], css), ..Default::default() };
    let mut s = Session::new(&spec, Box::new(MemoryClipboard::default()), (w as f32, h as f32, 1.0));
    s.app.commit(view);
    s.frame();
    s
}

pub fn session(css: &str, view: VNode) -> Session {
    session_sized(css, view, (400, 300))
}

pub fn commit(s: &mut Session, view: VNode) {
    s.app.commit(view);
    s.frame();
}

pub fn id(s: &Session, selector: &str) -> NodeId {
    s.query(selector).unwrap_or_else(|| panic!("no element matches {selector}"))
}

pub fn center(s: &mut Session, selector: &str) -> (f32, f32) {
    s.frame();
    let n = id(s, selector);
    s.center_of(n).unwrap_or_else(|| panic!("{selector} has no box"))
}

pub fn click(s: &mut Session, selector: &str) {
    let (x, y) = center(s, selector);
    s.pointer_down(x, y, 0);
    s.pointer_up(x, y, 0);
    s.frame();
}

/// The delivered events since the last call, as `kind:target`.
pub fn log(s: &mut Session) -> Vec<String> {
    std::iter::from_fn(|| s.app.next_event()).map(|e| format!("{}:{}", e.data.kind, e.data.target)).collect()
}

pub fn events(s: &mut Session) -> Vec<rendrix_host::EventData> {
    std::iter::from_fn(|| s.app.next_event()).map(|e| e.data).collect()
}

pub fn press(name: &str) -> KeyInput {
    KeyInput { key: name.into(), code: name.into(), text: None, repeat: false, mods: Mods::default() }
}

pub fn with(mods: Mods, name: &str) -> KeyInput {
    KeyInput { mods, ..press(name) }
}

pub fn shift() -> Mods {
    Mods { shift: true, ..Default::default() }
}

pub fn ctrl() -> Mods {
    Mods { ctrl: true, ..Default::default() }
}

pub fn typed(s: &mut Session, text: &str) {
    for ch in text.chars() {
        let k = KeyInput { key: ch.to_string(), code: String::new(), text: Some(ch.to_string()), repeat: false, mods: Mods::default() };
        s.key_down(k.clone());
        s.key_up(k);
    }
}

pub fn value(s: &Session, selector: &str) -> String {
    let n = id(s, selector);
    s.engine.borrow().doc.value(n)
}

pub fn attr(s: &Session, selector: &str, name: &str) -> Option<String> {
    let n = id(s, selector);
    s.engine.borrow().doc.get_attr(n, name).map(str::to_string)
}

pub fn style(s: &mut Session, selector: &str, property: &str) -> String {
    s.frame();
    let n = id(s, selector);
    s.engine.borrow().computed_value(n, property)
}

/// The `id` (or tag) of the focused element, or "".
pub fn active(s: &Session) -> String {
    let e = s.engine.borrow();
    e.doc.focused().map(|n| e.doc.get_attr(n, "id").map(str::to_string).unwrap_or_else(|| e.doc.tag(n).map(str::to_string).unwrap_or_default())).unwrap_or_default()
}

pub fn text_of(s: &Session, selector: &str) -> String {
    let n = id(s, selector);
    s.engine.borrow().doc.text_content(n)
}

pub fn exists(s: &Session, selector: &str) -> bool {
    s.query(selector).is_some()
}

/// A session drawing on a real adapter, and what it looks like. `None` when the machine has no GPU.
pub struct Screen {
    pub s: Session,
    renderer: rendrix_gfx::Renderer,
    size: (u32, u32),
}

impl Screen {
    pub fn new(css: &str, view: VNode, size: (u32, u32)) -> Option<Screen> {
        let Ok(ctx) = rendrix_gfx::GpuContext::headless() else {
            eprintln!("no GPU adapter, skipping");
            return None;
        };
        let renderer = rendrix_gfx::Renderer::new(ctx.device.clone(), ctx.queue.clone(), wgpu::TextureFormat::Rgba8Unorm);
        let spec = AppSpec { name: "it".into(), width: size.0, height: size.1, html: document(&[], css), ..Default::default() };
        let mut s = Session::new(&spec, Box::new(MemoryClipboard::default()), (size.0 as f32, size.1 as f32, 1.0));
        s.app.attach_gpu(ctx);
        s.app.commit(view);
        s.frame();
        Some(Screen { s, renderer, size })
    }

    /// What happens after the platform reports the device lost: a new one takes over.
    pub fn replace_device(&mut self, ctx: rendrix_gfx::GpuContext) {
        self.renderer = rendrix_gfx::Renderer::new(ctx.device.clone(), ctx.queue.clone(), wgpu::TextureFormat::Rgba8Unorm);
        self.s.replace_gpu(ctx);
        self.s.frame();
    }

    pub fn pixels(&mut self) -> Vec<u8> {
        self.s.frame();
        let engine = self.s.engine.borrow();
        rendrix_host::canvas_ops::flush_uploads(&engine, &mut self.renderer);
        let mut text = engine.text_borrow();
        self.renderer.render_to_rgba(engine.display_list(), &mut text, self.size, 1.0)
    }

    #[track_caller]
    pub fn pixel(&mut self, x: u32, y: u32, want: [u8; 4]) {
        let at = ((y * self.size.0 + x) * 4) as usize;
        let got: [u8; 4] = self.pixels()[at..at + 4].try_into().unwrap();
        assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2), "pixel {x},{y}: {got:?}, expected {want:?}; errors {:?}", self.s.app.host.borrow().errors);
    }
}
