//! Window, desktop, animation, picking, 3D and diagnostic operations.

use crate::ffi::{float, number, string, text, unit};
use crate::{host_call, objects, session};
use rendrix_host::Val;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::os::raw::c_char;

/// Window operations without a text argument, in the order of `frontend.kl`.
const WINDOW: [&str; 17] = [
    "window_close", "window_resize", "window_min_size", "window_max_size", "window_position", "window_always_on_top",
    "window_decorations", "window_resizable", "window_click_through", "window_fullscreen", "window_minimize",
    "window_maximize", "window_unmaximize", "window_focus", "window_center", "window_title", "window_badge",
];

#[no_mangle]
pub extern "C" fn keel_ui_window(op: i64, a: f64, b: f64) -> i64 {
    unit(|| {
        let name = usize::try_from(op).ok().and_then(|i| WINDOW.get(i)).ok_or("unknown window operation")?;
        // Switches take a boolean; sizes and positions take numbers.
        let args = if (5..=9).contains(&op) { vec![Val::Bool(a != 0.0)] } else { vec![Val::Num(a), Val::Num(b)] };
        host_call(name, &args).map(drop)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_title(title: *const c_char) -> i64 {
    unit(|| host_call("window_title", &[Val::Str(text(title)?.into())]).map(drop))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_badge(badge: *const c_char) -> i64 {
    unit(|| host_call("window_badge", &[Val::Str(text(badge)?.into())]).map(drop))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_progress(mode: *const c_char, value: f64) -> i64 {
    unit(|| host_call("window_progress", &[Val::Str(text(mode)?.into()), Val::Num(value)]).map(drop))
}

/// A number from the window state the driver reports (`width`, `height`, `x`, `y`, `scale`,
/// `maximized`, `minimized`, `fullscreen`). Zero when unknown, as in headless runs.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_window_state(key: *const c_char) -> f64 {
    float(|| {
        let key = text(key)?;
        session(|s| {
            let state: Value = serde_json::from_str(&s.app.host.borrow().window_state_json).unwrap_or(Value::Null);
            Ok(state[key].as_f64().or_else(|| state[key].as_bool().map(|b| b as u8 as f64)).unwrap_or(0.0))
        })
    })
}

/// The monitor list as of the last frame; empty in headless runs.
fn monitors() -> Result<Vec<Value>, String> {
    session(|s| {
        let state: Value = serde_json::from_str(&s.app.host.borrow().window_state_json).unwrap_or(Value::Null);
        Ok(state["monitors"].as_array().cloned().unwrap_or_default())
    })
}

#[no_mangle]
pub extern "C" fn keel_ui_monitor_count() -> i64 {
    number(|| Ok(monitors()?.len() as i64))
}

/// `key` is one of `width`, `height`, `x`, `y`, `scale`, `refresh` or `primary`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_monitor_value(index: i64, key: *const c_char) -> f64 {
    float(|| {
        let key = text(key)?;
        let all = monitors()?;
        let value = &all.get(index as usize).ok_or("no such monitor")?[key];
        Ok(value.as_f64().or_else(|| value.as_bool().map(|b| b as u8 as f64)).unwrap_or(0.0))
    })
}

#[no_mangle]
pub extern "C" fn keel_ui_monitor_name(index: i64) -> *const c_char {
    string(|| Ok(monitors()?.get(index as usize).and_then(|m| m["name"].as_str().map(str::to_string)).unwrap_or_default()))
}

#[no_mangle]
pub extern "C" fn keel_ui_clipboard_read() -> *const c_char {
    string(|| Ok(host_call("clipboard_read", &[])?.as_str().unwrap_or_default().to_string()))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_clipboard_write(value: *const c_char) -> i64 {
    unit(|| host_call("clipboard_write", &[Val::Str(text(value)?.into())]).map(drop))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_open_url(url: *const c_char) -> i64 {
    unit(|| host_call("open_url", &[Val::Str(text(url)?.into())]).map(drop))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_notify(id: i64, title: *const c_char, body: *const c_char, tag: *const c_char, icon: *const c_char, silent: bool) -> i64 {
    unit(|| {
        let id = u32::try_from(id).map_err(|_| "notification ids are 0 to 4294967295")?;
        let options = json!({"title": text(title)?, "body": text(body)?, "tag": text(tag)?, "icon": text(icon)?, "silent": silent});
        session(|s| s.app.host.borrow_mut().show_notification(id, &options))
    })
}

#[no_mangle]
pub extern "C" fn keel_ui_notify_close(id: i64) -> i64 {
    unit(|| host_call("notification_close", &[Val::Num(id as f64)]).map(drop))
}

/// Register a global shortcut and return its canonical name, which `shortcut` events carry.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_shortcut(accelerator: *const c_char) -> *const c_char {
    string(|| {
        let accelerator = text(accelerator)?;
        session(|s| s.app.host.borrow_mut().register_shortcut(accelerator))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_shortcut_remove(accelerator: *const c_char) -> i64 {
    unit(|| host_call("shortcut_unregister", &[Val::Str(text(accelerator)?.into())]).map(drop))
}

#[no_mangle]
pub extern "C" fn keel_ui_tray_set(menu: i64) -> i64 {
    unit(|| {
        let spec = objects::spec(menu, |s| Value::Object(s.clone()).to_string())?;
        host_call("tray_set", &[Val::Str(spec)]).map(drop)
    })
}

#[no_mangle]
pub extern "C" fn keel_ui_tray_remove() -> i64 {
    unit(|| host_call("tray_remove", &[]).map(drop))
}

/// Show a file dialog described by `spec`. The answer arrives as a `signal` event called `name`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_dialog(name: *const c_char, spec: i64) -> i64 {
    unit(|| {
        let name = text(name)?;
        let spec = objects::spec(spec, |s| Value::Object(s.clone()))?;
        let field = |k: &str| spec.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let flag = |k: &str| spec.get(k).and_then(Value::as_bool).unwrap_or(false);
        let filters = spec.get("filters").and_then(Value::as_array).map(|list| {
            list.iter()
                .map(|f| (f["name"].as_str().unwrap_or_default().to_string(), f["extensions"].as_str().unwrap_or_default().split(',').map(|e| e.trim().trim_start_matches('.').to_string()).filter(|e| !e.is_empty()).collect()))
                .collect()
        });
        let options = rendrix_host::DialogOptions { save: flag("save"), directory: flag("directory"), multiple: flag("multiple"), title: field("title"), file_name: field("fileName"), filters: filters.unwrap_or_default() };
        session(|s| {
            s.app.host.borrow_mut().open_dialog(name, options);
            Ok(())
        })
    })
}

/// Run a `canvas_*` operation on the element matching `selector`.
fn canvas(selector: &str, op: &str, mut args: Vec<Val>) -> Result<Val, String> {
    session(|s| {
        let node = s.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
        args.insert(0, Val::Num(node as f64));
        s.app.host.borrow_mut().call(op, &args)
    })
}

/// Straight RGBA pixels of a rectangle of a 2D canvas, four bytes each, into `out`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_read(selector: *const c_char, x: i64, y: i64, w: i64, h: i64, out: *mut u8, len: i64) -> i64 {
    unit(|| {
        let args = [x, y, w, h].map(|v| Val::Num(v as f64)).to_vec();
        let Val::Bytes(pixels) = canvas(text(selector)?, "canvas_get_data", args)? else { return Err("the canvas could not be read".into()) };
        if out.is_null() || len < 0 || pixels.len() != len as usize {
            return Err(format!("the buffer has to hold {} bytes", pixels.len()));
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), out, pixels.len());
        Ok(())
    })
}

/// Replace a rectangle of a 2D canvas with straight RGBA pixels.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_write(selector: *const c_char, data: *const u8, len: i64, w: i64, h: i64, x: i64, y: i64) -> i64 {
    unit(|| {
        let mut args = vec![Val::Bytes(objects::slice(data, len)?.to_vec())];
        args.extend([w, h, x, y].map(|v| Val::Num(v as f64)));
        canvas(text(selector)?, "canvas_put_data", args).map(drop)
    })
}

/// The canvas as a PNG `data:` URL.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_canvas_data_url(selector: *const c_char) -> *const c_char {
    string(|| Ok(canvas(text(selector)?, "canvas_data_url", vec![])?.as_str().unwrap_or_default().to_string()))
}

/// Windows that other tasks may post to. A poster outlives its window harmlessly.
static POSTERS: std::sync::Mutex<Vec<std::sync::Weak<rendrix_host::events::Signals>>> = std::sync::Mutex::new(Vec::new());

/// A handle for [`keel_ui_post`] that any thread may use.
#[no_mangle]
pub extern "C" fn keel_ui_poster() -> i64 {
    number(|| {
        session(|s| {
            let signals = s.app.host.borrow().signals.clone();
            let mut all = POSTERS.lock().unwrap_or_else(|e| e.into_inner());
            let known = all.iter().position(|p| p.as_ptr() == std::sync::Arc::as_ptr(&signals));
            Ok(known.unwrap_or_else(|| {
                all.push(std::sync::Arc::downgrade(&signals));
                all.len() - 1
            }) as i64)
        })
    })
}

/// Deliver a `signal` event to a window from any thread, waking it if it is waiting.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_post(poster: i64, name: *const c_char, data: *const c_char) -> i64 {
    unit(|| {
        let (name, data) = (text(name)?.to_string(), text(data)?.to_string());
        // Names starting with a control character are the runtime's own.
        if name.starts_with(char::is_control) {
            return Err("a signal name starts with a visible character".into());
        }
        let signals = usize::try_from(poster)
            .ok()
            .and_then(|i| POSTERS.lock().unwrap_or_else(|e| e.into_inner()).get(i).and_then(std::sync::Weak::upgrade))
            .ok_or("the window has been closed")?;
        signals.post(rendrix_host::events::Signal { name, data, ..Default::default() });
        Ok(())
    })
}

/// Log for the developer: standard error and the developer tools.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_log(level: *const c_char, message: *const c_char) -> i64 {
    unit(|| {
        let (level, message) = (text(level)?, text(message)?.to_string());
        if !matches!(level, "log" | "info" | "debug" | "warn" | "error") {
            return Err(format!("unknown log level '{level}' (log, info, debug, warn or error)"));
        }
        session(|s| {
            s.app.host.borrow_mut().log(level, message);
            Ok(())
        })
    })
}

/// Cross-fade from what is on screen to what the next commit shows.
#[no_mangle]
pub extern "C" fn keel_ui_transition() -> i64 {
    unit(|| session(|s| {
        s.app.transition_next_commit();
        Ok(())
    }))
}

/// Act on the element matching `selector`: 0 focus, 1 blur, 2 open its picker, 3 report validity
/// (returns 0 when something is invalid), 4 scroll it into view.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_element_action(op: i64, selector: *const c_char) -> i64 {
    number(|| {
        let selector = text(selector)?;
        session(|s| {
            let node = s.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
            match op {
                0 => s.app.set_focus(Some(node)),
                1 => {
                    let focused = s.engine.borrow().doc.focused() == Some(node);
                    if focused {
                        s.app.set_focus(None);
                    }
                }
                2 => s.app.open_picker(node),
                3 => return Ok(s.app.report_validity(node) as i64),
                4 => s.app.scroll_into_view(node, "start", false),
                _ => return Err("unknown element operation".into()),
            }
            Ok(1)
        })
    })
}

/// Animate CSS declarations on an element. Duration is in milliseconds.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_animate(selector: *const c_char, from: *const c_char, to: *const c_char, duration: f64, easing: *const c_char) -> i64 {
    unit(|| {
        let (selector, from, to, easing) = (text(selector)?, text(from)?, text(to)?, text(easing)?);
        if !duration.is_finite() || !(0.0..=86_400_000.0).contains(&duration) {
            return Err("animation duration is out of range".into());
        }
        let timing = rendrix_css::properties::parse_timing(easing).ok_or_else(|| format!("invalid easing '{easing}'"))?;
        session(|s| {
            let node = s.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
            let spec = rendrix_css::AnimationSpec {
                name: "keel".into(), duration: (duration / 1000.0) as f32, delay: 0.0, timing,
                iterations: 1.0, direction: rendrix_css::AnimationDirection::Normal, fill: rendrix_css::FillMode::Forwards,
            };
            s.app.animate(node, "keel", &[(0.0, from.to_string()), (1.0, to.to_string())], spec, 1.0);
            Ok(())
        })
    })
}

thread_local! { static HITS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) }; }

/// Raycast a scene element at a window-space point and return the number of hits, nearest first.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_pick(selector: *const c_char, x: f64, y: f64) -> i64 {
    number(|| {
        if !x.is_finite() || !y.is_finite() {
            return Err("pick coordinates must be finite".into());
        }
        let selector = text(selector)?;
        let hits = session(|s| {
            let node = s.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
            serde_json::from_str::<Vec<Value>>(&s.app.pick(node, x, y)).map_err(|e| e.to_string())
        })?;
        let count = hits.len() as i64;
        HITS.with(|h| *h.borrow_mut() = hits);
        Ok(count)
    })
}

#[no_mangle]
pub extern "C" fn keel_ui_hit_name(index: i64) -> *const c_char {
    string(|| Ok(HITS.with(|h| h.borrow().get(index.max(0) as usize).and_then(|v| v["name"].as_str()).unwrap_or_default().to_string())))
}

/// `what`: 0 distance, 1 to 3 the hit point, 4 mesh index.
#[no_mangle]
pub extern "C" fn keel_ui_hit_num(index: i64, what: i64) -> f64 {
    float(|| {
        HITS.with(|h| {
            let h = h.borrow();
            let hit = h.get(index.max(0) as usize).ok_or("no such hit")?;
            Ok(match what {
                0 => hit["distance"].as_f64(),
                1..=3 => hit["point"][what as usize - 1].as_f64(),
                _ => hit["meshIndex"].as_f64().or_else(|| hit["mesh"].as_f64()),
            }
            .unwrap_or(-1.0))
        })
    })
}

/// Run a `scene3d_*` operation on the element matching `selector`.
fn scene(selector: &str, op: &str, mut args: Vec<Val>) -> Result<Val, String> {
    session(|s| {
        let node = s.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))?;
        args.insert(0, Val::Num(node as f64));
        s.app.host.borrow_mut().call(op, &args)
    })
}

/// Live scene updates from a description: `what` is 0 camera, 1 mesh transform, 2 mesh material,
/// 3 light, 4 environment, 5 post effects, 6 fog, 7 add mesh, 8 mesh instances.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_update(selector: *const c_char, what: i64, index: i64, spec: i64) -> i64 {
    number(|| {
        let selector = text(selector)?;
        let json = Val::Str(objects::spec(spec, |s| Value::Object(s.clone()).to_string())?);
        let index_arg = Val::Num(index as f64);
        let (op, args) = match what {
            0 => ("scene3d_set_camera", vec![json]),
            1 => ("scene3d_set_transform", vec![index_arg, json]),
            2 => ("scene3d_set_material", vec![index_arg, json]),
            3 => ("scene3d_set_light", vec![index_arg, json]),
            4 => ("scene3d_set_environment", vec![json]),
            5 => ("scene3d_set_post", vec![json]),
            6 => ("scene3d_set_fog", vec![json]),
            7 => ("scene3d_add_mesh", vec![json]),
            8 => ("scene3d_set_instances", vec![index_arg, json]),
            9 => ("scene3d_set_volumetrics", vec![json]),
            10 => ("scene3d_set_particles", vec![json]),
            11 => ("scene3d_set_motion", vec![index_arg, json]),
            _ => return Err("unknown scene update".into()),
        };
        Ok(scene(selector, op, args)?.as_f64().unwrap_or(0.0) as i64)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_visible(selector: *const c_char, index: i64, visible: bool) -> i64 {
    unit(|| scene(text(selector)?, "scene3d_set_visible", vec![Val::Num(index as f64), Val::Bool(visible)]).map(drop))
}

/// Load a glTF or GLB file into the scene element.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_gltf(selector: *const c_char, source: *const c_char) -> i64 {
    unit(|| scene(text(selector)?, "scene3d_gltf", vec![Val::Str(text(source)?.into())]).map(drop))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_play(selector: *const c_char, animation: i64) -> i64 {
    unit(|| scene(text(selector)?, "scene3d_play_animation", vec![Val::Num(animation as f64)]).map(drop))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_stop(selector: *const c_char) -> i64 {
    unit(|| scene(text(selector)?, "scene3d_stop_animation", vec![]).map(drop))
}

#[no_mangle]
pub extern "C" fn keel_ui_error_count() -> i64 {
    number(|| session(|s| Ok(s.app.host.borrow().errors.len() as i64)))
}

#[no_mangle]
pub extern "C" fn keel_ui_error_at(index: i64) -> *const c_char {
    string(|| session(|s| Ok(s.app.host.borrow().errors.get(index.max(0) as usize).cloned().unwrap_or_default())))
}

/// A live resource count: a dotted path such as `notifications`, `gpu.buffers` or `gpu.bytes`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_stat(path: *const c_char) -> i64 {
    number(|| {
        let path = text(path)?;
        session(|s| {
            let stats = s.app.host.borrow().resource_stats_json();
            let mut at = &stats;
            for part in path.split('.') {
                at = at.get(part).ok_or_else(|| format!("no statistic '{path}'"))?;
            }
            at.as_i64().or_else(|| at.as_bool().map(i64::from)).or_else(|| at.as_object().map(|o| o.values().filter_map(Value::as_i64).sum())).ok_or_else(|| format!("'{path}' is not a number"))
        })
    })
}
