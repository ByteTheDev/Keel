//! Scripted offscreen driver for native Keel applications.
use crate::session::{KeyInput, Session};
use crate::shell::{Next, Shell};
use crate::spec::AppSpec;
use rendrix_gfx::{GpuContext, Renderer};
use rendrix_host::{MemoryClipboard, VNode};
use serde::Deserialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    Wait { ms: u64 },
    Click { selector: String },
    /// Hold a key until `key_up`. `code` defaults to the key's own name.
    KeyDown { key: String, code: Option<String> },
    KeyUp { key: String, code: Option<String> },
    Screenshot { path: PathBuf },
    ExpectText { selector: String, contains: String },
    ExpectAttr { selector: String, name: String, equals: String },
    ExpectVisible { selector: String },
    ExpectNoErrors,
}

fn key_input(key: String, code: Option<String>) -> KeyInput {
    KeyInput { code: code.unwrap_or_else(|| key.clone()), key, ..Default::default() }
}

pub struct HeadlessShell {
    session: Session,
    renderer: Renderer,
    size: (u32, u32),
    steps: VecDeque<Step>,
    wait_until: Option<Instant>,
    dirty: bool,
    error: Option<String>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    devtools: Option<crate::devtools_protocol::DevtoolsServer>,
}

impl HeadlessShell {
    pub fn open(spec: AppSpec, script: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(script).map_err(|e| format!("script {}: {e}", script.display()))?;
        let steps: VecDeque<Step> = serde_json::from_str(&text).map_err(|e| format!("invalid frontend script: {e}"))?;
        let ctx = GpuContext::headless()?;
        let renderer = Renderer::new(ctx.device.clone(), ctx.queue.clone(), wgpu::TextureFormat::Rgba8Unorm);
        let size = (spec.width, spec.height);
        let mut session = Session::new(&spec, Box::new(MemoryClipboard::default()), (size.0 as f32, size.1 as f32, 1.0));
        session.app.attach_gpu(ctx);
        crate::devtools::attach_from_env(&mut session);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let devtools = crate::devtools_protocol::from_env(&spec.name, &spec.window_title());
        Ok(Self { session, renderer, size, steps, wait_until: None, dirty: true, error: None,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            devtools,
        })
    }

    /// Answer the debugging protocol; true when it asked the application to close.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn serve_devtools(&mut self) -> bool {
        let Some(server) = self.devtools.as_mut() else { return false };
        let (renderer, size) = (&mut self.renderer, self.size);
        server
            .poll(&mut self.session, &mut |session| {
                session.finish_frame();
                let engine = session.engine.borrow();
                rendrix_host::canvas_ops::flush_uploads(&engine, renderer);
                let mut text = engine.text_borrow();
                let pixels = renderer.render_to_rgba(engine.display_list(), &mut text, size, 1.0);
                crate::devtools_protocol::encode_png(&pixels, size.0, size.1)
            })
            .close_requested
    }

    fn screenshot(&mut self, path: &Path) -> Result<(), String> {
        self.session.finish_frame();
        let engine = self.session.engine.borrow();
        rendrix_host::canvas_ops::flush_uploads(&engine, &mut self.renderer);
        let mut text = engine.text_borrow();
        let pixels = self.renderer.render_to_rgba(engine.display_list(), &mut text, self.size, 1.0);
        image::save_buffer(path, &pixels, self.size.0, self.size.1, image::ColorType::Rgba8)
            .map_err(|e| format!("screenshot {}: {e}", path.display()))
    }
}

impl Shell for HeadlessShell {
    fn next(&mut self) -> Result<Next, String> {
        loop {
            if let Some(error) = self.error.take() { return Err(error); }
            if self.session.app.reload_requested { return Ok(Next::Quit); }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if self.serve_devtools() { return Ok(Next::Quit); }
            if let Some(event) = self.session.app.next_event() {
                self.dirty = true;
                return Ok(Next::Event(event));
            }
            if std::mem::take(&mut self.dirty) { return Ok(Next::Commit); }
            if let Some(until) = self.wait_until {
                if Instant::now() < until {
                    if self.session.begin_frame() { continue; }
                    let info = self.session.finish_frame();
                    if info.quit || info.close { return Ok(Next::Quit); }
                    std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(16)));
                    continue;
                }
                self.wait_until = None;
            }
            match self.steps.pop_front() {
                Some(Step::Wait { ms }) => {
                    let delay = Duration::from_millis(ms);
                    self.wait_until = Some(Instant::now().checked_add(delay).ok_or("wait is too long")?);
                }
                Some(Step::Click { selector }) => {
                    self.session.finish_frame();
                    let node = self.session.query(&selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
                    let (x, y) = self.session.center_of(node).ok_or_else(|| format!("'{selector}' has no layout"))?;
                    self.session.pointer_move(x, y);
                    self.session.pointer_down(x, y, 0);
                    self.session.pointer_up(x, y, 0);
                }
                Some(Step::KeyDown { key, code }) => {
                    self.session.key_down(key_input(key, code));
                }
                Some(Step::KeyUp { key, code }) => self.session.key_up(key_input(key, code)),
                Some(Step::Screenshot { path }) => self.screenshot(&path)?,
                Some(Step::ExpectText { selector, contains }) => {
                    let node = self.session.query(&selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
                    let actual = self.session.engine.borrow().doc.text_content(node);
                    if !actual.contains(&contains) { return Err(format!("'{selector}' text {actual:?} does not contain {contains:?}")); }
                }
                Some(Step::ExpectAttr { selector, name, equals }) => {
                    let node = self.session.query(&selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
                    let engine = self.session.engine.borrow();
                    let actual = engine.doc.get_attr(node, &name);
                    if actual != Some(equals.as_str()) { return Err(format!("'{selector}' attribute '{name}' is {actual:?}, expected {equals:?}")); }
                }
                Some(Step::ExpectVisible { selector }) => {
                    let node = self.session.query(&selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
                    let rect = self.session.engine.borrow().element_rect(node).ok_or_else(|| format!("'{selector}' has no layout"))?;
                    if rect[2] <= 0.0 || rect[3] <= 0.0 || rect[0] + rect[2] <= 0.0 || rect[1] + rect[3] <= 0.0 || rect[0] >= self.size.0 as f32 || rect[1] >= self.size.1 as f32 {
                        return Err(format!("'{selector}' is outside the viewport: {rect:?}"));
                    }
                }
                Some(Step::ExpectNoErrors) => {
                    let errors = self.session.app.host.borrow().errors.clone();
                    if !errors.is_empty() { return Err(format!("frontend errors: {}", errors.join("; "))); }
                }
                None => return Ok(Next::Quit),
            }
        }
    }
    fn commit(&mut self, mut view: VNode) {
        let children = crate::shell::take_windows(&mut view);
        if !children.is_empty() { self.error = Some("headless scripts do not support child windows".into()); return; }
        self.session.app.commit(view);
        self.session.finish_frame();
    }
    fn session(&mut self) -> Option<&mut Session> { Some(&mut self.session) }
}
