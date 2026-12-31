//! C boundary for the native frontend. Call on the window thread. Input strings are borrowed
//! for each call; returned strings remain valid until the next call on the same thread.
use rendrix_host::{Delivery, Drawing, Listener, ShaderSpec, Uniform, Val, VNode};
use rendrix_runtime::shell::{Next, Shell};
use rendrix_runtime::spec::{document, AppSpec, Assets};
use rendrix_runtime::window::WindowShell;
use serde::Deserialize;
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

#[derive(Default)]
struct State { shell: Option<Box<dyn Shell>>, event: CString, result: CString, error: CString }
thread_local! { static STATE: RefCell<State> = RefCell::new(State::default()); }
fn message(s: impl AsRef<str>) -> CString {
    CString::new(s.as_ref().replace('\0', "\\0")).expect("NUL removed")
}
// Caller supplies a valid NUL-terminated string for the duration of the call.
unsafe fn input<'a>(s: *const c_char) -> Result<&'a str, String> {
    if s.is_null() { return Err("null string".into()); }
    CStr::from_ptr(s).to_str().map_err(|_| "string is not UTF-8".to_string())
}
fn call(f: impl FnOnce(&mut State) -> Result<i64, String>) -> i64 {
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else { return -1; };
        state.error = CString::default();
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut state))) {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => { state.error = message(error); -1 }
            Err(_) => { state.error = message("native frontend panicked"); -1 }
        }
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    #[serde(default)] tag: String,
    #[serde(default)] text: String,
    #[serde(default)] key: String,
    #[serde(default)] attrs: Vec<(String, String)>,
    #[serde(default)] on: Vec<On>,
    #[serde(default)] kids: Vec<View>,
    #[serde(default)] html: Option<String>,
    #[serde(default)] shaders: Vec<Shader>,
    #[serde(default)] drawing: Option<Canvas>,
    #[serde(default)] scene: Option<serde_json::Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shader {
    #[serde(default)] preset: String,
    #[serde(default)] code: String,
    #[serde(default)] uniforms: Vec<(String, ShaderValue)>,
    #[serde(default)] textures: Vec<(String, String)>,
    animate: Option<bool>,
    margin: Option<f32>,
    backdrop_blur: Option<f32>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ShaderValue { Number(f32), Numbers(Vec<f32>), Color(String) }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Canvas {
    #[serde(default)] words: Vec<f64>,
    #[serde(default)] strings: Vec<String>,
    #[serde(default)] keep: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct On {
    kind: String,
    handler: u32,
    #[serde(default)] filter: String,
    #[serde(default)] flags: u8,
}
impl View {
    fn into_node(self) -> Result<VNode, String> {
        if self.tag.is_empty() && (!self.attrs.is_empty() || !self.on.is_empty() || !self.kids.is_empty() || self.html.is_some() || !self.shaders.is_empty() || self.drawing.is_some() || self.scene.is_some()) {
            return Err("text nodes cannot have attributes, listeners or children".into());
        }
        if !self.tag.is_empty() && !self.text.is_empty() { return Err("element text must be a child text node".into()); }
        if self.html.is_some() && !self.kids.is_empty() { return Err("a node cannot have both html and children".into()); }
        if self.on.iter().any(|v| v.kind.is_empty() || v.flags & !7 != 0) { return Err("invalid event listener".into()); }
        let mut node = if self.tag.is_empty() { VNode::text(&self.text) } else { VNode::element(&self.tag) };
        node.key = self.key;
        node.attrs = self.attrs;
        node.on = self.on.into_iter().map(|l| Listener { kind: l.kind, handler: l.handler, filter: l.filter, flags: l.flags }).collect();
        node.kids = self.kids.into_iter().map(View::into_node).collect::<Result<_, _>>()?;
        node.html = self.html;
        node.shaders = self.shaders.into_iter().map(|s| ShaderSpec {
            preset: s.preset, code: s.code,
            uniforms: s.uniforms.into_iter().map(|(name, v)| (name, match v {
                ShaderValue::Number(n) => Uniform::Nums(vec![n]),
                ShaderValue::Numbers(n) => Uniform::Nums(n),
                ShaderValue::Color(c) => Uniform::Color(c),
            })).collect(),
            textures: s.textures, animate: s.animate, margin: s.margin, backdrop_blur: s.backdrop_blur,
        }).collect();
        node.drawing = self.drawing.map(|c| Drawing { words: c.words, strings: c.strings, keep: c.keep });
        node.scene = self.scene.map(|s| s.to_string());
        Ok(node)
    }
}
fn event_json(event: Delivery) -> String {
    let d = event.data;
    serde_json::json!({"handler":event.handler,"kind":d.kind,"value":d.value,"checked":d.checked,
        "key":d.key,"code":d.code,"data":d.data,"name":d.name,"target":d.target,
        "x":d.x,"y":d.y,"offset_x":d.offset_x,"offset_y":d.offset_y,"dx":d.dx,"dy":d.dy,
        "width":d.width,"height":d.height,"button":d.button,"buttons":d.buttons,"detail":d.detail,
        "pointer_id":d.pointer_id,"touch":d.touch,"ctrl":d.ctrl,"shift":d.shift,"alt":d.alt,
        "meta":d.meta,"repeat":d.repeat,"time":d.time,"dt":d.dt,"files":d.files,"fields":d.fields}).to_string()
}

fn value_from_json(value: serde_json::Value) -> Result<Val, String> {
    use serde_json::Value as J;
    match value {
        J::Null => Ok(Val::Null),
        J::Bool(v) => Ok(Val::Bool(v)),
        J::Number(v) => v.as_f64().map(Val::Num).ok_or_else(|| "invalid number".into()),
        J::String(v) => Ok(Val::Str(v)),
        J::Array(v) => Ok(Val::List(v.into_iter().map(value_from_json).collect::<Result<_, _>>()?)),
        J::Object(mut v) if v.len() == 1 && v.contains_key("bytes") => {
            let bytes: Vec<u8> = serde_json::from_value(v.remove("bytes").unwrap()).map_err(|e| format!("invalid bytes: {e}"))?;
            Ok(Val::Bytes(bytes))
        }
        J::Object(_) => Err("objects must be encoded as strings, except {bytes:[...]}".into()),
    }
}

fn value_json(value: Val) -> serde_json::Value {
    match value {
        Val::Null => serde_json::Value::Null,
        Val::Bool(v) => v.into(),
        Val::Num(v) => serde_json::json!(v),
        Val::Str(v) => v.into(),
        Val::List(v) => serde_json::Value::Array(v.into_iter().map(value_json).collect()),
        Val::Bytes(v) => serde_json::json!({"bytes":v}),
    }
}
/// Open one window on the calling thread. Returns 0 or -1.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_open(title: *const c_char, css: *const c_char, width: i64, height: i64) -> i64 {
    open(title, css, None, width, height)
}

/// Open with a directory for relative image, font, and other asset paths.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_open_in(title: *const c_char, css: *const c_char, assets: *const c_char, width: i64, height: i64) -> i64 {
    open(title, css, Some(assets), width, height)
}

unsafe fn open(title: *const c_char, css: *const c_char, assets: Option<*const c_char>, width: i64, height: i64) -> i64 {
    call(|state| {
        if state.shell.is_some() { return Err("a frontend is already open on this thread".into()); }
        if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) { return Err("window dimensions must be between 1 and 16384".into()); }
        let title = input(title)?;
        let css = input(css)?;
        let assets = match assets {
            Some(path) => {
                let path = std::fs::canonicalize(input(path)?).map_err(|e| format!("asset directory: {e}"))?;
                if !path.is_dir() { return Err("asset path is not a directory".into()); }
                Assets::from_dir(path)
            }
            None => Assets::default(),
        };
        let spec = AppSpec { name: title.into(), title: title.into(), width: width as u32, height: height as u32, assets,
            html: document(&[], css), ..Default::default() };
        state.shell = Some(match std::env::var_os("KEEL_UI_SCRIPT") {
            Some(path) => Box::new(rendrix_runtime::headless_native::HeadlessShell::open(spec, std::path::Path::new(&path))?),
            None => Box::new(WindowShell::open(spec)?),
        });
        Ok(0)
    })
}

/// Raycast a scene element at a window-space point; read the JSON array with `keel_ui_result`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_pick(selector: *const c_char, x: f64, y: f64) -> i64 {
    call(|state| {
        if !x.is_finite() || !y.is_finite() { return Err("pick coordinates must be finite".into()); }
        let selector = input(selector)?;
        let shell = state.shell.as_mut().ok_or("frontend is not open")?;
        let session = shell.session().ok_or("no window is available")?;
        let node = session.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
        state.result = message(session.app.pick(node, x, y));
        Ok(0)
    })
}

/// Animate CSS declarations on an element. Duration is in milliseconds.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_animate(selector: *const c_char, from: *const c_char, to: *const c_char, duration: f64, easing: *const c_char) -> i64 {
    call(|state| {
        let selector = input(selector)?;
        let from = input(from)?;
        let to = input(to)?;
        let easing = input(easing)?;
        if !duration.is_finite() || !(0.0..=86_400_000.0).contains(&duration) { return Err("animation duration is out of range".into()); }
        let timing = rendrix_css::properties::parse_timing(easing).ok_or_else(|| format!("invalid easing '{easing}'"))?;
        let shell = state.shell.as_mut().ok_or("frontend is not open")?;
        let session = shell.session().ok_or("no window is available")?;
        let node = session.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
        let spec = rendrix_css::AnimationSpec {
            name: "keel".into(), duration: (duration / 1000.0) as f32, delay: 0.0, timing,
            iterations: 1.0, direction: rendrix_css::AnimationDirection::Normal, fill: rendrix_css::FillMode::Forwards,
        };
        session.app.animate(node, "keel", &[(0.0, from.to_string()), (1.0, to.to_string())], spec, 1.0);
        Ok(0)
    })
}
/// Wait for an event (1), request for a view (2), or quit (0). Errors return -1.
#[no_mangle]
pub extern "C" fn keel_ui_next() -> i64 {
    call(|state| {
        let shell = state.shell.as_mut().ok_or("frontend is not open")?;
        match shell.next()? {
            Next::Event(event) => { state.event = message(event_json(event)); Ok(1) }
            Next::Commit => Ok(2),
            Next::Quit => Ok(0),
        }
    })
}
/// Commit a JSON view. Returns 0 on success or -1 if the view is invalid.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_commit(view: *const c_char) -> i64 {
    call(|state| {
        let view: View = serde_json::from_str(input(view)?).map_err(|e| format!("invalid view: {e}"))?;
        let node = view.into_node()?;
        state.shell.as_mut().ok_or("frontend is not open")?.commit(node);
        Ok(0)
    })
}
/// Invoke a host operation with a JSON argument array. The result is read with `keel_ui_result`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_call(op: *const c_char, args: *const c_char) -> i64 {
    call(|state| {
        let op = input(op)?;
        let args: Vec<serde_json::Value> = serde_json::from_str(input(args)?).map_err(|e| format!("invalid arguments: {e}"))?;
        let args = args.into_iter().map(value_from_json).collect::<Result<Vec<_>, _>>()?;
        let shell = state.shell.as_mut().ok_or("frontend is not open")?;
        let session = shell.session().ok_or("no window is available")?;
        let result = session.app.host.borrow_mut().call(op, &args)?;
        state.result = message(value_json(result).to_string());
        Ok(0)
    })
}
/// Result of the last host operation as JSON.
#[no_mangle]
pub extern "C" fn keel_ui_result() -> *const c_char { STATE.with(|s| s.borrow().result.as_ptr()) }
/// Read the frontend's reported errors as a JSON array.
#[no_mangle]
pub extern "C" fn keel_ui_errors() -> i64 {
    call(|state| {
        let shell = state.shell.as_mut().ok_or("frontend is not open")?;
        let session = shell.session().ok_or("no window is available")?;
        let errors = session.app.host.borrow().errors.clone();
        state.result = message(serde_json::json!(errors).to_string());
        Ok(0)
    })
}
/// Read live native and GPU resource statistics as JSON.
#[no_mangle]
pub extern "C" fn keel_ui_stats() -> i64 {
    call(|state| {
        let shell = state.shell.as_mut().ok_or("frontend is not open")?;
        let session = shell.session().ok_or("no window is available")?;
        let stats = session.app.host.borrow().resource_stats_json();
        state.result = message(stats.to_string());
        Ok(0)
    })
}
/// Last delivered event as JSON; valid until the next frontend call on this thread.
#[no_mangle]
pub extern "C" fn keel_ui_event() -> *const c_char { STATE.with(|s| s.borrow().event.as_ptr()) }
/// Error from the last failed call; valid until the next frontend call on this thread.
#[no_mangle]
pub extern "C" fn keel_ui_error() -> *const c_char { STATE.with(|s| s.borrow().error.as_ptr()) }
/// Destroy the frontend on its owning thread.
#[no_mangle]
pub extern "C" fn keel_ui_close() -> i64 { call(|state| { state.shell.take(); Ok(0) }) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_views_and_preserves_listener_data() {
        let view: View = serde_json::from_str(r#"{"tag":"button","attrs":[["id","save"]],"on":[{"kind":"click","handler":17}],"kids":[{"text":"Save"}]}"#).unwrap();
        let node = view.into_node().unwrap();
        assert_eq!(node.tag, "button");
        assert_eq!(node.on[0].handler, 17);
        assert_eq!(node.kids[0].text, "Save");
    }
    #[test]
    fn rejects_invalid_views_and_reports_errors() {
        let view: View = serde_json::from_str(r#"{"text":"bad","kids":[{"text":"child"}]}"#).unwrap();
        assert!(view.into_node().is_err());
        assert_eq!(unsafe { keel_ui_commit(std::ptr::null()) }, -1);
        assert_eq!(unsafe { CStr::from_ptr(keel_ui_error()) }.to_str().unwrap(), "null string");
    }
    #[test]
    fn event_carries_input_and_form_data() {
        let mut data = rendrix_host::EventData::default();
        data.kind = "submit".into();
        data.fields.push(("name".into(), "Ada".into()));
        let value: serde_json::Value = serde_json::from_str(&event_json(Delivery { handler: 5, data })).unwrap();
        assert_eq!(value["handler"], 5);
        assert_eq!(value["fields"][0][1], "Ada");
    }
    #[test]
    fn view_carries_rendering_data() {
        let view: View = serde_json::from_str(r##"{"tag":"canvas","shaders":[{"preset":"liquidGlass","uniforms":[["tint","#abcdef"],["speed",2.0]]}],"drawing":{"words":[1.0,2.0],"strings":["red"]},"scene":{"objects":[]}}"##).unwrap();
        let node = view.into_node().unwrap();
        assert_eq!(node.shaders[0].preset, "liquidGlass");
        assert_eq!(node.shaders[0].uniforms[1].1, Uniform::Nums(vec![2.0]));
        assert_eq!(node.drawing.unwrap().strings, ["red"]);
        assert_eq!(node.scene.unwrap(), r#"{"objects":[]}"#);
    }
    #[test]
    fn operation_values_preserve_bytes_and_lists() {
        let input = serde_json::json!([true, 2.0, "text", {"bytes":[0, 255]}]);
        assert_eq!(value_json(value_from_json(input.clone()).unwrap()), input);
        assert!(value_from_json(serde_json::json!({"bytes":[256]})).is_err());
    }
}
