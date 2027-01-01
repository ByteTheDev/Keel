//! Values a program builds before handing them to the window: view nodes, shaders, drawings and
//! specifications. Keel owns each through a `resource` handle and releases it on drop.
//!
//! Ids are never reused, so releasing a handle that was already consumed does nothing.

use crate::ffi::{number, text, unit};
use rendrix_host::{Drawing, Listener, ShaderSpec, Uniform, VNode};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::os::raw::c_char;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

pub enum Object {
    Node(VNode),
    Shader(ShaderSpec),
    Canvas(Drawing),
    /// A scene, material, geometry, tray menu or dialog description.
    Spec(Map<String, Value>),
}

static NEXT: AtomicI64 = AtomicI64::new(1);
static OBJECTS: Mutex<Option<HashMap<i64, Object>>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut HashMap<i64, Object>) -> T) -> T {
    let mut guard = OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

pub fn insert(object: Object) -> i64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    with(|o| o.insert(id, object));
    id
}

pub fn take(id: i64) -> Result<Object, String> {
    with(|o| o.remove(&id)).ok_or_else(|| "this value was already used or released".to_string())
}

macro_rules! accessor {
    ($name:ident, $take:ident, $variant:ident, $ty:ty, $what:literal) => {
        pub fn $name<T>(id: i64, f: impl FnOnce(&mut $ty) -> T) -> Result<T, String> {
            with(|o| match o.get_mut(&id) {
                Some(Object::$variant(v)) => Ok(f(v)),
                _ => Err(concat!("not a live ", $what).to_string()),
            })
        }
        pub fn $take(id: i64) -> Result<$ty, String> {
            match take(id)? {
                Object::$variant(v) => Ok(v),
                _ => Err(concat!("not a live ", $what).to_string()),
            }
        }
    };
}
accessor!(node, take_node, Node, VNode, "view node");
accessor!(shader, take_shader, Shader, ShaderSpec, "shader");
accessor!(canvas, take_canvas, Canvas, Drawing, "drawing");
accessor!(spec, take_spec, Spec, Map<String, Value>, "description");

/// Release a builder. Stale and zero handles are ignored.
#[no_mangle]
pub extern "C" fn keel_ui_release(id: i64) {
    let dropped = with(|o| o.remove(&id));
    drop(dropped);
}

// ----- view nodes -----

#[no_mangle]
pub unsafe extern "C" fn keel_ui_element(tag: *const c_char) -> i64 {
    number(|| Ok(insert(Object::Node(VNode::element(text(tag)?)))))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_text_node(value: *const c_char) -> i64 {
    number(|| Ok(insert(Object::Node(VNode::text(text(value)?)))))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_node_key(id: i64, key: *const c_char) -> i64 {
    unit(|| {
        let key = text(key)?.to_string();
        node(id, |n| n.key = key)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_node_attr(id: i64, name: *const c_char, value: *const c_char) -> i64 {
    unit(|| {
        let (name, value) = (text(name)?.to_string(), text(value)?.to_string());
        node(id, |n| match n.attrs.iter_mut().find(|a| a.0 == name) {
            Some(a) => a.1 = value,
            None => n.attrs.push((name, value)),
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_node_on(id: i64, kind: *const c_char, filter: *const c_char, flags: i64, handler: i64) -> i64 {
    unit(|| {
        let kind = text(kind)?.to_string();
        let filter = text(filter)?.to_string();
        if kind.is_empty() || !(0..=7).contains(&flags) {
            return Err("invalid event listener".into());
        }
        let handler = u32::try_from(handler).map_err(|_| "handler ids are 0 to 4294967295")?;
        node(id, |n| n.on.push(Listener { kind, filter, flags: flags as u8, handler }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_node_html(id: i64, html: *const c_char) -> i64 {
    unit(|| {
        let html = text(html)?.to_string();
        node(id, |n| n.html = Some(html))
    })
}

/// Move `child` into `id`; the child handle is consumed.
#[no_mangle]
pub extern "C" fn keel_ui_node_child(id: i64, child: i64) -> i64 {
    unit(|| {
        if node(id, |n| n.tag.is_empty())? {
            return Err("text cannot have children".into());
        }
        let child = take_node(child)?;
        node(id, |n| n.kids.push(child))
    })
}

/// Copy the shader onto the node, so one shader value can dress many elements.
#[no_mangle]
pub extern "C" fn keel_ui_node_shader(id: i64, source: i64) -> i64 {
    unit(|| {
        let s = shader(source, |s| s.clone())?;
        node(id, |n| n.shaders.push(s))
    })
}

#[no_mangle]
pub extern "C" fn keel_ui_node_drawing(id: i64, source: i64) -> i64 {
    unit(|| {
        let d = canvas(source, |c| c.clone())?;
        node(id, |n| n.drawing = Some(d))
    })
}

#[no_mangle]
pub extern "C" fn keel_ui_node_scene(id: i64, source: i64) -> i64 {
    unit(|| {
        let s = spec(source, |s| Value::Object(s.clone()).to_string())?;
        node(id, |n| n.scene = Some(s))
    })
}

/// A scene kept as JSON text, for scenes that are data (files, servers).
#[no_mangle]
pub unsafe extern "C" fn keel_ui_node_scene_json(id: i64, json: *const c_char) -> i64 {
    unit(|| {
        let json = text(json)?.to_string();
        node(id, |n| n.scene = Some(json))
    })
}

/// Read back a node being built, for tests. `what`: 0 tag, 1 text (with its descendants'),
/// 2 the attribute called `name`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_node_get(id: i64, what: i64, name: *const c_char) -> *const c_char {
    fn content(n: &VNode, out: &mut String) {
        out.push_str(&n.text);
        n.kids.iter().for_each(|k| content(k, out));
    }
    crate::ffi::string(|| {
        let name = text(name)?;
        node(id, |n| match what {
            0 => n.tag.clone(),
            1 => {
                let mut out = String::new();
                content(n, &mut out);
                out
            }
            _ => n.attrs.iter().find(|a| a.0 == name).map(|a| a.1.clone()).unwrap_or_default(),
        })
    })
}

/// `what`: 0 children, 1 listeners, 2 shaders.
#[no_mangle]
pub extern "C" fn keel_ui_node_count(id: i64, what: i64) -> i64 {
    number(|| {
        node(id, |n| match what {
            0 => n.kids.len(),
            1 => n.on.len(),
            _ => n.shaders.len(),
        } as i64)
    })
}

// ----- shaders -----

#[no_mangle]
pub unsafe extern "C" fn keel_ui_shader(preset: *const c_char, code: *const c_char) -> i64 {
    number(|| Ok(insert(Object::Shader(ShaderSpec { preset: text(preset)?.into(), code: text(code)?.into(), ..Default::default() }))))
}

fn uniform(id: i64, name: String, value: Uniform) -> Result<(), String> {
    shader(id, |s| match s.uniforms.iter_mut().find(|u| u.0 == name) {
        Some(u) => u.1 = value,
        None => s.uniforms.push((name, value)),
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_shader_num(id: i64, name: *const c_char, value: f64) -> i64 {
    unit(|| uniform(id, text(name)?.into(), Uniform::Nums(vec![value as f32])))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_shader_vec(id: i64, name: *const c_char, values: *const f64, len: i64) -> i64 {
    unit(|| {
        let values = slice(values, len)?.iter().map(|v| *v as f32).collect();
        uniform(id, text(name)?.into(), Uniform::Nums(values))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_shader_color(id: i64, name: *const c_char, css: *const c_char) -> i64 {
    unit(|| uniform(id, text(name)?.into(), Uniform::Color(text(css)?.into())))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_shader_texture(id: i64, name: *const c_char, source: *const c_char) -> i64 {
    unit(|| {
        let pair = (text(name)?.to_string(), text(source)?.to_string());
        shader(id, |s| s.textures.push(pair))
    })
}

/// `what`: 0 backdrop blur, 1 margin, 2 animate (non-zero is on).
#[no_mangle]
pub extern "C" fn keel_ui_shader_set(id: i64, what: i64, value: f64) -> i64 {
    unit(|| {
        shader(id, |s| match what {
            0 => s.backdrop_blur = Some(value as f32),
            1 => s.margin = Some(value as f32),
            _ => s.animate = Some(value != 0.0),
        })
    })
}

/// Borrow a numeric array argument.
///
/// # Safety
/// `data` must point to `len` readable values for the duration of the borrow.
pub unsafe fn slice<'a, T>(data: *const T, len: i64) -> Result<&'a [T], String> {
    let len = usize::try_from(len).map_err(|_| "negative length")?;
    if len == 0 {
        Ok(&[])
    } else if data.is_null() {
        Err("null array".into())
    } else {
        Ok(std::slice::from_raw_parts(data, len))
    }
}

// ----- 2D drawing -----

#[no_mangle]
pub extern "C" fn keel_ui_canvas(keep: i64) -> i64 {
    number(|| Ok(insert(Object::Canvas(Drawing { words: Vec::new(), strings: Vec::new(), keep: keep != 0 }))))
}

/// Append one command: its opcode and the first `count` of the arguments.
#[no_mangle]
pub extern "C" fn keel_ui_canvas_op(id: i64, op: i64, count: i64, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> i64 {
    unit(|| {
        canvas(id, |draw| {
            draw.words.push(op as f64);
            draw.words.extend_from_slice(&[a, b, c, d, e, f][..count.clamp(0, 6) as usize]);
        })
    })
}

/// Start a gradient paint for the fill (or stroke); `keel_ui_canvas_stop` gives it colours.
#[no_mangle]
pub extern "C" fn keel_ui_canvas_gradient(id: i64, stroke: bool, radial: bool, x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> i64 {
    unit(|| {
        if [x0, y0, r0, x1, y1, r1].iter().any(|v| !v.is_finite()) || r0 < 0.0 || r1 < 0.0 {
            return Err("a gradient needs finite coordinates and radii of zero or more".into());
        }
        let spec = serde_json::json!({"type": if radial { "radial" } else { "linear" }, "x0": x0, "y0": y0, "r0": r0, "x1": x1, "y1": y1, "r1": r1, "stops": []});
        canvas(id, |draw| {
            draw.words.extend([if stroke { 17.0 } else { 16.0 }, draw.strings.len() as f64]);
            draw.strings.push(spec.to_string());
        })
    })
}

/// Add a colour stop to the gradient started last.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_stop(id: i64, offset: f64, color: *const c_char) -> i64 {
    unit(|| {
        let color = text(color)?;
        if rendrix_gfx::canvas::parse_color(color).is_none() || !offset.is_finite() {
            return Err(format!("'{color}' at {offset} is not a colour stop"));
        }
        let mut added = false;
        canvas(id, |draw| {
            let Some(last) = draw.strings.iter_mut().rev().find(|s| s.ends_with("}") && s.contains("\"stops\":[")) else { return };
            let Ok(mut spec) = serde_json::from_str::<serde_json::Value>(last) else { return };
            if let Some(stops) = spec["stops"].as_array_mut() {
                stops.push(serde_json::json!([offset, color]));
                *last = spec.to_string();
                added = true;
            }
        })?;
        if added { Ok(()) } else { Err("name a gradient before its colour stops".into()) }
    })
}

/// Append a command whose first argument is a string: opcode, string index, then `count` numbers.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_str(id: i64, op: i64, s: *const c_char, count: i64, a: f64, b: f64, c: f64, d: f64) -> i64 {
    unit(|| {
        let s = text(s)?.to_string();
        canvas(id, |draw| {
            draw.words.push(op as f64);
            draw.words.push(draw.strings.len() as f64);
            draw.strings.push(s);
            draw.words.extend_from_slice(&[a, b, c, d][..count.clamp(0, 4) as usize]);
        })
    })
}

/// `drawImage`: the whole source rectangle `s*` into the destination rectangle `d*`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_image(id: i64, src: *const c_char, sx: f64, sy: f64, sw: f64, sh: f64, dx: f64, dy: f64, dw: f64, dh: f64) -> i64 {
    unit(|| {
        let src = text(src)?.to_string();
        canvas(id, |draw| {
            draw.words.extend_from_slice(&[37.0, draw.strings.len() as f64, sx, sy, sw, sh, dx, dy, dw, dh]);
            draw.strings.push(src);
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_words(id: i64, words: *const f64, len: i64) -> i64 {
    unit(|| {
        let words = slice(words, len)?.to_vec();
        canvas(id, |draw| draw.words.extend(words))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_string(id: i64, value: *const c_char) -> i64 {
    unit(|| {
        let value = text(value)?.to_string();
        canvas(id, |draw| draw.strings.push(value))
    })
}

// ----- descriptions -----

#[no_mangle]
pub extern "C" fn keel_ui_spec() -> i64 {
    insert(Object::Spec(Map::new()))
}

/// Set `key` on the object at `path`, or append to the array at `path` when `key` is `[]`.
/// Path segments are separated by `.`; missing ones are created.
fn put(root: &mut Map<String, Value>, path: &str, key: &str, value: Value) -> Result<(), String> {
    let mut at = root;
    let mut segments = path.split('.').filter(|s| !s.is_empty()).peekable();
    while let Some(segment) = segments.next() {
        if key == "[]" && segments.peek().is_none() {
            let list = at.entry(segment).or_insert_with(|| Value::Array(Vec::new()));
            list.as_array_mut().ok_or("not a list")?.push(value);
            return Ok(());
        }
        at = at.entry(segment).or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("not an object")?;
    }
    at.insert(key.to_string(), value);
    Ok(())
}

fn number_value(v: f64) -> Result<Value, String> {
    // Whole numbers stay integers: counts such as `mapSize` are read as integers.
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        return Ok(Value::from(v as i64));
    }
    serde_json::Number::from_f64(v).map(Value::Number).ok_or_else(|| "numbers must be finite".into())
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_spec_num(id: i64, path: *const c_char, key: *const c_char, v: f64) -> i64 {
    unit(|| {
        let (path, key, v) = (text(path)?, text(key)?, number_value(v)?);
        spec(id, |s| put(s, path, key, v))?
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_spec_bool(id: i64, path: *const c_char, key: *const c_char, v: bool) -> i64 {
    unit(|| {
        let (path, key) = (text(path)?, text(key)?);
        spec(id, |s| put(s, path, key, Value::Bool(v)))?
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_spec_str(id: i64, path: *const c_char, key: *const c_char, v: *const c_char) -> i64 {
    unit(|| {
        let (path, key, v) = (text(path)?, text(key)?, text(v)?);
        spec(id, |s| put(s, path, key, Value::from(v)))?
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_spec_vec(id: i64, path: *const c_char, key: *const c_char, v: *const f64, len: i64) -> i64 {
    unit(|| {
        let (path, key) = (text(path)?, text(key)?);
        let v = slice(v, len)?.iter().map(|v| number_value(*v)).collect::<Result<Vec<_>, _>>()?;
        spec(id, |s| put(s, path, key, Value::Array(v)))?
    })
}

/// Append `child` to the list `key` of the last object in the list `path`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_spec_last(id: i64, path: *const c_char, key: *const c_char, child: i64) -> i64 {
    unit(|| {
        let (path, key) = (text(path)?, text(key)?);
        let child = spec(child, |s| s.clone())?;
        spec(id, |s| {
            let last = s.get_mut(path).and_then(Value::as_array_mut).and_then(|l| l.last_mut()).and_then(Value::as_object_mut);
            put(last.ok_or_else(|| format!("'{path}' is empty"))?, key, "[]", Value::Object(child))
        })?
    })
}

/// Copy the description `child` into `id` (see [`keel_ui_spec_num`] for `path` and `key`).
#[no_mangle]
pub unsafe extern "C" fn keel_ui_spec_child(id: i64, path: *const c_char, key: *const c_char, child: i64) -> i64 {
    unit(|| {
        let (path, key) = (text(path)?, text(key)?);
        let child = spec(child, |s| s.clone())?;
        spec(id, |s| put(s, path, key, Value::Object(child)))?
    })
}
