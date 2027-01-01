//! What the rest of the engine and an application's operations share: the engine itself, canvases,
//! GPU resources, media, desktop services and window commands.

use crate::desktop::{find_menu_item, Accelerator, DesktopBackend, DesktopEvent, HeadlessDesktop, NotificationEventKind, NotificationPermission, NotificationRequest, TrayMenuItem, TraySpec};
use crate::events::{Signal, Signals};
use crate::media::{MediaClock, MediaOutput, MediaRegistry};
use crate::val::Val;
use rendrix_core::Engine;
use rendrix_dom::NodeId;
use std::cell::RefCell;
use std::collections::{VecDeque, BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

/// Menus nest at most this deep.
const MAX_MENU_DEPTH: usize = 4;

fn parse_tray_menu(value: &serde_json::Value, seen: &mut BTreeSet<String>, depth: usize) -> Result<Vec<TrayMenuItem>, String> {
    let Some(items) = value.as_array() else { return Ok(Vec::new()) };
    if depth >= MAX_MENU_DEPTH {
        return Err(format!("tray menus nest at most {MAX_MENU_DEPTH} levels"));
    }
    let mut out = Vec::with_capacity(items.len());
    for i in items {
        let kind = i["type"].as_str();
        let submenu = parse_tray_menu(&i["submenu"], seen, depth + 1)?;
        let item = TrayMenuItem {
            id: i["id"].as_str().unwrap_or("").to_string(),
            label: i["label"].as_str().unwrap_or("").to_string(),
            enabled: i["enabled"].as_bool().unwrap_or(true),
            separator: kind == Some("separator"),
            checked: (kind == Some("checkbox") && submenu.is_empty()).then(|| i["checked"].as_bool().unwrap_or(false)),
            submenu,
        };
        // Items that can be chosen are told apart by id; a submenu's parent needs none.
        if !item.separator && (item.submenu.is_empty() || !item.id.is_empty()) && (item.id.is_empty() || !seen.insert(item.id.clone())) {
            return Err("every tray menu item needs a unique, non-empty id".to_string());
        }
        out.push(item);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub enum WindowCommand {
    SetTitle(String),
    Close,
    Resize(f32, f32),
    Quit,
    SetMinSize(f32, f32),
    SetMaxSize(f32, f32),
    SetPosition(f32, f32),
    SetAlwaysOnTop(bool),
    SetDecorations(bool),
    SetResizable(bool),
    SetClickThrough(bool),
    SetTransparent(bool),
    SetFullscreen(bool),
    Minimize,
    Maximize,
    Unmaximize,
    Focus,
    Center,
    SetTaskbarProgress(String, f32),
    SetBadge(String),
}

pub trait Clipboard {
    fn get(&mut self) -> String;
    fn set(&mut self, text: &str);
}

/// A clipboard of this process only (headless runs and tests).
#[derive(Default)]
pub struct MemoryClipboard(pub String);
impl Clipboard for MemoryClipboard {
    fn get(&mut self) -> String {
        self.0.clone()
    }
    fn set(&mut self, text: &str) {
        self.0 = text.to_string();
    }
}

/// One gamepad in the W3C "standard" layout: 17 buttons (value 0..1) and 4 axes (-1..1).
#[derive(Debug, Clone, PartialEq)]
pub struct GamepadState {
    pub id: String,
    pub buttons: Vec<f32>,
    pub axes: Vec<f32>,
}

/// A file dialog to show.
#[derive(Debug, Clone, Default)]
pub struct DialogOptions {
    pub save: bool,
    pub directory: bool,
    pub multiple: bool,
    pub title: String,
    pub file_name: String,
    /// (label, extensions without dots)
    pub filters: Vec<(String, Vec<String>)>,
}

const MAX_CONSOLE_ENTRIES: usize = 2000;

pub struct Host {
    pub(crate) paths: RefCell<rendrix_gfx::canvas::PathStore>,
    pub gpu: RefCell<crate::webgpu::Gpu>,
    pub shaders: crate::shaders::Shaders,
    pub engine: Rc<RefCell<Engine>>,
    start: Instant,
    pub app_name: String,
    pub clipboard: Box<dyn Clipboard>,
    /// Requests for the window driver, in order.
    pub window_commands: Vec<WindowCommand>,
    /// Size, position and state of the window as JSON, written by the driver.
    pub window_state_json: String,
    pub gamepads: Vec<Option<GamepadState>>,
    /// Touch points the device supports (0 without a touch screen).
    pub max_touch_points: u32,
    /// Finished asynchronous GPU operations by token: whether they succeeded.
    pub gpu_completions: BTreeMap<u32, bool>,
    /// Work finished on other threads, and messages they post.
    pub signals: Arc<Signals>,
    /// Problems worth showing the developer, newest last.
    pub errors: Vec<String>,
    /// What the developer tools show: everything logged, newest last, bounded.
    pub console: VecDeque<(String, String)>,
    /// Entries ever logged, so a reader can tell which ones it has not seen.
    pub console_seq: u64,
    /// File dialogs asked for and not shown yet.
    dialogs: Vec<(String, DialogOptions)>,
    dialog_mock: Option<Option<Vec<String>>>,
    desktop: Option<Box<dyn DesktopBackend>>,
    /// The default in-memory backend. Tests read what was requested and inject user actions here.
    pub headless_desktop: HeadlessDesktop,
    live_notifications: BTreeSet<u32>,
    permission_pending: bool,
    shortcuts: BTreeMap<String, Accelerator>,
    tray: Option<TraySpec>,
    pub prefs_reduced_motion: bool,
    pub prefs_contrast_more: bool,
    pub media: MediaRegistry,
}

impl Host {
    pub fn new(engine: Rc<RefCell<Engine>>, app_name: &str, clipboard: Box<dyn Clipboard>) -> Host {
        let reduced_motion = detect_reduced_motion();
        {
            let mut e = engine.borrow_mut();
            e.set_reduced_transparency(detect_reduced_transparency());
            e.set_reduced_motion(reduced_motion);
        }
        Host {
            paths: RefCell::default(),
            gpu: RefCell::default(),
            shaders: Default::default(),
            engine,
            start: Instant::now(),
            app_name: app_name.to_string(),
            clipboard,
            window_commands: Vec::new(),
            window_state_json: "{}".to_string(),
            gamepads: Vec::new(),
            max_touch_points: 0,
            gpu_completions: BTreeMap::new(),
            signals: Arc::default(),
            errors: Vec::new(),
            console: VecDeque::new(),
            console_seq: 0,
            dialogs: Vec::new(),
            dialog_mock: None,
            desktop: None,
            headless_desktop: HeadlessDesktop::default(),
            live_notifications: BTreeSet::new(),
            permission_pending: false,
            shortcuts: BTreeMap::new(),
            tray: None,
            prefs_reduced_motion: reduced_motion,
            prefs_contrast_more: detect_contrast_more(),
            media: MediaRegistry::new(),
        }
    }

    /// Record a problem for the developer and print it once.
    pub fn error(&mut self, message: String) {
        if self.errors.last() != Some(&message) {
            eprintln!("ui: {message}");
        }
        self.record("error", message.clone());
        self.errors.push(message);
        if self.errors.len() > 500 {
            self.errors.drain(..250);
        }
    }

    /// Log for the developer: printed to standard error and kept for the developer tools.
    /// `level` is `log`, `info`, `debug`, `warn` or `error`; `error` also counts as a problem.
    pub fn log(&mut self, level: &str, message: String) {
        if level == "error" {
            return self.error(message);
        }
        eprintln!("ui {level}: {message}");
        self.record(level, message);
    }

    fn record(&mut self, level: &str, message: String) {
        if self.console.len() == MAX_CONSOLE_ENTRIES {
            self.console.pop_front();
        }
        self.console.push_back((level.to_string(), message));
        self.console_seq += 1;
    }

    /// A media element that just got a `src` (or entered the document) starts loading.
    pub fn autoload_media(&mut self, node: NodeId) {
        let engine = self.engine.clone();
        let src = {
            let e = engine.borrow();
            if !e.doc.is_connected(node) || !matches!(e.doc.tag(node), Some("audio" | "video")) {
                return;
            }
            e.doc.get_attr(node, "src").map(str::to_string)
        };
        let Some(src) = src else { return };
        if self.media.src_of(node) != Some(src.as_str()) {
            self.media.set_src(node, &src, &engine);
        }
    }

    fn notification_permission(&self) -> NotificationPermission {
        self.desktop.as_ref().map_or_else(|| self.headless_desktop.permission(), |d| d.permission())
    }

    /// Show a notification. When the system has not been asked yet it is asked now, and the call
    /// reports that the answer is still to come.
    pub fn show_notification(&mut self, id: u32, opts: &serde_json::Value) -> Result<(), String> {
        match self.notification_permission() {
            NotificationPermission::Granted => {}
            NotificationPermission::Default => {
                if !self.permission_pending {
                    self.permission_pending = true;
                    self.desktop().request_permission();
                }
                return Err("the system is asking whether this app may show notifications".to_string());
            }
            _ => return Err("the system does not allow this app to show notifications".to_string()),
        }
        let text = |k: &str| opts[k].as_str().unwrap_or("").to_string();
        let request = NotificationRequest {
            id,
            app_name: self.app_name.clone(),
            title: text("title"),
            body: text("body"),
            tag: text("tag"),
            silent: opts["silent"].as_bool().unwrap_or(false),
            icon: self.icon_bytes(&text("icon")),
        };
        self.desktop().notify(&request)?;
        self.live_notifications.insert(id);
        Ok(())
    }

    /// Register a system-wide shortcut; registering one twice is fine.
    pub fn register_shortcut(&mut self, text: &str) -> Result<String, String> {
        let accelerator = Accelerator::parse(text)?;
        let name = accelerator.canonical();
        if !self.shortcuts.contains_key(&name) {
            self.desktop().register_shortcut(&accelerator)?;
            self.shortcuts.insert(name.clone(), accelerator);
        }
        Ok(name)
    }

    /// Ask for a file dialog. The chosen paths arrive as the signal `name`.
    pub fn open_dialog(&mut self, name: &str, opts: DialogOptions) {
        let answer = |paths: Option<Vec<String>>| Signal { name: name.to_string(), data: paths.as_ref().and_then(|p| p.first().cloned()).unwrap_or_default(), files: paths.unwrap_or_default() };
        if let Some(mock) = self.dialog_mock.clone() {
            self.signals.post(answer(mock));
            return;
        }
        self.dialogs.push((name.to_string(), opts));
    }

    /// Show the dialogs that were asked for, without waiting for answers. macOS wants this done
    /// on the main thread while its event loop runs.
    pub fn show_dialogs(&mut self) {
        for (name, opts) in std::mem::take(&mut self.dialogs) {
            self.show_dialog(name, opts);
        }
    }

    pub fn dialogs_waiting(&self) -> bool {
        !self.dialogs.is_empty()
    }

    fn show_dialog(&mut self, name: String, opts: DialogOptions) {
        let signals = self.signals.clone();
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        {
            let show = move || {
                let mut dlg = rfd::AsyncFileDialog::new();
                if !opts.title.is_empty() {
                    dlg = dlg.set_title(&opts.title);
                }
                if !opts.file_name.is_empty() {
                    dlg = dlg.set_file_name(&opts.file_name);
                }
                for (label, extensions) in &opts.filters {
                    dlg = dlg.add_filter(label, extensions);
                }
                let path = |f: rfd::FileHandle| f.path().to_string_lossy().into_owned();
                let one = move |f: Option<rfd::FileHandle>| f.map(|f| vec![path(f)]).unwrap_or_default();
                let work: std::pin::Pin<Box<dyn std::future::Future<Output = Vec<String>> + Send>> = if opts.save {
                    let f = dlg.save_file();
                    Box::pin(async move { one(f.await) })
                } else if opts.directory {
                    let f = dlg.pick_folder();
                    Box::pin(async move { one(f.await) })
                } else if opts.multiple {
                    let f = dlg.pick_files();
                    Box::pin(async move { f.await.unwrap_or_default().into_iter().map(path).collect() })
                } else {
                    let f = dlg.pick_file();
                    Box::pin(async move { one(f.await) })
                };
                work
            };
            // The dialog is created here, on the UI thread, as macOS requires; only the wait for
            // the answer happens elsewhere.
            let work = show();
            std::thread::spawn(move || {
                let files = pollster::block_on(work);
                signals.post(Signal { name, data: files.first().cloned().unwrap_or_default(), files });
            });
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = opts;
            self.error("file dialogs are not available on this platform".to_string());
            signals.post(Signal { name, ..Default::default() });
        }
    }

    /// Run one operation of the canvas, 3D, GPU or desktop families by name.
    pub fn call(&mut self, op: &str, a: &[Val]) -> Result<Val, String> {
        let text = |i: usize| a.get(i).and_then(|v| v.as_str()).unwrap_or("");
        let num = |i: usize| a.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0);
        if op.starts_with("canvas_") {
            return crate::canvas_ops::run(self, op, a);
        }
        if op.starts_with("scene3d_") {
            return crate::scene3d::run(self, op, a);
        }
        if op.starts_with("gpu_") {
            return crate::webgpu::gpu_op(self, op, a);
        }
        let on = a.first().is_some_and(|v| v.as_bool());
        let wh = (num(0) as f32, num(1) as f32);
        let command = match op {
            "window_title" => WindowCommand::SetTitle(text(0).to_string()),
            "window_close" => WindowCommand::Close,
            "window_resize" => WindowCommand::Resize(wh.0, wh.1),
            "window_min_size" => WindowCommand::SetMinSize(wh.0, wh.1),
            "window_max_size" => WindowCommand::SetMaxSize(wh.0, wh.1),
            "window_position" => WindowCommand::SetPosition(wh.0, wh.1),
            "window_always_on_top" => WindowCommand::SetAlwaysOnTop(on),
            "window_decorations" => WindowCommand::SetDecorations(on),
            "window_resizable" => WindowCommand::SetResizable(on),
            "window_click_through" => WindowCommand::SetClickThrough(on),
            "window_fullscreen" => WindowCommand::SetFullscreen(on),
            "window_minimize" => WindowCommand::Minimize,
            "window_maximize" => WindowCommand::Maximize,
            "window_unmaximize" => WindowCommand::Unmaximize,
            "window_focus" => WindowCommand::Focus,
            "window_center" => WindowCommand::Center,
            "window_progress" => WindowCommand::SetTaskbarProgress(text(0).to_string(), num(1) as f32),
            "window_badge" => WindowCommand::SetBadge(text(0).to_string()),
            "window_state" => return Ok(Val::Str(self.window_state_json.clone())),
            "clipboard_read" => return Ok(Val::Str(self.clipboard.get())),
            "clipboard_write" => {
                self.clipboard.set(text(0));
                return Ok(Val::Null);
            }
            "notification_show" => {
                let opts = serde_json::from_str(text(1)).map_err(|e| e.to_string())?;
                self.show_notification(num(0) as u32, &opts)?;
                return Ok(Val::Null);
            }
            "notification_close" => {
                self.close_notification(num(0) as u32);
                return Ok(Val::Null);
            }
            "shortcut_register" => return Ok(Val::Str(self.register_shortcut(text(0))?)),
            "shortcut_unregister" => {
                let name = Accelerator::parse(text(0))?.canonical();
                self.unregister_shortcut(&name);
                return Ok(Val::Str(name));
            }
            "tray_set" => {
                self.set_tray(text(0))?;
                return Ok(Val::Null);
            }
            "tray_remove" => {
                self.remove_tray();
                return Ok(Val::Null);
            }
            "open_url" => {
                self.open_external(text(0))?;
                return Ok(Val::Null);
            }
            _ => return Err(format!("unknown operation '{op}'")),
        };
        self.window_commands.push(command);
        Ok(Val::Null)
    }

    /// Live native resources, for the inspector and leak tests.
    pub fn resource_stats_json(&self) -> serde_json::Value {
        serde_json::json!({
            "notifications": self.live_notifications.len(),
            "shortcuts": self.shortcuts.len(),
            "tray": self.tray.is_some(),
            "gpu": crate::webgpu::stats_json(&self.gpu.borrow(), &self.engine.borrow()),
        })
    }

    /// Test seam for file dialogs: `Some(paths)` resolves with those paths, `None` cancels.
    /// `clear` restores real OS dialogs.
    pub fn set_dialog_mock(&mut self, result: Option<Option<Vec<String>>>) {
        self.dialog_mock = result;
    }

    /// Install the OS backend (native window driver only).
    pub fn set_desktop_backend(&mut self, backend: Box<dyn DesktopBackend>) {
        self.desktop = Some(backend);
    }

    fn desktop(&mut self) -> &mut dyn DesktopBackend {
        match self.desktop.as_mut() {
            Some(b) => b.as_mut(),
            None => &mut self.headless_desktop,
        }
    }

    /// An OS backend is installed and something can still call back, so the loop must poll it.
    pub fn desktop_needs_poll(&self) -> bool {
        self.desktop.as_ref().is_some_and(|d| d.needs_polling()) && (!self.shortcuts.is_empty() || self.tray.is_some() || !self.live_notifications.is_empty() || self.permission_pending)
    }

    pub fn desktop_events_queued(&self) -> bool {
        self.desktop.is_none() && self.headless_desktop.has_events()
    }

    /// Events to deliver, filtered to registrations that are still live.
    pub fn take_desktop_events(&mut self) -> Vec<DesktopEvent> {
        let mut events = self.desktop().poll();
        let reports_dismissal = self.desktop().reports_dismissal();
        events.retain(|e| match e {
            DesktopEvent::Notification { id, kind } => match kind {
                NotificationEventKind::Close | NotificationEventKind::Error => self.live_notifications.remove(id),
                NotificationEventKind::Show if !reports_dismissal => self.live_notifications.remove(id),
                _ => self.live_notifications.contains(id),
            },
            DesktopEvent::Shortcut(name) => self.shortcuts.contains_key(name),
            DesktopEvent::TrayClick => self.tray.is_some(),
            DesktopEvent::TraySelect(id) => match self.tray.as_mut().and_then(|t| find_menu_item(&mut t.menu, id)) {
                Some(item) => {
                    // The backends flip a checkable item themselves; mirror it here.
                    item.checked = item.checked.map(|c| !c);
                    true
                }
                None => false,
            },
            DesktopEvent::PermissionChanged => std::mem::take(&mut self.permission_pending),
        });
        events
    }

    /// The checked state of a tray menu item, for checkable items.
    pub(crate) fn tray_item_checked(&mut self, id: &str) -> Option<bool> {
        self.tray.as_mut().and_then(|t| find_menu_item(&mut t.menu, id)).and_then(|i| i.checked)
    }

    /// Bytes behind an `icon` option: a `data:` URL or one of the app's assets.
    fn icon_bytes(&self, url: &str) -> Option<Vec<u8>> {
        if url.is_empty() {
            return None;
        }
        if let Some(data) = url.strip_prefix("data:") {
            let (meta, body) = data.split_once(',')?;
            return meta.ends_with(";base64").then(|| base64_decode(body)).flatten();
        }
        let path = url.strip_prefix("app://").unwrap_or(url).trim_start_matches("./").trim_start_matches('/');
        self.engine.borrow().read_asset(path)
    }

    fn set_tray(&mut self, spec_json: &str) -> Result<(), String> {
        let o: serde_json::Value = serde_json::from_str(spec_json).map_err(|e| e.to_string())?;
        let icon_url = o["icon"].as_str().unwrap_or("");
        let icon = self.icon_bytes(icon_url);
        if !icon_url.is_empty() && icon.is_none() {
            return Err(format!("tray icon '{icon_url}' is not one of the app's assets or base64 data URL"));
        }
        let menu = parse_tray_menu(&o["menu"], &mut BTreeSet::new(), 0)?;
        let spec = TraySpec { tooltip: o["tooltip"].as_str().unwrap_or("").to_string(), icon, menu };
        self.desktop().set_tray(&spec)?;
        self.tray = Some(spec);
        Ok(())
    }

    fn remove_tray(&mut self) {
        if self.tray.take().is_some() {
            self.desktop().remove_tray();
        }
    }

    fn close_notification(&mut self, id: u32) {
        if self.live_notifications.remove(&id) {
            self.desktop().close_notification(id);
        }
    }

    fn unregister_shortcut(&mut self, name: &str) {
        if let Some(a) = self.shortcuts.remove(name) {
            self.desktop().unregister_shortcut(&a);
        }
    }

    pub fn now_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    /// Where played `<audio>`/`<video>` sends sound. Silently in memory unless a windowed shell
    /// asks for the OS output device; no test or headless run ever opens one.
    pub fn set_media_output(&mut self, output: MediaOutput) {
        self.media.set_output(output);
    }

    pub fn media_output(&self) -> MediaOutput {
        self.media.output()
    }

    /// Use a clock that only [`Host::media_advance`] moves (tests).
    pub fn set_media_clock(&mut self, clock: MediaClock) {
        self.media.set_clock(clock);
    }

    /// Advance every hardware-free sink by `ms` of media time, as a device would.
    pub fn media_advance(&mut self, ms: f64) {
        self.media.advance(ms);
    }

    /// Pump media once per frame and hand back the events to dispatch, in order.
    pub fn media_pump(&mut self) -> Vec<(NodeId, &'static str)> {
        let engine = self.engine.clone();
        self.media.pump(&engine);
        self.media.take_events()
    }

    fn open_external(&mut self, url: &str) -> Result<(), String> {
        validate_external_url(url)?;
        #[cfg(target_os = "windows")]
        {
            // Call ShellExecuteW directly rather than `cmd /C start` so shell metacharacters
            // (`&`, `|`, `^`, `%VAR%`, `"`) in URLs can never execute commands.
            #[link(name = "shell32")]
            extern "system" {
                fn ShellExecuteW(
                    hwnd: *mut core::ffi::c_void,
                    lp_operation: *const u16,
                    lp_file: *const u16,
                    lp_parameters: *const u16,
                    lp_directory: *const u16,
                    n_show_cmd: i32,
                ) -> isize;
            }
            let op: Vec<u16> = "open\0".encode_utf16().collect();
            let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
            const SW_SHOWNORMAL: i32 = 1;
            let ret = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    op.as_ptr(),
                    target.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
            if ret <= 32 {
                return Err(format!("could not open URL (ShellExecuteW error {ret})"));
            }
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            #[cfg(target_os = "macos")]
            let mut cmd = { let mut c = std::process::Command::new("open"); c.arg(url); c };
            #[cfg(not(target_os = "macos"))]
            let mut cmd = { let mut c = std::process::Command::new("xdg-open"); c.arg(url); c };
            cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map(|_| ()).map_err(|e| format!("could not open URL: {e}"))
        }
    }
}

pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Validate a URL to open outside the application.
fn validate_external_url(url: &str) -> Result<(), String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("open_url URL must not contain control characters or whitespace".to_string());
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        if url_host(url).is_none() {
            return Err("open_url URL must include a host".to_string());
        }
        return Ok(());
    }
    if let Some(rest) = lower.strip_prefix("mailto:") {
        if rest.is_empty() {
            return Err("open_url mailto: URL must include a recipient".to_string());
        }
        return Ok(());
    }
    Err("open_url only supports http(s) and mailto URLs".to_string())
}

/// Lower-cased `host` (no port) of an `http(s)` URL, .
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = match host.strip_prefix('[').and_then(|h| h.split_once(']')) {
        Some((h, _)) => h.to_string(),
        None => host.split(':').next().unwrap_or("").to_string(),
    };
    if host.is_empty() { None } else { Some(host.to_ascii_lowercase()) }
}

/// The "reduce motion" preference, from `KEEL_UI_REDUCED_MOTION=1`.
fn detect_reduced_motion() -> bool {
    std::env::var_os("KEEL_UI_REDUCED_MOTION").is_some_and(|v| v == "1" || v == "true")
}

/// Like [`detect_reduced_motion`], from `KEEL_UI_REDUCED_TRANSPARENCY=1`.
fn detect_reduced_transparency() -> bool {
    std::env::var_os("KEEL_UI_REDUCED_TRANSPARENCY").is_some_and(|v| v == "1" || v == "true")
}

fn detect_contrast_more() -> bool {
    std::env::var_os("KEEL_UI_CONTRAST_MORE").is_some_and(|v| v == "1" || v == "true")
}
