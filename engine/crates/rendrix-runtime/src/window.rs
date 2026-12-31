//! The native window driver: winit event loop → per-window `Session` → `Presenter` → wgpu surface.
//!
//! The application asks for events ([`Shell::next`]), so the event loop is pumped rather than run.
//! When a frame is due and something wants to be handled first (a `frame` listener, a timer), the
//! frame waits until the application has committed its new view, then it is drawn at once.

use crate::present::{Miss, Presenter, WindowScreen, THREADED};
use crate::session::{KeyInput, Mods, Session, SystemClipboard};
use crate::shell::{take_windows, ChildWindow, Next, Shell};
use crate::spec::AppSpec;
use accesskit_winit::Adapter;
use rendrix_css::Cursor;
use rendrix_gfx::{GpuContext, Renderer};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
#[cfg(not(target_os = "ios"))]
use winit::event_loop::EventLoop;
#[cfg(not(target_os = "ios"))]
use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};

/// Phone and tablet: one full-screen window, touch input, a soft keyboard on demand.
const MOBILE: bool = cfg!(any(target_os = "android", target_os = "ios"));
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Theme, Window, WindowAttributes, WindowId};

/// Everything the driver needs to present and interact with one native window. Each window has a
/// document and an engine of its own, so an idle window costs no work.
struct WindowState {
    window: Arc<Window>,
    /// Renderer and swapchain.
    presenter: Presenter,
    instance: wgpu::Instance,
    config: wgpu::SurfaceConfiguration,
    alpha_modes: Vec<wgpu::CompositeAlphaMode>,
    session: Session,
    pace: Pace,
    /// When the monitor list and window placement were last written down, unless stale.
    placement: Option<Instant>,
    mods: ModifiersState,
    frame_wake: Option<Instant>,
    cursor_pos: PhysicalPosition<f64>,
    /// What the view calls this window (`None` for the first one).
    key: Option<String>,
    /// A frame waits for the application's new view.
    pending: bool,
    /// The size changed since the last frame. macOS resizes in a loop of its own, during which the
    /// application cannot run, so such a frame does not wait for it.
    resized: bool,
    visible: bool,
    /// Screen-reader bridge. `Some` once the adapter is attached; updates are pushed only when
    /// assistive technology is active (`update_if_active`) and only on repainted frames.
    a11y: Option<Adapter>,
    /// The tree handed to the adapter last, so a repaint only sends what changed.
    a11y_cache: Option<rendrix_host::a11y::TreeCache>,
    /// A file drag is hovering this window (for `dragenter` vs `dragover` synthesis).
    hovered_file: bool,
    /// Whether the OS pointer is currently shown (`cursor: none` hides it).
    cursor_visible: bool,
    /// Whether the soft keyboard is asked for (mobile shows it with a focused text control).
    #[cfg(any(target_os = "android", target_os = "ios"))]
    ime_on: bool,
}

/// When a window may start its frames.
struct Pace {
    /// Start of the last frame.
    last: Instant,
    /// Not before this, although something asked for one.
    not_before: Option<Instant>,
    /// Time between two refreshes of the window's display.
    refresh: Duration,
    /// Time between two frames when the application limits its frame rate.
    limit: Option<Duration>,
    /// Nobody can see the window.
    hidden: bool,
    /// Nothing was presented yet, or what was is gone.
    blank: bool,
}

/// Frames of a hidden window: enough for animations to notice the time.
const HIDDEN_INTERVAL: Duration = Duration::from_secs(1);

/// How old the monitor list and window placement may get while the window repaints.
const PLACEMENT_REFRESH: Duration = Duration::from_millis(500);

/// Bytes of decoded images handed to the GPU in one frame.
const UPLOAD_BUDGET: usize = 16 << 20;

impl Pace {
    /// How long to put a frame off, if at all.
    fn hold(&self, now: Instant) -> Option<Instant> {
        self.not_before.filter(|t| *t > now)
    }

    /// Decide when the next frame may start. A frame that presented something is followed at the
    /// presenter's pace, which is the display's. One that did not only paces at `refresh` when
    /// continuous work (animations) is active — an idle no-op redraw must not arm a 16 ms
    /// lockout that delays the next user input.
    fn after_frame(&mut self, presented: bool, continuous: bool) {
        let gap = if self.hidden {
            Some(HIDDEN_INTERVAL)
        } else {
            [self.limit, (!presented && continuous).then_some(self.refresh)].into_iter().flatten().max()
        };
        self.not_before = gap.map(|g| self.last + g);
    }
}

/// Follow the system's light or dark appearance. `KEEL_UI_THEME` overrides it.
fn apply_theme(session: &mut Session, system: Option<Theme>) {
    let dark = match std::env::var("KEEL_UI_THEME").map(|v| v.to_ascii_lowercase()).as_deref() {
        Ok("dark") => true,
        Ok("light") => false,
        _ => match system {
            Some(t) => t == Theme::Dark,
            None => return,
        },
    };
    session.set_dark(dark);
}

/// Time between refreshes of the display showing `window`.
fn refresh_interval(window: &Window) -> Duration {
    let hz = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).unwrap_or(60_000).clamp(10_000, 1_000_000);
    Duration::from_secs_f64(1000.0 / hz as f64)
}

/// A window's swapchain for its presenter.
fn screen(window: &Arc<Window>, surface: wgpu::Surface<'static>, config: &wgpu::SurfaceConfiguration, alpha_modes: Vec<wgpu::CompositeAlphaMode>) -> Box<WindowScreen> {
    // Only Wayland does something with the notice. winit delivers it through the main thread on
    // macOS and waits for that, which may itself be waiting for the frame being presented.
    let w = (!cfg!(target_os = "macos")).then(|| window.clone());
    let notify = move || {
        if let Some(w) = &w {
            w.pre_present_notify();
        }
    };
    Box::new(WindowScreen::new(surface, config.clone(), alpha_modes, Box::new(notify)))
}

pub(crate) struct Windows {
    spec: AppSpec,
    windows: HashMap<WindowId, WindowState>,
    main: Option<WindowId>,
    /// Windows the view asks for that the event loop has yet to open.
    opening: Vec<ChildWindow>,
    /// Windows the user closed although the view still has them.
    dismissed: HashSet<String>,
    /// The window the event being handled came from.
    current: Option<WindowId>,
    error: Option<String>,
    quit: bool,
    /// Delivers wake-ups and AccessKit action requests to the main thread.
    proxy: EventLoopProxy<UserEvent>,
    /// `KEEL_UI_DUMP_FRAME=<file.png>` writes every presented frame (throttled) to that file.
    dump: Option<(std::path::PathBuf, Instant)>,
    /// `KEEL_UI_TRACE_EVENTS=1` prints every window event (debugging input).
    trace: bool,
    /// Desktop gamepads; `None` when the system has no support for them.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pads: Option<crate::gamepad::Pads>,
    /// Whether any gamepad was connected at the last poll (keeps the loop polling at ~60 Hz).
    pads_active: bool,
    styles: u64,
    /// The debugging protocol's server, when a port was asked for.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    devtools: Option<crate::devtools_protocol::DevtoolsServer>,
}

/// What other threads tell the event loop.
#[derive(Debug)]
pub enum UserEvent {
    /// A request of assistive technology.
    Access(accesskit_winit::Event),
    /// The window's render thread is ready for another frame.
    Redraw(WindowId),
    /// A message was posted.
    Wake,
    /// Files the application reads changed on disk.
    Files,
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(e: accesskit_winit::Event) -> UserEvent {
        UserEvent::Access(e)
    }
}

/// The application's windows and the event loop they live in.
/// The running activity, which the event loop is built around.
#[cfg(target_os = "android")]
static ANDROID: std::sync::OnceLock<winit::platform::android::activity::AndroidApp> = std::sync::OnceLock::new();

/// Call first thing from `android_main`.
#[cfg(target_os = "android")]
pub fn set_android_app(app: winit::platform::android::activity::AndroidApp) {
    let _ = ANDROID.set(app);
}

pub struct WindowShell {
    #[cfg(not(target_os = "ios"))]
    event_loop: EventLoop<UserEvent>,
    state: Windows,
    /// The application changed something since the last commit.
    dirty: bool,
}

/// Newest modification time of the files below `dir`.
fn newest(dir: &std::path::Path) -> Option<std::time::SystemTime> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries.flatten().filter(|e| !e.file_name().to_string_lossy().starts_with('.')).filter_map(|e| {
        let m = e.metadata().ok()?;
        if m.is_dir() { newest(&e.path()) } else { m.modified().ok() }
    }).max()
}

impl WindowShell {
    /// Create the first window. It appears with the first view.
    pub fn open(spec: AppSpec) -> Result<WindowShell, String> {
        #[cfg(not(target_os = "ios"))]
        let event_loop = {
            let mut builder = EventLoop::<UserEvent>::with_user_event();
            #[cfg(target_os = "android")]
            {
                use winit::platform::android::EventLoopBuilderExtAndroid;
                builder.with_android_app(ANDROID.get().cloned().ok_or("the activity has not started")?);
            }
            builder.build().map_err(|e| format!("event loop: {e}"))?
        };
        #[cfg(not(target_os = "ios"))]
        let proxy = {
            event_loop.set_control_flow(ControlFlow::Wait);
            event_loop.create_proxy()
        };
        #[cfg(target_os = "ios")]
        let proxy = crate::ios::proxy()?;
        if let Some(dir) = spec.assets.dir.clone() {
            let proxy = proxy.clone();
            let mut last = newest(&dir);
            let _ = std::thread::Builder::new().name("keel-ui-files".into()).spawn(move || loop {
                std::thread::sleep(Duration::from_millis(200));
                let now = newest(&dir);
                if now != last {
                    last = now;
                    if proxy.send_event(UserEvent::Files).is_err() {
                        break;
                    }
                }
            });
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let devtools = crate::devtools_protocol::from_env(&spec.name, &spec.window_title());
        let state = Windows {
            spec,
            windows: HashMap::new(),
            main: None,
            opening: Vec::new(),
            dismissed: HashSet::new(),
            current: None,
            error: None,
            quit: false,
            proxy,
            dump: std::env::var_os("KEEL_UI_DUMP_FRAME").map(|p| (p.into(), Instant::now() - Duration::from_secs(1))),
            trace: std::env::var_os("KEEL_UI_TRACE_EVENTS").is_some(),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            pads: None,
            pads_active: false,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            devtools,
            styles: 0,
        };
        let mut shell = WindowShell {
            #[cfg(not(target_os = "ios"))]
            event_loop,
            state,
            dirty: true,
        };
        let end = Instant::now() + Duration::from_secs(10);
        while shell.state.main.is_none() {
            shell.pump(Some(Duration::from_millis(5)));
            if let Some(e) = shell.state.error.take() {
                return Err(e);
            }
            if Instant::now() > end {
                return Err("the system did not start the application".into());
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            shell.state.pads = crate::gamepad::Pads::new();
        }
        Ok(shell)
    }

    fn pump(&mut self, timeout: Option<Duration>) {
        #[cfg(not(target_os = "ios"))]
        if let PumpStatus::Exit(_) = self.event_loop.pump_app_events(timeout, &mut self.state) {
            self.state.quit = true;
        }
        // The system's loop runs the clock: `about_to_wait` already asked it to wake us.
        #[cfg(target_os = "ios")]
        {
            let _ = timeout;
            crate::ios::wait(&mut self.state);
        }
    }
}

impl Shell for WindowShell {
    fn next(&mut self) -> Result<Next, String> {
        loop {
            if let Some(e) = self.state.error.take() {
                return Err(e);
            }
            if self.state.quit || self.state.windows.values().any(|w| w.session.app.reload_requested) {
                return Ok(Next::Quit);
            }
            if let Some(d) = self.state.next_event() {
                self.dirty = true;
                return Ok(Next::Event(d));
            }
            if std::mem::take(&mut self.dirty) {
                return Ok(Next::Commit);
            }
            let waiting: Vec<WindowId> = self.state.windows.iter().filter(|(_, w)| w.pending).map(|(id, _)| *id).collect();
            if !waiting.is_empty() {
                for id in waiting {
                    self.state.draw(id);
                }
                continue;
            }
            // Elsewhere than on a Mac a wait uses the deadline from before the last commit.
            let timeout = self.state.schedule().map(|at| at.saturating_duration_since(Instant::now()));
            if !cfg!(target_os = "macos") {
                self.state.show_dialogs();
            }
            self.pump(timeout);
        }
    }

    fn commit(&mut self, mut view: rendrix_host::VNode) {
        let children = take_windows(&mut view);
        self.state.commit(view, children);
    }

    fn session(&mut self) -> Option<&mut Session> {
        let s = &mut self.state;
        let id = s.current.filter(|id| s.windows.contains_key(id)).or(s.main)?;
        s.windows.get_mut(&id).map(|w| &mut w.session)
    }
}

fn wake_at(deadline: f64, now: f64) -> Option<Instant> {
    let delay = Duration::try_from_secs_f64((deadline - now).max(0.0)).ok()?;
    Instant::now().checked_add(delay)
}

fn mods_of(m: ModifiersState) -> Mods {
    Mods { ctrl: m.control_key(), shift: m.shift_key(), alt: m.alt_key(), meta: m.super_key() }
}

fn key_name(key: &Key) -> String {
    match key {
        Key::Character(s) => s.to_string(),
        Key::Named(n) => match n {
            NamedKey::Space => " ".into(),
            NamedKey::Control => "Control".into(),
            NamedKey::Super => "Meta".into(),
            other => format!("{other:?}"),
        },
        Key::Dead(_) => "Dead".into(),
        Key::Unidentified(_) => "Unidentified".into(),
    }
}

/// The name of a physical key, as in the W3C specification. winit names the specification's `MetaLeft`/`MetaRight` (the Windows key,
/// Command on macOS) `SuperLeft`/`SuperRight`; every other `KeyCode` variant already matches.
fn code_name(key: PhysicalKey) -> String {
    match key {
        PhysicalKey::Code(KeyCode::SuperLeft) => "MetaLeft".into(),
        PhysicalKey::Code(KeyCode::SuperRight) => "MetaRight".into(),
        PhysicalKey::Code(c) => format!("{c:?}"),
        PhysicalKey::Unidentified(_) => "Unidentified".into(),
    }
}

fn translate_key(ev: &KeyEvent, mods: ModifiersState) -> KeyInput {
    let code = code_name(ev.physical_key);
    KeyInput { key: key_name(&ev.logical_key), code, text: ev.text.as_ref().map(|t| t.to_string()), repeat: ev.repeat, mods: mods_of(mods) }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn window_shortcuts_are_the_macs_and_only_on_a_mac() {
        let k = |key: &str, ctrl, shift| crate::session::KeyInput { key: key.into(), code: String::new(), text: None, repeat: false, mods: Mods { ctrl, shift, alt: false, meta: true } };
        let on_mac = |s| cfg!(target_os = "macos").then_some(s);
        assert_eq!(mac_window_shortcut(&k("w", false, false)), on_mac(MacShortcut::Close));
        assert_eq!(mac_window_shortcut(&k("m", false, false)), on_mac(MacShortcut::Minimize));
        assert_eq!(mac_window_shortcut(&k("f", true, false)), on_mac(MacShortcut::Fullscreen));
        assert_eq!(mac_window_shortcut(&k("f", false, false)), None);
        assert_eq!(mac_window_shortcut(&k("w", false, true)), None);
    }

    #[test]
    fn command_and_windows_keys_are_called_meta() {
        assert_eq!(code_name(PhysicalKey::Code(KeyCode::SuperLeft)), "MetaLeft");
        assert_eq!(code_name(PhysicalKey::Code(KeyCode::SuperRight)), "MetaRight");
        assert_eq!(code_name(PhysicalKey::Code(KeyCode::KeyA)), "KeyA");
        assert_eq!(code_name(PhysicalKey::Code(KeyCode::ControlLeft)), "ControlLeft");
    }
}

/// The application identity a Linux window manager sees: Wayland's `app_id` and X11's `WM_CLASS`.
/// Compositors match it to a `.desktop` file to pick the icon, name and taskbar grouping; winit
/// sets no `app_id` at all unless asked, which leaves every Wayland window anonymous. Restricted to
/// the characters a desktop-file id allows.
#[cfg_attr(not(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android")))), allow(dead_code))]
fn desktop_app_id(name: &str) -> String {
    let id: String = name.trim().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' }).collect();
    let id = id.trim_matches('-');
    if id.is_empty() { "keel-app".into() } else { id.to_string() }
}

#[cfg(test)]
mod app_id_tests {
    use super::*;

    #[test]
    fn names_become_desktop_file_ids() {
        assert_eq!(desktop_app_id("My App"), "My-App");
        assert_eq!(desktop_app_id("  notes.v2  "), "notes.v2");
        assert_eq!(desktop_app_id("café ☕"), "caf");
        assert_eq!(desktop_app_id("☕☕"), "keel-app");
        assert_eq!(desktop_app_id(""), "keel-app");
    }
}

#[derive(Debug, PartialEq)]
enum MacShortcut {
    Close,
    Minimize,
    Fullscreen,
}

/// The window shortcuts every Mac application has. Windows and most Linux desktops handle theirs
/// (Alt+F4 and such) themselves; on a Mac they belong to the application.
fn mac_window_shortcut(k: &crate::session::KeyInput) -> Option<MacShortcut> {
    let m = k.mods;
    if !cfg!(target_os = "macos") || !m.meta || m.alt || m.shift {
        return None;
    }
    match (k.key.as_str(), m.ctrl) {
        ("w", false) => Some(MacShortcut::Close),
        ("m", false) => Some(MacShortcut::Minimize),
        ("f", true) => Some(MacShortcut::Fullscreen),
        _ => None,
    }
}

fn cursor_icon(c: Cursor) -> CursorIcon {
    match c {
        Cursor::Pointer => CursorIcon::Pointer,
        Cursor::Text => CursorIcon::Text,
        Cursor::Move => CursorIcon::Move,
        Cursor::NotAllowed => CursorIcon::NotAllowed,
        Cursor::Grab => CursorIcon::Grab,
        Cursor::Grabbing => CursorIcon::Grabbing,
        Cursor::Crosshair => CursorIcon::Crosshair,
        Cursor::Wait => CursorIcon::Wait,
        Cursor::Help => CursorIcon::Help,
        Cursor::ColResize => CursorIcon::ColResize,
        Cursor::RowResize => CursorIcon::RowResize,
        Cursor::EwResize => CursorIcon::EwResize,
        Cursor::NsResize => CursorIcon::NsResize,
        Cursor::NwseResize => CursorIcon::NwseResize,
        Cursor::NeswResize => CursorIcon::NeswResize,
        Cursor::ZoomIn => CursorIcon::ZoomIn,
        Cursor::ZoomOut => CursorIcon::ZoomOut,
        Cursor::Progress => CursorIcon::Progress,
        Cursor::Copy => CursorIcon::Copy,
        // Hiding the pointer needs window support; show the default arrow.
        Cursor::None => CursorIcon::Default,
        Cursor::Auto | Cursor::Default => CursorIcon::Default,
    }
}

/// Set or clear the macOS Dock icon badge label (empty string clears it).
#[cfg(target_os = "macos")]
fn set_macos_dock_badge(label: &str) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;
    let Some(cls) = AnyClass::get(c"NSApplication") else { return };
    unsafe {
        let app: *mut AnyObject = msg_send![cls, sharedApplication];
        if app.is_null() {
            return;
        }
        let tile: *mut AnyObject = msg_send![app, dockTile];
        if tile.is_null() {
            return;
        }
        let ns = if label.is_empty() { None } else { Some(NSString::from_str(label)) };
        let ptr: *const NSString = ns.as_deref().map_or(std::ptr::null(), |s| s as *const NSString);
        let _: () = msg_send![tile, setBadgeLabel: ptr];
    }
}

/// Move the window to a new device when the driver lost the current one (a driver update or
/// reset, a removed GPU). Its surface stays; what the application drew is drawn again.
fn recover_gpu(state: &mut WindowState) -> Result<(), String> {
    let lost = state.session.engine.borrow().gpu.as_ref().and_then(|g| g.health.lost());
    let Some(reason) = lost else { return Ok(()) };
    let (instance, format) = (state.instance.clone(), state.config.format);
    let ctx = state.presenter.replace_renderer(|surface| {
        let ctx = GpuContext::new(surface, Some(instance)).map_err(|e| format!("GPU device lost ({reason}) and not replaced: {e}"))?;
        Ok((Renderer::new(ctx.device.clone(), ctx.queue.clone(), format), ctx))
    })?;
    eprintln!("[keel-ui] GPU device lost ({reason}); continuing on {}", ctx.adapter_name());
    state.session.replace_gpu(ctx);
    Ok(())
}

/// Match the surface and session to the window's current size.
/// The size of what is drawn into. On iOS the view covers the whole screen, and `inner_size` is
/// only its safe part.
fn surface_size(window: &Window) -> winit::dpi::PhysicalSize<u32> {
    if cfg!(target_os = "ios") {
        window.outer_size()
    } else {
        window.inner_size()
    }
}

/// System insets (notch, bars) as top, right, bottom, left, in physical pixels.
#[cfg(target_os = "ios")]
fn window_insets(window: &Window) -> [f64; 4] {
    let (Ok(inner), Ok(outer)) = (window.inner_position(), window.outer_position()) else { return [0.0; 4] };
    let (safe, full) = (window.inner_size(), window.outer_size());
    let (top, left) = ((inner.y - outer.y) as f64, (inner.x - outer.x) as f64);
    [top, full.width as f64 - left - safe.width as f64, full.height as f64 - top - safe.height as f64, left]
}

#[cfg(target_os = "android")]
fn window_insets(window: &Window) -> [f64; 4] {
    use winit::platform::android::WindowExtAndroid;
    let r = window.content_rect();
    // An empty rectangle means the activity has not reported its content area yet.
    if r.right <= r.left || r.bottom <= r.top {
        return [0.0; 4];
    }
    let full = window.inner_size();
    [r.top as f64, full.width as f64 - r.right as f64, full.height as f64 - r.bottom as f64, r.left as f64]
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn window_insets(_window: &Window) -> [f64; 4] {
    [0.0; 4]
}

/// Give CSS `env(safe-area-inset-*)` the current insets. Android does not report changes, so this
/// also runs with every frame there; nothing happens when they are the same.
fn refresh_safe_area(window: &Window, session: &mut Session) {
    let scale = window.scale_factor();
    let [t, r, b, l] = window_insets(window).map(|v| (v / scale) as f32);
    session.set_safe_area(t, r, b, l);
}

fn resize_window_state(state: &mut WindowState) {
    let size = surface_size(&state.window);
    let empty = size.width == 0 || size.height == 0;
    // The last frame has the old size (or was cleared on minimize): nothing but a new one may be shown.
    state.presenter.pause(true);
    state.pace.not_before = None;
    state.pace.blank = true;
    state.placement = None;
    if empty {
        return;
    }
    (state.config.width, state.config.height) = (size.width, size.height);
    let s = state.window.scale_factor();
    state.session.resize((size.width as f64 / s) as f32, (size.height as f64 / s) as f32, s as f32);
    state.resized = true;
}

impl WindowState {
    /// Ask for a frame as soon as the window may have one.
    fn want_frame(&mut self) {
        if self.pending || !self.visible {
            return;
        }
        match self.pace.hold(Instant::now()) {
            Some(at) => self.frame_wake = Some(self.frame_wake.map_or(at, |w| w.min(at))),
            None => self.window.request_redraw(),
        }
    }

    /// Show a new view, and with the first one the window itself.
    fn show(&mut self, view: rendrix_host::VNode) {
        self.session.app.commit(view);
        if !self.visible {
            self.visible = true;
            self.window.set_visible(true);
            self.window.request_redraw();
        } else if self.session.engine.borrow().needs_update() {
            self.want_frame();
        }
    }
}

impl Windows {
    fn next_event(&mut self) -> Option<rendrix_host::Delivery> {
        let mut ids: Vec<WindowId> = self.windows.keys().copied().collect();
        ids.sort_by_key(|id| Some(*id) != self.main);
        for id in ids {
            if let Some(d) = self.windows.get_mut(&id).and_then(|w| w.session.app.next_event()) {
                self.current = Some(id);
                return Some(d);
            }
        }
        None
    }

    fn show_dialogs(&mut self) {
        for w in self.windows.values() {
            let host = w.session.app.host.clone();
            host.borrow_mut().show_dialogs();
        }
    }

    fn commit(&mut self, view: rendrix_host::VNode, children: Vec<ChildWindow>) {
        self.opening.clear();
        self.dismissed.retain(|k| children.iter().any(|c| c.key == *k));
        let gone: Vec<WindowId> = self.windows.iter().filter(|(_, w)| w.key.as_ref().is_some_and(|k| !children.iter().any(|c| c.key == *k))).map(|(id, _)| *id).collect();
        for id in gone {
            self.windows.remove(&id);
        }
        for child in children {
            if self.dismissed.contains(&child.key) {
                continue;
            }
            match self.windows.values_mut().find(|w| w.key.as_deref() == Some(&child.key)) {
                Some(w) => {
                    if w.session.title() != child.title {
                        w.session.set_title(&child.title);
                        w.window.set_title(&child.title);
                    }
                    w.show(child.view);
                }
                None => self.opening.push(child),
            }
        }
        if let Some(w) = self.main.and_then(|id| self.windows.get_mut(&id)) {
            w.show(view);
        }
        if !self.opening.is_empty() {
            let _ = self.proxy.send_event(UserEvent::Wake);
        }
    }

    /// Build one native window with a document of its own.
    fn create_window_state(&mut self, event_loop: &ActiveEventLoop, (width, height): (u32, u32), title: &str, key: Option<String>) -> Result<WindowId, String> {
        // AccessKit requires the adapter to exist before the window is shown for the first time.
        let attrs = WindowAttributes::default().with_visible(false).with_title(title).with_inner_size(LogicalSize::new(width as f64, height as f64));
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
        let attrs = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            let id = desktop_app_id(&self.spec.name);
            attrs.with_name(id.clone(), id)
        };
        let window = Arc::new(event_loop.create_window(attrs).map_err(|e| format!("create window: {e}"))?);
        let id = window.id();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: rendrix_gfx::context::default_backends(), flags: wgpu::InstanceFlags::from_build_config().with_env(), ..Default::default() });
        let surface = instance.create_surface(window.clone()).map_err(|e| format!("create surface: {e}"))?;
        let ctx = GpuContext::new(Some(&surface), Some(instance.clone()))?;
        let caps = surface.get_capabilities(&ctx.adapter);
        // Blend in sRGB space like CSS does: use a non-sRGB surface format.
        let format = caps.formats.iter().find(|f| !f.is_srgb()).copied().unwrap_or(caps.formats[0]);
        let size = surface_size(&window);
        let alpha_modes = caps.alpha_modes.clone();
        let alpha_mode = alpha_modes.iter().copied().find(|m| *m == wgpu::CompositeAlphaMode::Opaque).unwrap_or(alpha_modes[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&ctx.device, &config);
        let renderer = Renderer::new(ctx.device.clone(), ctx.queue.clone(), format);
        let scale = window.scale_factor();
        let (lw, lh) = (size.width as f64 / scale, size.height as f64 / scale);
        if self.trace {
            eprintln!("[keel-ui] adapter: {}  surface: {:?}  scale: {scale}", {
                let i = ctx.adapter.get_info();
                format!("{} ({:?})", i.name, i.backend)
            }, format);
        }
        let rendering = self.spec.rendering.resolve();
        let mut session = Session::new(&self.spec, Box::new(SystemClipboard::default()), (lw as f32, lh as f32, scale as f32));
        {
            let mut host = session.app.host.borrow_mut();
            // Android has no desktop services: the host refuses those calls there.
            #[cfg(not(target_os = "android"))]
            host.set_desktop_backend(Box::new(crate::desktop_native::NativeDesktop::new()));
            host.set_media_output(rendrix_host::MediaOutput::Device);
            let proxy = std::sync::Mutex::new(self.proxy.clone());
            host.signals.set_waker(Arc::new(move || {
                let _ = proxy.lock().unwrap_or_else(|e| e.into_inner()).send_event(UserEvent::Wake);
            }));
        }
        session.app.attach_gpu(ctx);
        session.set_title(title);
        // `request_redraw` waits for the main thread on macOS, so ask through the event loop there.
        let wake: Box<dyn Fn() + Send + Sync> = if cfg!(target_os = "macos") {
            let proxy = self.proxy.clone();
            Box::new(move || {
                let _ = proxy.send_event(UserEvent::Redraw(id));
            })
        } else {
            let waker = window.clone();
            Box::new(move || waker.request_redraw())
        };
        apply_theme(&mut session, window.theme());
        crate::devtools::attach_from_env(&mut session);
        let presenter = Presenter::new(renderer, screen(&window, surface, &config, alpha_modes.clone()), (config.width, config.height), THREADED && rendering.render_thread, wake);
        {
            let mut engine = session.engine.borrow_mut();
            engine.threads = rendering.threads;
            if rendering.threads > 1 {
                engine.decode_images_in_background();
                engine.upload_budget = UPLOAD_BUDGET;
            }
            // Without a render thread there is nobody to continue it.
            engine.record_motion = presenter.threaded();
        }
        let refresh = refresh_interval(&window);
        presenter.set_interval(refresh);
        let pace = Pace { last: Instant::now(), not_before: None, refresh, limit: rendering.frame_interval, hidden: false, blank: true };
        window.set_ime_allowed(!MOBILE);
        refresh_safe_area(&window, &mut session);
        // The screen-reader bridge has to exist before the window is first shown.
        let a11y = Some(Adapter::with_event_loop_proxy(event_loop, &window, self.proxy.clone()));
        self.windows.insert(id, WindowState { frame_wake: None, mods: ModifiersState::empty(), window, presenter, instance, config, alpha_modes, session, pace, placement: None, cursor_pos: PhysicalPosition::new(0.0, 0.0), key, pending: false, resized: false, visible: false, hovered_file: false, cursor_visible: true, #[cfg(any(target_os = "android", target_os = "ios"))] ime_on: false, a11y, a11y_cache: None });
        Ok(id)
    }

    /// Open the windows the last view added.
    fn open_children(&mut self, event_loop: &ActiveEventLoop) {
        for child in std::mem::take(&mut self.opening) {
            match self.create_window_state(event_loop, child.size, &child.title, Some(child.key.clone())) {
                Ok(id) => self.windows.get_mut(&id).expect("just inserted").show(child.view),
                Err(e) => eprintln!("[keel-ui] could not open window '{}': {e}", child.key),
            }
        }
    }

    fn logical(&self, id: WindowId, p: PhysicalPosition<f64>) -> (f32, f32) {
        let s = self.windows.get(&id).map(|g| g.window.scale_factor()).unwrap_or(1.0);
        ((p.x / s) as f32, (p.y / s) as f32)
    }

    fn drag_files(&mut self, id: WindowId, kind: &str, paths: &[String]) {
        let Some(state) = self.windows.get_mut(&id) else { return };
        let s = state.window.scale_factor();
        state.session.files(kind, (state.cursor_pos.x / s) as f32, (state.cursor_pos.y / s) as f32, paths);
    }

    /// Close a window. The first one takes the application with it.
    fn close_window(&mut self, id: WindowId) {
        let Some(mut w) = self.windows.remove(&id) else { return };
        match w.key.take() {
            None => self.quit = true,
            Some(key) => {
                self.dismissed.insert(key);
                // The listener is in the view the first window was built from.
                let body = w.session.engine.borrow().doc.body();
                if let Some(body) = body {
                    w.session.app.emit("close", body, Default::default());
                }
                if let Some(main) = self.main.and_then(|id| self.windows.get_mut(&id)) {
                    while let Some(d) = w.session.app.next_event() {
                        main.session.app.deliver(d);
                    }
                }
            }
        }
    }

    /// A frame is due: collect what the application has to handle first, or draw it.
    fn redraw(&mut self, id: WindowId) {
        let Some(state) = self.windows.get_mut(&id) else { return };
        if state.pending {
            self.draw(id);
            return;
        }
        if let Some(at) = state.pace.hold(Instant::now()) {
            state.frame_wake = Some(state.frame_wake.map_or(at, |w| w.min(at)));
            return;
        }
        // One frame at a time: the presenter asks for this redraw again when it is done.
        if !state.presenter.ready() {
            return;
        }
        state.pace.last = Instant::now();
        if let Err(e) = recover_gpu(state) {
            self.error = Some(e);
            return;
        }
        let live = std::mem::take(&mut state.resized);
        if state.session.begin_frame() && !live {
            state.pending = true;
            return;
        }
        self.draw(id);
    }

    /// Style, lay out and present a window's document as it is now.
    fn draw(&mut self, id: WindowId) {
        let Some(state) = self.windows.get_mut(&id) else { return };
        state.pending = false;
        if MOBILE {
            refresh_safe_area(&state.window, &mut state.session);
        }
        let info = state.session.finish_frame();
        if info.quit {
            self.quit = true;
            return;
        }
        if info.close {
            self.close_window(id);
            return;
        }
        if let Some(t) = &info.title {
            state.window.set_title(t);
        }
        if let Some((w, h)) = info.resize {
            let _ = state.window.request_inner_size(LogicalSize::new(w as f64, h as f64));
        }
        for cmd in &info.window_commands {
            use rendrix_host::WindowCommand as WC;
            match cmd {
                WC::SetMinSize(w, h) => state.window.set_min_inner_size(Some(LogicalSize::new(*w as f64, *h as f64))),
                WC::SetMaxSize(w, h) => state.window.set_max_inner_size(Some(LogicalSize::new(*w as f64, *h as f64))),
                WC::SetPosition(x, y) => state.window.set_outer_position(LogicalPosition::new(*x as f64, *y as f64)),
                WC::SetAlwaysOnTop(on) => {
                    state.window.set_window_level(if *on { winit::window::WindowLevel::AlwaysOnTop } else { winit::window::WindowLevel::Normal });
                }
                WC::SetDecorations(on) => state.window.set_decorations(*on),
                WC::SetResizable(on) => state.window.set_resizable(*on),
                WC::SetTransparent(on) => {
                    state.window.set_transparent(*on);
                    state.presenter.set_transparent(*on);
                }
                WC::SetClickThrough(on) => { let _ = state.window.set_cursor_hittest(!*on); }
                WC::SetFullscreen(on) => {
                    state.window.set_fullscreen(if *on { Some(winit::window::Fullscreen::Borderless(None)) } else { None });
                }
                WC::Minimize => state.window.set_minimized(true),
                WC::Maximize => state.window.set_maximized(true),
                WC::Unmaximize => state.window.set_maximized(false),
                WC::Focus => {
                    // Focusing does nothing to a minimized window.
                    if state.window.is_minimized() == Some(true) {
                        state.window.set_minimized(false);
                    }
                    state.window.focus_window();
                }
                WC::Center => {
                    if let Some(mon) = state.window.current_monitor() {
                        let ms = mon.size();
                        let ws = state.window.outer_size();
                        let mp = mon.position();
                        let x = mp.x + ((ms.width as i32 - ws.width as i32) / 2).max(0);
                        let y = mp.y + ((ms.height as i32 - ws.height as i32) / 2).max(0);
                        state.window.set_outer_position(PhysicalPosition::new(x, y));
                    }
                }
                WC::SetBadge(label) => {
                    #[cfg(target_os = "macos")]
                    set_macos_dock_badge(label);
                    #[cfg(not(target_os = "macos"))]
                    let _ = label;
                }
                WC::SetTaskbarProgress(_, _) | WC::SetTitle(_) | WC::Close | WC::Resize(_, _) | WC::Quit => {}
            }
        }
        // Keep the monitor list and window placement fresh. Asking the system takes longer than many
        // frames do, so only when something may have changed, or it has been a while.
        if !info.window_commands.is_empty() {
            state.placement = None;
        }
        if state.placement.is_none_or(|t| info.repainted && t.elapsed() > PLACEMENT_REFRESH) {
            state.placement = Some(Instant::now());
            state.pace.refresh = refresh_interval(&state.window);
            state.presenter.set_interval(state.pace.refresh);
            let monitors: Vec<serde_json::Value> = state
                .window
                .available_monitors()
                .enumerate()
                .map(|(idx, m)| {
                    let sz = m.size();
                    let pos = m.position();
                    serde_json::json!({
                        "name": m.name(),
                        "width": sz.width,
                        "height": sz.height,
                        "scale": m.scale_factor(),
                        "refresh": m.refresh_rate_millihertz().map(|r| r as f64 / 1000.0),
                        "x": pos.x,
                        "y": pos.y,
                        "primary": idx == 0,
                    })
                })
                .collect();
            let ws = surface_size(&state.window);
            let sf = state.window.scale_factor();
            let pos = state.window.outer_position().ok();
            let wstate = serde_json::json!({
                "width": ws.width as f64 / sf,
                "height": ws.height as f64 / sf,
                "x": pos.map(|p| p.x as f64 / sf),
                "y": pos.map(|p| p.y as f64 / sf),
                "maximized": state.window.is_maximized(),
                "minimized": state.window.is_minimized().unwrap_or(false),
                "fullscreen": state.window.fullscreen().is_some(),
                "scale": sf,
                "monitors": monitors,
            });
            state.session.app.host.borrow_mut().window_state_json = wstate.to_string();
        }
        if let Some(c) = info.cursor {
            let visible = c != Cursor::None;
            if visible != state.cursor_visible {
                state.cursor_visible = visible;
                state.window.set_cursor_visible(visible);
            }
            if visible {
                state.window.set_cursor(cursor_icon(c));
            }
        }
        // Mobile: the soft keyboard is up exactly while a text control has focus. Desktop keeps the
        // input method on, so composition works from the first keystroke.
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if info.text_input != state.ime_on {
            state.ime_on = info.text_input;
            state.window.set_ime_allowed(info.text_input);
        }
        if let Some(r) = state.session.caret_rect() {
            state.window.set_ime_cursor_area(LogicalPosition::new(r[0] as f64, r[1] as f64), LogicalSize::new(r[2] as f64, r[3] as f64));
        }
        let size = surface_size(&state.window);
        if size.width == 0 || size.height == 0 {
            return;
        }
        let missed = state.presenter.missed();
        if let Some(Miss::Fatal(e)) = missed {
            self.error = Some(e);
            return;
        }
        let present = info.repainted || state.pace.blank || missed.is_some();
        state.presenter.pause(state.pace.hidden);
        if present {
            let (size, scale) = ((size.width, size.height), state.window.scale_factor() as f32);
            state.presenter.submit(&mut state.session, size, scale);
            state.session.observe(state.presenter.rendered());
            state.pace.blank = false;
            if let Some((path, last)) = &mut self.dump {
                if last.elapsed() > Duration::from_millis(150) {
                    *last = Instant::now();
                    let rgba = state.presenter.capture(&state.session, size, scale);
                    let _ = image::save_buffer(&*path, &rgba, size.0, size.1, image::ColorType::Rgba8);
                }
            }
        }
        state.pace.after_frame(present, info.continuous);
        // Fresh display list → push the accessibility tree, but only while AT is listening, and
        // only the nodes whose semantics changed since the last push.
        if info.repainted {
            if let Some(adapter) = state.a11y.as_mut() {
                if let Some(update) = rendrix_host::a11y::update(&state.session.app.host.borrow(), &mut state.a11y_cache) {
                    adapter.update_if_active(|| update);
                }
            }
        }
        state.frame_wake = info.next_wake_s.and_then(|t| wake_at(t, state.session.now_s()));
        if info.continuous {
            state.want_frame();
        }
    }
}

impl Windows {
    /// Run timers, ask for the frames that are due, and say when to look again.
    /// Answer the debugging protocol, which drives the first window.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn serve_devtools(&mut self) {
        let Some(server) = self.devtools.as_mut() else { return };
        let Some(state) = self.main.and_then(|id| self.windows.get_mut(&id)) else { return };
        let presenter = &mut state.presenter;
        let size = (state.config.width, state.config.height);
        let scale = state.window.scale_factor() as f32;
        let outcome = server.poll(&mut state.session, &mut |session| {
            session.finish_frame();
            let pixels = presenter.capture(session, size, scale);
            crate::devtools_protocol::encode_png(&pixels, size.0, size.1)
        });
        if outcome.handled {
            state.want_frame();
        }
        if outcome.close_requested {
            self.quit = true;
        }
    }

    fn schedule(&mut self) -> Option<Instant> {
        // The system does not wake us for gamepads: poll, and keep going while one is connected.
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(pads) = self.pads.as_mut() {
            let snapshot = pads.poll();
            self.pads_active = snapshot.iter().any(|(_, s)| s.is_some());
            for state in self.windows.values_mut() {
                for (i, s) in &snapshot {
                    state.session.set_gamepad(*i, s.clone());
                }
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        self.serve_devtools();
        let now = Instant::now();
        let mut earliest = self.pads_active.then(|| now + Duration::from_millis(16));
        let mut at_latest = |at: Instant| earliest = Some(earliest.map_or(at, |e: Instant| e.min(at)));
        if self.quit || self.error.is_some() || !self.opening.is_empty() {
            at_latest(now);
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.devtools.is_some() {
            at_latest(now + crate::devtools_protocol::POLL);
        }
        for state in self.windows.values_mut() {
            if let Some(shown) = state.session.with_devtools(|d, s| (d.tick(s), d.visible())) {
                if shown.1 {
                    at_latest(now + crate::devtools::REFRESH);
                }
            }
            let next = state.session.pump();
            let tick = state.session.app.tick_info();
            if state.session.app.has_events() {
                at_latest(now);
                continue;
            }
            if state.session.engine.borrow().needs_update() || tick.wants_frame {
                state.want_frame();
            }
            if tick.pending_io {
                at_latest(now + Duration::from_millis(16));
            }
            // Session clocks start at different instants. Convert each deadline
            // before comparing it with another window's or the I/O poll interval.
            if let Some(at) = next.and_then(|t| wake_at(t, state.session.now_s())) {
                at_latest(at);
            }
            if let Some(at) = state.frame_wake {
                if at <= now {
                    state.frame_wake = None;
                    state.window.request_redraw();
                } else {
                    at_latest(at);
                }
            }
        }
        earliest
    }
}

impl ApplicationHandler<UserEvent> for Windows {
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        // Android destroys the native window here; the surface must not outlive it.
        if cfg!(target_os = "android") {
            for state in self.windows.values_mut() {
                state.presenter.set_screen(None);
            }
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.main.is_some() {
            // Back from suspension: the application's state survived, the native surface did not.
            for state in self.windows.values_mut() {
                if state.presenter.has_screen() {
                    continue;
                }
                match state.instance.create_surface(state.window.clone()) {
                    Ok(surface) => state.presenter.set_screen(Some(screen(&state.window, surface, &state.config, state.alpha_modes.clone()))),
                    Err(e) => {
                        self.error = Some(format!("recreate surface: {e}"));
                        return;
                    }
                }
                resize_window_state(state);
                // The new surface holds nothing yet: present even if nothing changed.
                state.pace.blank = true;
                state.window.request_redraw();
            }
            return;
        }
        let (size, title) = ((self.spec.width, self.spec.height), self.spec.window_title());
        match self.create_window_state(event_loop, size, &title, None) {
            Ok(id) => self.main = Some(id),
            Err(e) => self.error = Some(e),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.show_dialogs();
        self.open_children(event_loop);
        let next = self.schedule();
        event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.trace && !matches!(event, WindowEvent::RedrawRequested) {
            eprintln!("[event] {event:?}");
        }
        if !self.windows.contains_key(&id) {
            return;
        }
        // AT adapters inspect every event before the application does.
        if let Some(state) = self.windows.get_mut(&id) {
            if let Some(a) = state.a11y.as_mut() {
                a.process_event(&state.window, &event);
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                // An application that listens decides itself whether the window closes.
                if let Some(state) = self.windows.get_mut(&id).filter(|s| s.key.is_none() && s.session.app.hears("closerequest")) {
                    state.session.app.announce("closerequest", Default::default());
                    return;
                }
                self.close_window(id);
                return;
            }
            WindowEvent::RedrawRequested => {
                self.redraw(id);
                return;
            }
            WindowEvent::Resized(_) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    resize_window_state(state);
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(state) = self.windows.get_mut(&id) {
                    resize_window_state(state);
                }
            }
            WindowEvent::Moved(_) => {
                // Possibly onto a display with another refresh rate.
                if let Some(state) = self.windows.get_mut(&id) {
                    state.placement = None;
                }
                return;
            }
            WindowEvent::Occluded(hidden) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.pace.hidden = hidden;
                    state.pace.not_before = None;
                    state.presenter.pause(hidden);
                }
            }
            WindowEvent::ThemeChanged(theme) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    apply_theme(&mut s.session, Some(theme));
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    s.mods = m.state();
                    s.session.set_mods(mods_of(s.mods));
                }
            }
            WindowEvent::Focused(f) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    if !f {
                        s.mods = ModifiersState::empty();
                        s.session.set_mods(mods_of(s.mods));
                    }
                    s.session.set_window_focused(f);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = self.logical(id, position);
                if let Some(s) = self.windows.get_mut(&id) {
                    s.cursor_pos = position;
                    s.session.pointer_move(x, y);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if let Some(s) = self.windows.get_mut(&id) {
                    s.session.pointer_move(-1.0, -1.0);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                    MouseButton::Other(n) => n as u32,
                };
                let (x, y) = self.windows.get(&id).map(|s| {
                    let f = s.window.scale_factor();
                    ((s.cursor_pos.x / f) as f32, (s.cursor_pos.y / f) as f32)
                }).unwrap_or((0.0, 0.0));
                if let Some(s) = self.windows.get_mut(&id) {
                    match state {
                        ElementState::Pressed => s.session.pointer_down(x, y, b),
                        ElementState::Released => s.session.pointer_up(x, y, b),
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (pos, scale) = self.windows.get(&id).map(|s| (s.cursor_pos, s.window.scale_factor())).unwrap_or((PhysicalPosition::new(0.0, 0.0), 1.0));
                let (x, y) = ((pos.x / scale) as f32, (pos.y / scale) as f32);
                // winit: positive y scrolls content down (wheel up); the DOM's deltaY is the opposite.
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(dx, dy) => (-dx * 48.0, -dy * 48.0),
                    MouseScrollDelta::PixelDelta(p) => ((-p.x / scale) as f32, ((-p.y / scale) as f32)),
                };
                if let Some(s) = self.windows.get_mut(&id) {
                    s.session.wheel(x, y, dx, dy);
                }
            }
            WindowEvent::Touch(touch) => {
                let s = self.windows.get(&id).map(|g| g.window.scale_factor()).unwrap_or(1.0);
                let (x, y) = ((touch.location.x / s) as f32, (touch.location.y / s) as f32);
                // winit touch ids are 64-bit; DOM touch identifiers are small ints.
                let tid = (touch.id & 0xffff) as u32;
                if let Some(st) = self.windows.get_mut(&id) {
                    if st.session.app.host.borrow().max_touch_points == 0 {
                        st.session.set_max_touch_points(5);
                    }
                    match touch.phase {
                        winit::event::TouchPhase::Started => st.session.touch_start(tid, x, y),
                        winit::event::TouchPhase::Moved => st.session.touch_move(tid, x, y),
                        winit::event::TouchPhase::Ended => st.session.touch_end(tid, x, y),
                        winit::event::TouchPhase::Cancelled => st.session.touch_cancel(tid),
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let Some(s) = self.windows.get_mut(&id) {
                    let k = translate_key(&event, s.mods);
                    if event.state == ElementState::Released {
                        s.session.key_up(k);
                    } else {
                        // Android's back button leaves the app unless the view claims it.
                        if cfg!(target_os = "android") && matches!(k.key.as_str(), "GoBack" | "BrowserBack") {
                            if s.session.back_requested() {
                                self.close_window(id);
                            }
                            return;
                        }
                        let shortcut = mac_window_shortcut(&k);
                        if s.session.key_down(k) && !event.repeat {
                            match shortcut {
                                Some(MacShortcut::Close) => {
                                    self.close_window(id);
                                    return;
                                }
                                Some(MacShortcut::Minimize) => s.window.set_minimized(true),
                                Some(MacShortcut::Fullscreen) => {
                                    let on = s.window.fullscreen().is_none();
                                    s.window.set_fullscreen(on.then_some(winit::window::Fullscreen::Borderless(None)));
                                }
                                None => {}
                            }
                        }
                    }
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    s.session.text_commit(&text);
                }
            }
            WindowEvent::HoveredFile(path) => {
                let first = !self.windows.get(&id).is_some_and(|s| s.hovered_file);
                if let Some(s) = self.windows.get_mut(&id) {
                    s.hovered_file = true;
                }
                self.drag_files(id, if first { "dragenter" } else { "dragover" }, &[path.to_string_lossy().into_owned()]);
            }
            WindowEvent::HoveredFileCancelled => {
                if let Some(s) = self.windows.get_mut(&id) {
                    s.hovered_file = false;
                }
                self.drag_files(id, "dragleave", &[]);
            }
            WindowEvent::DroppedFile(path) => {
                if let Some(s) = self.windows.get_mut(&id) {
                    s.hovered_file = false;
                }
                self.drag_files(id, "drop", &[path.to_string_lossy().into_owned()]);
            }
            _ => return,
        }
        if let Some(w) = self.windows.get(&id) {
            w.window.request_redraw();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        let event = match event {
            UserEvent::Access(e) => e,
            UserEvent::Redraw(id) => {
                if let Some(state) = self.windows.get_mut(&id) {
                    state.window.request_redraw();
                }
                return;
            }
            UserEvent::Wake => return,
            UserEvent::Files => {
                self.styles += 1;
                for state in self.windows.values_mut() {
                    state.session.reload_styles(self.styles);
                    state.want_frame();
                }
                return;
            }
        };
        match event.window_event {
            accesskit_winit::WindowEvent::ActionRequested(req) => self.a11y_action(event.window_id, req),
            accesskit_winit::WindowEvent::InitialTreeRequested => {
                // A platform adapter wants the whole tree now instead of on the next repaint.
                if let Some(state) = self.windows.get_mut(&event.window_id) {
                    state.a11y_cache = None;
                    if let Some(a) = state.a11y.as_mut() {
                        if let Some(update) = rendrix_host::a11y::update(&state.session.app.host.borrow(), &mut state.a11y_cache) {
                            a.update_if_active(|| update);
                        }
                    }
                }
            }
            accesskit_winit::WindowEvent::AccessibilityDeactivated => {}
        }
    }

}

impl Windows {
    /// Route a screen-reader action into the same `Session` entry points real input uses.
    /// Actions the tree does not advertise are ignored.
    fn a11y_action(&mut self, window_id: WindowId, req: accesskit::ActionRequest) {
        use accesskit::{Action, ActionData};
        // Window root carries no actions.
        if req.target_node.0 == 0 {
            return;
        }
        let dom = req.target_node.0.saturating_sub(1) as u32;
        let Some(state) = self.windows.get_mut(&window_id) else { return };
        match req.action {
            Action::Click => {
                let center = state.session.engine.borrow().element_rect(dom).map(|r| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0));
                if let Some((x, y)) = center {
                    state.session.pointer_down(x, y, 0);
                    state.session.pointer_up(x, y, 0);
                }
            }
            Action::Focus => {
                state.session.engine.borrow_mut().doc.focus_modality_keyboard = true;
                state.session.app.set_focus(Some(dom));
            }
            Action::Blur => state.session.app.set_focus(None),
            Action::Increment => state.session.nudge_range(dom, 1.0),
            Action::Decrement => state.session.nudge_range(dom, -1.0),
            Action::SetValue => {
                let is_range = state.session.engine.borrow().doc.is_range_input(dom);
                if is_range {
                    let v = match &req.data {
                        Some(ActionData::NumericValue(v)) => Some(*v),
                        Some(ActionData::Value(v)) => v.trim().parse().ok(),
                        _ => None,
                    };
                    if let Some(v) = v {
                        state.session.adjust_range(dom, v);
                    }
                } else if let Some(ActionData::Value(v)) = req.data {
                    let v = v.to_string();
                    state.session.engine.borrow_mut().doc.set_form_value(dom, &v);
                    state.session.engine.borrow_mut().reset_caret();
                    state.session.app.fire_input(dom, Some(&v));
                }
            }
            Action::ReplaceSelectedText => {
                if let Some(ActionData::Value(v)) = req.data {
                    let v = v.to_string();
                    let (cur, (a, b)) = {
                        let e = state.session.engine.borrow();
                        let cur = e.doc.value(dom);
                        let sel = e.doc.element(dom).map(|el| (el.form.selection_start.min(el.form.selection_end), el.form.selection_start.max(el.form.selection_end))).unwrap_or((cur.len(), cur.len()));
                        (cur, sel)
                    };
                    let mut next = cur;
                    next.replace_range(a.min(next.len())..b.min(next.len()), &v);
                    state.session.engine.borrow_mut().doc.set_form_value(dom, &next);
                    state.session.engine.borrow_mut().reset_caret();
                    state.session.app.fire_input(dom, Some(&v));
                }
            }
            _ => {
                if self.trace {
                    eprintln!("[a11y] unhandled action {:?}", req.action);
                }
            }
        }
        state.window.request_redraw();
    }
}
