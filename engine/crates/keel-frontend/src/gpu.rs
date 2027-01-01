//! Typed WebGPU-model compute and rendering: devices, buffers, textures, shaders, pipelines,
//! asynchronous readback and device loss. Every object is a handle owned by Keel.

use crate::ffi::{number, string, text, unit};
use crate::objects::{self, slice};
use crate::{host_call, session};
use rendrix_host::Val;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::raw::c_char;

const MAP_READ: u32 = 0x1;
const COPY_DST: u32 = 0x8;

#[derive(Clone, Copy)]
struct Read {
    device: i64,
    staging: i64,
    size: i64,
}

/// Commands recorded since a batch began, not yet submitted.
#[derive(Default)]
struct Batch {
    words: Vec<f64>,
    strings: Vec<Val>,
    /// A submission that failed where no call could report it.
    failed: Option<String>,
}

thread_local! {
    /// The open batches, by device.
    static BATCHES: RefCell<HashMap<i64, Batch>> = RefCell::default();
    static READS: RefCell<HashMap<i64, Read>> = RefCell::default();
    static NEXT_READ: RefCell<u32> = const { RefCell::new(0) };
}

pub(crate) fn forget_session() {
    READS.with(|r| r.borrow_mut().clear());
    BATCHES.with(|b| b.borrow_mut().clear());
}

fn words(values: &[f64]) -> Val {
    Val::Bytes(values.iter().flat_map(|v| v.to_ne_bytes()).collect())
}

fn n(v: i64) -> Val {
    Val::Num(v as f64)
}

fn s(v: impl std::fmt::Display) -> Val {
    Val::Str(v.to_string())
}

/// Read a `[handle, kind?, message?, ..]` creation result.
fn made(v: Val) -> Result<i64, String> {
    let Val::List(l) = v else { return Err("unexpected GPU result".into()) };
    let handle = l.first().and_then(Val::as_f64).unwrap_or(0.0) as i64;
    if let Some(kind) = l.get(1).and_then(Val::as_str) {
        if handle != 0 {
            drop_handle(handle);
        }
        return Err(format!("{kind}: {}", l.get(2).and_then(Val::as_str).unwrap_or("GPU error")));
    }
    if handle == 0 {
        return Err("the GPU object could not be created".into());
    }
    Ok(handle)
}

/// Read a `null` or `[kind, message]` completion result.
fn done(v: Val) -> Result<(), String> {
    match v {
        Val::List(l) => Err(format!("{}: {}", l.first().and_then(Val::as_str).unwrap_or("error"), l.get(1).and_then(Val::as_str).unwrap_or("GPU error"))),
        _ => Ok(()),
    }
}

/// Release a device and everything made with it.
#[no_mangle]
pub extern "C" fn keel_gpu_device_drop(device: i64) {
    BATCHES.with(|b| b.borrow_mut().remove(&device));
    let _ = host_call("gpu_device_destroy", &[n(device)]);
}

/// Release one object. Its memory returns once nothing on the GPU still uses it.
#[no_mangle]
pub extern "C" fn keel_gpu_release(handle: i64) {
    flush_all();
    drop_handle(handle);
}

/// Release an object that no recorded command can name.
fn drop_handle(handle: i64) {
    let _ = host_call("gpu_drop", &[words(&[handle as f64])]);
}

#[no_mangle]
pub extern "C" fn keel_gpu_device() -> i64 {
    number(|| Ok(host_call("gpu_device", &[s("[]")])?.as_f64().ok_or("no GPU device is available")? as i64))
}

/// An adapter property such as `backend`, `description`, `vendor` or `type`.
#[no_mangle]
pub unsafe extern "C" fn keel_gpu_adapter(key: *const c_char) -> *const c_char {
    string(|| {
        let key = text(key)?;
        let info = host_call("gpu_adapter", &[])?;
        let info: Value = serde_json::from_str(info.as_str().ok_or("no GPU adapter is available")?).map_err(|e| e.to_string())?;
        Ok(info[key].as_str().map(str::to_string).unwrap_or_else(|| info[key].to_string()))
    })
}

/// Whether the device is still usable; false after the driver lost it or it was destroyed.
#[no_mangle]
pub extern "C" fn keel_gpu_alive(device: i64) -> i64 {
    number(|| {
        let lost = session(|s| Ok(s.engine.borrow().gpu.as_ref().is_none_or(|g| g.health.lost().is_some())))?;
        Ok(i64::from(!lost && host_call("gpu_alive", &[n(device)])?.as_bool()))
    })
}

#[no_mangle]
pub extern "C" fn keel_gpu_buffer(device: i64, size: i64, usage: i64) -> i64 {
    number(|| made(host_call("gpu_buffer", &[n(device), s(json!({"size": size, "usage": usage}))])?))
}

#[no_mangle]
pub unsafe extern "C" fn keel_gpu_write(device: i64, buffer: i64, offset: i64, data: *const u8, len: i64) -> i64 {
    unit(|| {
        let data = slice(data, len)?.to_vec();
        flush(device)?;
        done(host_call("gpu_write_buffer", &[n(device), n(buffer), n(offset), Val::Bytes(data)])?)
    })
}

/// Submit `commands`, or hold them if a batch is open on the device. A command with a string
/// holds its index in the second word, and there is at most one.
fn encode(device: i64, mut commands: Vec<f64>, strings: Vec<Val>) -> Result<(), String> {
    let unheld = BATCHES.with(|b| match b.borrow_mut().get_mut(&device) {
        Some(batch) => {
            if !strings.is_empty() {
                commands[1] = batch.strings.len() as f64;
            }
            batch.words.append(&mut commands);
            batch.strings.extend(strings);
            None
        }
        None => Some(strings),
    });
    match unheld {
        Some(strings) => submit(device, &commands, strings),
        None => Ok(()),
    }
}

fn submit(device: i64, commands: &[f64], strings: Vec<Val>) -> Result<(), String> {
    let buffer = made(host_call("gpu_encode", &[n(device), words(commands), Val::List(strings), s("keel")])?)?;
    done(host_call("gpu_submit", &[n(device), words(&[buffer as f64])])?)
}

/// Submit what an open batch has recorded, before anything that must happen after it.
fn flush(device: i64) -> Result<(), String> {
    let pending = BATCHES.with(|b| {
        let mut b = b.borrow_mut();
        let batch = b.get_mut(&device).filter(|batch| !batch.words.is_empty())?;
        Some((std::mem::take(&mut batch.words), std::mem::take(&mut batch.strings)))
    });
    match pending {
        Some((commands, strings)) => submit(device, &commands, strings),
        None => Ok(()),
    }
}

/// [`flush`] every device, keeping any failure for [`keel_gpu_batch_submit`] to report.
fn flush_all() {
    let devices: Vec<i64> = BATCHES.with(|b| b.borrow().iter().filter(|(_, batch)| !batch.words.is_empty()).map(|(d, _)| *d).collect());
    for device in devices {
        if let Err(e) = flush(device) {
            BATCHES.with(|b| {
                if let Some(batch) = b.borrow_mut().get_mut(&device) {
                    batch.failed.get_or_insert(e);
                }
            });
        }
    }
}

/// Hold the device's dispatches, draws and copies until [`keel_gpu_batch_submit`], and submit
/// them together. Does nothing if a batch is already open.
#[no_mangle]
pub extern "C" fn keel_gpu_batch_begin(device: i64) -> i64 {
    unit(|| {
        BATCHES.with(|b| {
            b.borrow_mut().entry(device).or_default();
        });
        Ok(())
    })
}

/// Submit the open batch and close it.
#[no_mangle]
pub extern "C" fn keel_gpu_batch_submit(device: i64) -> i64 {
    unit(|| {
        let flushed = flush(device);
        let batch = BATCHES.with(|b| b.borrow_mut().remove(&device)).ok_or("no batch is open on this device")?;
        match batch.failed {
            Some(e) => Err(e),
            None => flushed,
        }
    })
}

#[no_mangle]
pub extern "C" fn keel_gpu_copy(device: i64, src: i64, src_offset: i64, dst: i64, dst_offset: i64, size: i64) -> i64 {
    unit(|| encode(device, vec![4.0, src as f64, src_offset as f64, dst as f64, dst_offset as f64, size as f64], Vec::new()))
}

#[no_mangle]
pub unsafe extern "C" fn keel_gpu_shader(device: i64, code: *const c_char) -> i64 {
    number(|| made(host_call("gpu_shader", &[n(device), s(text(code)?)])?))
}

#[no_mangle]
pub unsafe extern "C" fn keel_gpu_compute_pipeline(device: i64, shader: i64, entry: *const c_char) -> i64 {
    number(|| {
        let desc = json!({"layout": "auto", "compute": {"module": shader, "entryPoint": text(entry)?}});
        made(host_call("gpu_compute_pipeline", &[n(device), s(desc)])?)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_gpu_render_pipeline(device: i64, shader: i64, vertex: *const c_char, fragment: *const c_char, format: *const c_char) -> i64 {
    number(|| {
        let desc = json!({"layout": "auto",
            "vertex": {"module": shader, "entryPoint": text(vertex)?},
            "fragment": {"module": shader, "entryPoint": text(fragment)?, "targets": [{"format": text(format)?}]}});
        made(host_call("gpu_render_pipeline", &[n(device), s(desc)])?)
    })
}

/// Start a bind group for `group` of `pipeline`: a description that
/// [`keel_gpu_bind_group_entry`] fills and [`keel_gpu_bind_group`] turns into an object.
#[no_mangle]
pub extern "C" fn keel_gpu_bindings(pipeline: i64, group: i64) -> i64 {
    number(|| {
        let id = objects::keel_ui_spec();
        objects::spec(id, |s| {
            s.insert("pipeline".into(), pipeline.into());
            s.insert("group".into(), group.into());
            s.insert("entries".into(), json!([]));
        })?;
        Ok(id)
    })
}

/// `is_buffer` distinguishes a buffer binding from a texture one.
#[no_mangle]
pub extern "C" fn keel_gpu_bind_group_entry(bindings: i64, binding: i64, object: i64, is_buffer: bool) -> i64 {
    unit(|| {
        let resource = if is_buffer { json!({"buffer": object}) } else { json!(object) };
        objects::spec(bindings, |s| {
            if let Some(Value::Array(entries)) = s.get_mut("entries") {
                entries.push(json!({"binding": binding, "resource": resource}));
            }
        })
    })
}

#[no_mangle]
pub extern "C" fn keel_gpu_bind_group(device: i64, bindings: i64) -> i64 {
    number(|| {
        let spec = objects::spec(bindings, |s| s.clone())?;
        let get = |k: &str| spec.get(k).and_then(Value::as_i64).unwrap_or(0);
        let layout = made(host_call("gpu_pipeline_bind_group_layout", &[n(device), n(get("pipeline")), n(get("group"))])?)?;
        let desc = json!({"layout": layout, "entries": spec.get("entries")});
        let group = host_call("gpu_bind_group", &[n(device), s(desc)]);
        drop_handle(layout);
        made(group?)
    })
}

/// Run a compute pipeline. `bind_group` is 0 for a shader without bindings.
#[no_mangle]
pub extern "C" fn keel_gpu_dispatch(device: i64, pipeline: i64, bind_group: i64, x: i64, y: i64, z: i64) -> i64 {
    unit(|| {
        let mut c = vec![2.0, 0.0, 20.0, pipeline as f64];
        if bind_group != 0 {
            c.extend([21.0, 0.0, bind_group as f64, 0.0]);
        }
        c.extend([35.0, x as f64, y as f64, z as f64, 3.0]);
        encode(device, c, vec![s("{}")])
    })
}

/// Clear `target` and draw `vertices` vertices into it.
#[no_mangle]
pub extern "C" fn keel_gpu_render(device: i64, pipeline: i64, bind_group: i64, target: i64, vertices: i64, r: f64, g: f64, b: f64, a: f64) -> i64 {
    unit(|| {
        let pass = json!({"colorAttachments": [{"view": target, "loadOp": "clear", "storeOp": "store", "clearValue": [r, g, b, a]}]});
        let mut c = vec![1.0, 0.0, 20.0, pipeline as f64];
        if bind_group != 0 {
            c.extend([21.0, 0.0, bind_group as f64, 0.0]);
        }
        c.extend([24.0, vertices as f64, 1.0, 0.0, 0.0, 3.0]);
        encode(device, c, vec![s(pass)])
    })
}

/// The node of a `<canvas>` for GPU drawing.
fn canvas_node(selector: &str) -> Result<i64, String> {
    session(|s| Ok(s.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'"))? as i64))
}

/// Make the canvas matching `selector` show what this device draws into its textures.
#[no_mangle]
pub unsafe extern "C" fn keel_gpu_canvas_configure(device: i64, selector: *const c_char, format: *const c_char) -> i64 {
    unit(|| {
        let desc = json!({"format": text(format)?, "alphaMode": "premultiplied"});
        let node = canvas_node(text(selector)?)?;
        flush(device)?;
        done(host_call("gpu_canvas_configure", &[n(device), n(node), s(desc)])?)
    })
}

/// The texture that becomes the canvas's content on the next frame.
#[no_mangle]
pub unsafe extern "C" fn keel_gpu_canvas_texture(device: i64, selector: *const c_char) -> i64 {
    number(|| {
        let node = canvas_node(text(selector)?)?;
        flush(device)?;
        made(host_call("gpu_canvas_texture", &[n(device), n(node)])?)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_gpu_texture(device: i64, width: i64, height: i64, format: *const c_char, usage: i64) -> i64 {
    number(|| {
        let desc = json!({"size": [width, height, 1], "format": text(format)?, "usage": usage});
        made(host_call("gpu_texture", &[n(device), s(desc)])?)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_gpu_write_texture(device: i64, texture: i64, width: i64, height: i64, bytes_per_row: i64, data: *const u8, len: i64) -> i64 {
    unit(|| {
        let data = slice(data, len)?.to_vec();
        let desc = json!({"size": [width, height, 1], "dst": {"texture": texture}, "layout": {"bytesPerRow": bytes_per_row}});
        flush(device)?;
        done(host_call("gpu_write_texture", &[n(device), s(desc), Val::Bytes(data)])?)
    })
}

/// Copy a texture into a buffer. `bytes_per_row` must be a multiple of 256.
#[no_mangle]
pub extern "C" fn keel_gpu_copy_texture_to_buffer(device: i64, texture: i64, buffer: i64, width: i64, height: i64, bytes_per_row: i64) -> i64 {
    unit(|| {
        let desc = json!({"size": [width, height, 1], "src": {"texture": texture}, "dst": {"buffer": buffer, "bytesPerRow": bytes_per_row}});
        encode(device, vec![6.0, 0.0], vec![s(desc)])
    })
}

fn release_read(token: i64) {
    if let Some(r) = READS.with(|r| r.borrow_mut().remove(&token)) {
        let _ = host_call("gpu_destroy", &[n(r.device), n(r.staging)]);
        drop_handle(r.staging);
        let _ = session(|s| {
            s.app.host.borrow_mut().gpu_completions.remove(&(token as u32));
            Ok(())
        });
    }
}

#[no_mangle]
pub extern "C" fn keel_gpu_read_drop(token: i64) {
    release_read(token);
}

/// Start reading `size` bytes of a buffer (which needs `COPY_SRC` usage). Both must be multiples
/// of 4. Completion raises a `gpu` event whose name is the read's id.
#[no_mangle]
pub extern "C" fn keel_gpu_read(device: i64, buffer: i64, offset: i64, size: i64) -> i64 {
    number(|| {
        if size <= 0 || size % 4 != 0 || offset % 4 != 0 {
            return Err("reads need a positive size, and size and offset in multiples of 4".into());
        }
        let staging = keel_gpu_buffer(device, size, i64::from(MAP_READ | COPY_DST));
        if staging < 0 {
            return Err("cannot allocate the staging buffer".into());
        }
        let token = NEXT_READ.with(|t| {
            let mut t = t.borrow_mut();
            *t = t.wrapping_add(1).max(1);
            *t
        });
        READS.with(|r| r.borrow_mut().insert(i64::from(token), Read { device, staging, size }));
        // The copy joins an open batch and goes with it: mapping needs it submitted.
        let started = encode(device, vec![4.0, buffer as f64, offset as f64, staging as f64, 0.0, size as f64], Vec::new())
            .and_then(|()| flush(device))
            .and_then(|()| done(host_call("gpu_map", &[n(device), n(staging), n(1), n(0), n(size), n(i64::from(token))])?));
        if let Err(e) = started {
            release_read(i64::from(token));
            return Err(e);
        }
        Ok(i64::from(token))
    })
}

/// 1 when the data can be taken, 0 while the GPU is still working. `wait` blocks until then.
#[no_mangle]
pub extern "C" fn keel_gpu_read_ready(token: i64, wait: bool) -> i64 {
    number(|| {
        if !READS.with(|r| r.borrow().contains_key(&token)) {
            return Err("this read is no longer pending".into());
        }
        session(|s| {
            if wait && !s.app.host.borrow().gpu_completions.contains_key(&(token as u32)) {
                if let Some(ctx) = s.engine.borrow().gpu.clone() {
                    ctx.device.poll(wgpu::PollType::Wait).map_err(|e| e.to_string())?;
                }
            }
            s.app.poll_gpu();
            let result = s.app.host.borrow().gpu_completions.get(&(token as u32)).copied();
            match result {
                Some(true) => Ok(1),
                Some(false) => Err("the buffer could not be mapped".into()),
                None if wait => Err("the GPU did not finish the read".into()),
                None => Ok(0),
            }
        })
    })
}

/// Copy a finished read into `out`, whose length must be the read's size.
#[no_mangle]
pub unsafe extern "C" fn keel_gpu_read_into(token: i64, out: *mut u8, len: i64) -> i64 {
    unit(|| {
        let r = READS.with(|r| r.borrow().get(&token).copied()).ok_or("this read is no longer pending")?;
        if len != r.size || out.is_null() {
            return Err(format!("the destination holds {len} bytes; the read is {}", r.size));
        }
        let data = host_call("gpu_mapped", &[n(r.device), n(r.staging), n(0), n(r.size)])?;
        let data = data.as_bytes().ok_or("no data")?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
        Ok(())
    })
}
