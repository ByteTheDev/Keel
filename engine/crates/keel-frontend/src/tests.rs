//! The C boundary exactly as Keel's `frontend` module calls it, on a headless window.

use crate::ffi::keel_ui_error;
use crate::gpu::*;
use crate::objects::*;
use crate::ops::*;
use crate::*;
use std::ffi::{CStr, CString};
use std::sync::Once;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn read(p: *const c_char) -> String {
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string()
}

fn error() -> String {
    read(keel_ui_error())
}

#[track_caller]
fn ok(n: i64) -> i64 {
    assert!(n >= 0, "{}", error());
    n
}

/// Open a headless window. Each test has its own thread, and so its own frontend.
fn open() -> i64 {
    static SCRIPT: Once = Once::new();
    SCRIPT.call_once(|| {
        let path = std::env::temp_dir().join(format!("keel-frontend-test-{}.json", std::process::id()));
        std::fs::write(&path, "[]").unwrap();
        std::env::set_var("KEEL_UI_SCRIPT", path);
    });
    let css = c("body{margin:0} button{width:80px;height:30px} canvas{display:block}");
    unsafe { keel_ui_open(c("test").as_ptr(), css.as_ptr(), c("").as_ptr(), 320, 240) }
}

/// A window on a machine with a GPU; `None` skips the test.
fn open_gpu() -> Option<i64> {
    if rendrix_gfx::GpuContext::headless().is_err() {
        eprintln!("no GPU adapter, skipping");
        return None;
    }
    Some(ok(open()))
}

fn element(tag: &str) -> i64 {
    ok(unsafe { keel_ui_element(c(tag).as_ptr()) })
}

fn attr(node: i64, name: &str, value: &str) {
    ok(unsafe { keel_ui_node_attr(node, c(name).as_ptr(), c(value).as_ptr()) });
}

fn listen(node: i64, kind: &str, handler: i64) {
    ok(unsafe { keel_ui_node_on(node, c(kind).as_ptr(), c("").as_ptr(), 0, handler) });
}

fn click(selector: &str) {
    session(|s| {
        s.frame();
        let n = s.query(selector).ok_or("no such element")?;
        let (x, y) = s.center_of(n).ok_or("no box")?;
        s.pointer_down(x, y, 0);
        s.pointer_up(x, y, 0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_view_keeps_its_structure_and_listeners() {
    open();
    let button = element("button");
    attr(button, "id", "save");
    listen(button, "click", 17);
    ok(keel_ui_node_child(button, ok(unsafe { keel_ui_text_node(c("Save").as_ptr()) })));
    assert_eq!(read(unsafe { keel_ui_node_get(button, 0, c("").as_ptr()) }), "button");
    ok(keel_ui_show(button));
    click("#save");
    assert_eq!(ok(keel_ui_next()), 1, "an event is waiting");
    assert_eq!(keel_ui_event_num(0), 17.0);
    assert_eq!(read(keel_ui_event_text(0)), "click");
    assert_eq!(read(keel_ui_event_text(6)), "save");
}

#[test]
fn misuse_is_an_error_with_a_message() {
    assert_eq!(unsafe { keel_ui_element(std::ptr::null()) }, -1);
    assert_eq!(error(), "null string");
    let text = ok(unsafe { keel_ui_text_node(c("bad").as_ptr()) });
    assert_eq!(keel_ui_node_child(text, element("b")), -1, "text takes no children: {}", error());
    assert_eq!(keel_ui_show(987_654), -1, "a handle that was never made");
    let node = element("div");
    keel_ui_release(node);
    assert_eq!(keel_ui_node_child(node, element("b")), -1, "a released handle stays dead");
    assert_eq!(keel_ui_show(element("div")), -1);
    assert!(error().contains("not open"), "{}", error());
}

#[test]
fn a_submitted_form_reports_its_fields() {
    open();
    let form = element("form");
    listen(form, "submit", 5);
    let input = element("input");
    attr(input, "name", "name");
    attr(input, "value", "Ada");
    ok(keel_ui_node_child(form, input));
    let send = element("button");
    attr(send, "id", "send");
    ok(keel_ui_node_child(form, send));
    ok(keel_ui_show(form));
    click("#send");
    assert_eq!(ok(keel_ui_next()), 1);
    assert_eq!(keel_ui_event_num(0), 5.0);
    assert_eq!(read(keel_ui_event_text(0)), "submit");
    assert_eq!(keel_ui_event_num(23), 1.0);
    assert_eq!((read(keel_ui_event_field(0, false)), read(keel_ui_event_field(0, true))), ("name".into(), "Ada".into()));
}

#[test]
fn a_node_carries_its_shaders_drawing_and_scene() {
    let shader = ok(unsafe { keel_ui_shader(c("liquidGlass").as_ptr(), c("").as_ptr()) });
    ok(unsafe { keel_ui_shader_color(shader, c("tint").as_ptr(), c("#abcdef").as_ptr()) });
    ok(unsafe { keel_ui_shader_num(shader, c("speed").as_ptr(), 2.0) });
    let drawing = ok(keel_ui_canvas(0));
    ok(unsafe { keel_ui_canvas_str(drawing, 22, c("red").as_ptr(), 0, 0.0, 0.0, 0.0, 0.0) });
    let canvas = element("canvas");
    ok(keel_ui_node_shader(canvas, shader));
    ok(keel_ui_node_drawing(canvas, drawing));
    ok(unsafe { keel_ui_node_scene_json(canvas, c(r#"{"objects":[]}"#).as_ptr()) });
    let node = take_node(canvas).unwrap();
    assert_eq!(node.shaders[0].preset, "liquidGlass");
    assert!(node.shaders[0].uniforms.iter().any(|u| u.0 == "speed" && u.1 == rendrix_host::Uniform::Nums(vec![2.0])), "{:?}", node.shaders[0].uniforms);
    assert_eq!(node.drawing.unwrap().strings, ["red"]);
    assert_eq!(node.scene.unwrap(), r#"{"objects":[]}"#);
}

#[test]
fn pixels_and_text_cross_the_boundary_unchanged() {
    open();
    let canvas = element("canvas");
    attr(canvas, "width", "4");
    attr(canvas, "height", "4");
    ok(keel_ui_show(canvas));
    let selector = c("canvas");
    let sent: Vec<u8> = (0..16).flat_map(|i| [i * 3, 0, 255, 255]).collect();
    ok(unsafe { keel_ui_canvas_write(selector.as_ptr(), sent.as_ptr(), sent.len() as i64, 4, 4, 0, 0) });
    let mut got = vec![0u8; 64];
    ok(unsafe { keel_ui_canvas_read(selector.as_ptr(), 0, 0, 4, 4, got.as_mut_ptr(), 64) });
    assert_eq!(got, sent);
    assert_eq!(unsafe { keel_ui_canvas_read(selector.as_ptr(), 0, 0, 4, 4, got.as_mut_ptr(), 63) }, -1, "a short buffer is refused");
    assert!(read(unsafe { keel_ui_canvas_data_url(selector.as_ptr()) }).starts_with("data:image/png;base64,"));
    ok(unsafe { keel_ui_clipboard_write(c("héllo ✓").as_ptr()) });
    assert_eq!(read(keel_ui_clipboard_read()), "héllo ✓");
}

#[test]
fn element_operations_move_focus_and_check_validity() {
    open();
    let input = element("input");
    attr(input, "id", "n");
    attr(input, "required", "");
    listen(input, "focus", 1);
    listen(input, "invalid", 2);
    ok(keel_ui_show(input));
    let n = c("#n");
    ok(unsafe { keel_ui_element_action(0, n.as_ptr()) });
    assert_eq!(ok(keel_ui_next()), 1);
    assert_eq!(read(keel_ui_event_text(0)), "focus");
    assert_eq!(ok(unsafe { keel_ui_element_action(3, n.as_ptr()) }), 0, "empty and required");
    assert_eq!(ok(keel_ui_next()), 1);
    assert_eq!(read(keel_ui_event_text(0)), "invalid");
    assert_eq!(unsafe { keel_ui_element_action(0, c("#absent").as_ptr()) }, -1);
}

const STORAGE: i64 = 0x80;
const COPY_SRC: i64 = 0x4;
const COPY_DST: i64 = 0x8;
const VERTEX_SHADER_RED: &str = "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f { let p = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0)); return vec4f(p[i], 0.0, 1.0); }
@fragment fn fs() -> @location(0) vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }";

fn buffer(device: i64, size: i64, usage: i64) -> i64 {
    ok(keel_gpu_buffer(device, size, usage))
}

fn read_back(device: i64, buffer: i64, size: usize) -> Vec<u8> {
    let token = ok(keel_gpu_read(device, buffer, 0, size as i64));
    assert_eq!(ok(keel_gpu_read_ready(token, true)), 1);
    let mut out = vec![0u8; size];
    ok(unsafe { keel_gpu_read_into(token, out.as_mut_ptr(), size as i64) });
    keel_gpu_read_drop(token);
    assert_eq!(keel_gpu_read_ready(token, false), -1, "a dropped read is gone");
    out
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

fn doubling(device: i64, data: i64) -> (i64, i64) {
    let code = c("@group(0) @binding(0) var<storage, read_write> d: array<u32>; @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) i: vec3u) { d[i.x] = d[i.x] * 2u; }");
    let shader = ok(unsafe { keel_gpu_shader(device, code.as_ptr()) });
    let pipeline = ok(unsafe { keel_gpu_compute_pipeline(device, shader, c("main").as_ptr()) });
    let bindings = ok(keel_gpu_bindings(pipeline, 0));
    ok(keel_gpu_bind_group_entry(bindings, 0, data, true));
    (pipeline, ok(keel_gpu_bind_group(device, bindings)))
}

#[test]
fn compute_results_come_back() {
    if open_gpu().is_none() {
        return;
    }
    let device = ok(keel_gpu_device());
    assert!(!read(unsafe { keel_gpu_adapter(c("backend").as_ptr()) }).is_empty());
    let data = buffer(device, 16, STORAGE | COPY_SRC | COPY_DST);
    let input = words(&[1, 2, 3, 4]);
    ok(unsafe { keel_gpu_write(device, data, 0, input.as_ptr(), 16) });
    let (pipeline, group) = doubling(device, data);
    ok(keel_gpu_dispatch(device, pipeline, group, 4, 1, 1));
    let copy = buffer(device, 16, COPY_SRC | COPY_DST);
    ok(keel_gpu_copy(device, data, 0, copy, 0, 16));
    assert_eq!(read_back(device, copy, 16), words(&[2, 4, 6, 8]));
}

#[test]
fn a_batch_submits_once_and_keeps_the_order() {
    if open_gpu().is_none() {
        return;
    }
    let device = ok(keel_gpu_device());
    let data = buffer(device, 16, STORAGE | COPY_SRC | COPY_DST);
    let (first, second) = (buffer(device, 16, COPY_SRC | COPY_DST), buffer(device, 16, COPY_SRC | COPY_DST));
    let (pipeline, group) = doubling(device, data);
    let write = |values: &[u32]| ok(unsafe { keel_gpu_write(device, data, 0, words(values).as_ptr(), 16) });
    let submits = || session(|s| Ok(s.app.host.borrow().gpu.borrow().stats.submits)).unwrap();
    write(&[1, 2, 3, 4]);
    assert_eq!(keel_gpu_batch_submit(device), -1, "no batch is open");
    let before = submits();
    ok(keel_gpu_batch_begin(device));
    ok(keel_gpu_dispatch(device, pipeline, group, 4, 1, 1));
    ok(keel_gpu_dispatch(device, pipeline, group, 4, 1, 1));
    ok(keel_gpu_copy(device, data, 0, first, 0, 16));
    assert_eq!(submits(), before, "nothing is submitted yet");
    // The write comes after what was recorded, so that is submitted first.
    write(&[5, 6, 7, 8]);
    ok(keel_gpu_dispatch(device, pipeline, group, 4, 1, 1));
    ok(keel_gpu_copy(device, data, 0, second, 0, 16));
    ok(keel_gpu_batch_submit(device));
    assert_eq!(submits(), before + 2);
    assert_eq!(read_back(device, first, 16), words(&[4, 8, 12, 16]));
    assert_eq!(read_back(device, second, 16), words(&[10, 12, 14, 16]));
    // A read in a batch sends what was recorded along with its own copy.
    ok(keel_gpu_batch_begin(device));
    ok(keel_gpu_dispatch(device, pipeline, group, 4, 1, 1));
    let before = submits();
    assert_eq!(read_back(device, data, 16), words(&[20, 24, 28, 32]));
    assert_eq!(submits(), before + 1);
    // A mistake is reported when the batch is submitted.
    ok(keel_gpu_dispatch(device, pipeline, 999999, 4, 1, 1));
    assert_eq!(keel_gpu_batch_submit(device), -1);
}

#[test]
fn a_new_texture_reads_back_as_zeros() {
    if open_gpu().is_none() {
        return;
    }
    let device = ok(keel_gpu_device());
    // Textures that can and cannot be render targets are zeroed in different ways.
    // COPY_SRC | STORAGE_BINDING, then also RENDER_ATTACHMENT.
    for usage in [0x1 | 0x8, 0x1 | 0x8 | 0x10] {
        let texture = ok(unsafe { keel_gpu_texture(device, 320, 200, c("rgba16float").as_ptr(), usage) });
        let pixels = buffer(device, 2560 * 200, COPY_SRC | COPY_DST);
        ok(unsafe { keel_gpu_write(device, pixels, 0, vec![255u8; 2560 * 200].as_ptr(), 2560 * 200) });
        ok(keel_gpu_copy_texture_to_buffer(device, texture, pixels, 320, 200, 2560));
        assert!(read_back(device, pixels, 2560 * 200).iter().all(|&b| b == 0), "usage {usage}");
    }
}

#[test]
fn rendering_and_texture_uploads_reach_a_buffer() {
    if open_gpu().is_none() {
        return;
    }
    let device = ok(keel_gpu_device());
    // COPY_SRC | COPY_DST | RENDER_ATTACHMENT
    let target = ok(unsafe { keel_gpu_texture(device, 64, 1, c("rgba8unorm").as_ptr(), 0x1 | 0x2 | 0x10) });
    let shader = ok(unsafe { keel_gpu_shader(device, c(VERTEX_SHADER_RED).as_ptr()) });
    let pipeline = ok(unsafe { keel_gpu_render_pipeline(device, shader, c("vs").as_ptr(), c("fs").as_ptr(), c("rgba8unorm").as_ptr()) });
    ok(keel_gpu_render(device, pipeline, 0, target, 3, 0.0, 0.0, 0.0, 1.0));
    let pixels = buffer(device, 256, COPY_SRC | COPY_DST);
    ok(keel_gpu_copy_texture_to_buffer(device, target, pixels, 64, 1, 256));
    assert_eq!(&read_back(device, pixels, 256)[..8], [255, 0, 0, 255, 255, 0, 0, 255]);
    let green = [0u8, 255, 0, 255].repeat(64);
    ok(unsafe { keel_gpu_write_texture(device, target, 64, 1, 256, green.as_ptr(), 256) });
    ok(keel_gpu_copy_texture_to_buffer(device, target, pixels, 64, 1, 256));
    assert_eq!(read_back(device, pixels, 256), green);
}

#[test]
fn a_gpu_canvas_shows_what_is_rendered_into_it() {
    if open_gpu().is_none() {
        return;
    }
    let canvas = element("canvas");
    attr(canvas, "width", "32");
    attr(canvas, "height", "32");
    ok(keel_ui_show(canvas));
    let device = ok(keel_gpu_device());
    let selector = c("canvas");
    ok(unsafe { keel_gpu_canvas_configure(device, selector.as_ptr(), c("rgba8unorm").as_ptr()) });
    let frame = ok(unsafe { keel_gpu_canvas_texture(device, selector.as_ptr()) });
    let shader = ok(unsafe { keel_gpu_shader(device, c(VERTEX_SHADER_RED).as_ptr()) });
    let pipeline = ok(unsafe { keel_gpu_render_pipeline(device, shader, c("vs").as_ptr(), c("fs").as_ptr(), c("rgba8unorm").as_ptr()) });
    ok(keel_gpu_render(device, pipeline, 0, frame, 3, 0.0, 0.0, 0.0, 1.0));
    keel_gpu_release(frame);
    let shot = std::env::temp_dir().join(format!("keel-gpu-canvas-{}.png", std::process::id()));
    session(|s| {
        s.frame();
        let engine = s.engine.borrow();
        let ctx = engine.gpu.clone().ok_or("no device")?;
        let mut renderer = rendrix_gfx::Renderer::new(ctx.device.clone(), ctx.queue.clone(), wgpu::TextureFormat::Rgba8Unorm);
        rendrix_host::canvas_ops::flush_uploads(&engine, &mut renderer);
        let pixels = renderer.render_to_rgba(engine.display_list(), &mut engine.text_borrow(), (320, 240), 1.0);
        image::save_buffer(&shot, &pixels, 320, 240, image::ColorType::Rgba8).map_err(|e| e.to_string())
    })
    .unwrap();
    let shown = image::open(&shot).unwrap().to_rgba8();
    let _ = std::fs::remove_file(&shot);
    assert_eq!(shown.get_pixel(16, 16).0, [255, 0, 0, 255]);
}

#[test]
fn gpu_mistakes_are_errors_not_crashes() {
    if open_gpu().is_none() {
        return;
    }
    let device = ok(keel_gpu_device());
    assert_eq!(unsafe { keel_gpu_shader(device, c("nonsense").as_ptr()) }, -1);
    assert!(!error().is_empty());
    assert_eq!(keel_gpu_buffer(device, 16, 0), -1, "a buffer needs a usage");
    let data = buffer(device, 16, COPY_DST);
    let bytes = [0u8; 32];
    assert_eq!(unsafe { keel_gpu_write(device, data, 0, bytes.as_ptr(), 32) }, -1, "writing past the end");
    assert_eq!(keel_gpu_read(device, data, 0, 16), -1, "reading needs COPY_SRC");
    assert_eq!(keel_gpu_read(device, data, 0, 6), -1, "sizes are multiples of 4");
    assert_eq!(keel_gpu_copy(device, data, 0, data, 0, 16), -1);
    // Another device cannot use this one's objects.
    let other = ok(keel_gpu_device());
    assert_eq!(unsafe { keel_gpu_write(other, data, 0, bytes.as_ptr(), 4) }, -1, "{}", error());
}

#[test]
fn a_released_device_takes_its_objects_with_it() {
    if open_gpu().is_none() {
        return;
    }
    let device = ok(keel_gpu_device());
    let data = buffer(device, 1024, COPY_DST);
    assert_eq!(keel_gpu_alive(device), 1);
    let bytes = || {
        let stats = host_call("gpu_stats", &[]).unwrap();
        serde_json::from_str::<serde_json::Value>(stats.as_str().unwrap()).unwrap()["memory"]["bytes"].as_u64().unwrap()
    };
    assert_eq!(bytes(), 1024);
    keel_gpu_device_drop(device);
    assert_eq!((keel_gpu_alive(device), bytes()), (0, 0));
    assert_eq!(unsafe { keel_gpu_write(device, data, 0, [0u8; 4].as_ptr(), 4) }, -1);
}

#[test]
fn a_lost_device_is_reported_and_a_new_one_works() {
    if open_gpu().is_none() {
        return;
    }
    // A listener for the global `gpu` event.
    let node = element("div");
    listen(node, "gpu", 9);
    ok(keel_ui_show(node));
    let device = ok(keel_gpu_device());
    session(|s| {
        s.engine.borrow().gpu.as_ref().ok_or("no device")?.health.mark_lost("simulated".into());
        Ok(())
    })
    .unwrap();
    assert_eq!(keel_gpu_alive(device), 0);
    session(|s| {
        s.replace_gpu(rendrix_gfx::GpuContext::headless()?);
        Ok(())
    })
    .unwrap();
    assert_eq!(ok(keel_ui_next()), 1);
    assert_eq!((read(keel_ui_event_text(0)), read(keel_ui_event_text(4))), ("gpu".into(), "restored".into()));
    keel_gpu_device_drop(device);
    let fresh = ok(keel_gpu_device());
    assert_eq!(keel_gpu_alive(fresh), 1);
    let data = buffer(fresh, 8, COPY_SRC | COPY_DST);
    ok(unsafe { keel_gpu_write(fresh, data, 0, words(&[7, 8]).as_ptr(), 8) });
    assert_eq!(read_back(fresh, data, 8), words(&[7, 8]));
}

#[test]
fn tray_menus_nest_and_monitors_are_empty_without_a_window() {
    open();
    let item = |path: &str, parent: i64, id: &str| {
        let spec = keel_ui_spec();
        for (key, value) in [("id", id), ("label", id), ("type", "normal")] {
            ok(unsafe { keel_ui_spec_str(spec, c("").as_ptr(), c(key).as_ptr(), c(value).as_ptr()) });
        }
        ok(unsafe { keel_ui_spec_child(parent, c(path).as_ptr(), c("[]").as_ptr(), spec) });
        keel_ui_release(spec);
    };
    let tray = keel_ui_spec();
    let more = keel_ui_spec();
    for (key, value) in [("id", "more"), ("label", "More")] {
        ok(unsafe { keel_ui_spec_str(more, c("").as_ptr(), c(key).as_ptr(), c(value).as_ptr()) });
    }
    item("submenu", more, "inside");
    ok(unsafe { keel_ui_spec_child(tray, c("menu").as_ptr(), c("[]").as_ptr(), more) });
    ok(keel_ui_tray_set(tray));
    // An id used again anywhere in the tree is refused, so the submenu did reach the host.
    item("menu", tray, "inside");
    assert_eq!(keel_ui_tray_set(tray), -1, "duplicate id accepted");
    assert!(error().contains("unique"), "{}", error());
    assert_eq!(keel_ui_monitor_count(), 0);
}
