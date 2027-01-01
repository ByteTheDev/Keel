//! Inspector: an on-demand JSON snapshot of live engine state.
//!
//! [`snapshot`] only reads and costs nothing unless called, so production frames pay nothing.
//!
//! Contents: viewport, [`EngineStats`](rendrix_core::EngineStats), display-list length, a bounded
//! node table with the total node count, focus, live host resources and the most recent log
//! entries (errors included).

use crate::session::Session;
use serde_json::{json, Value};

/// Maximum nodes described individually; `node_count` always reports the full total.
pub const MAX_NODES: usize = 500;
/// Maximum console entries (most recent) included.
pub const MAX_CONSOLE: usize = 20;

/// The graphics side of a session: adapter, resources, memory, canvas backends, shader errors and,
/// while `Session::measure_gpu` is set, the last frame's draws, passes, layers and timings.
pub fn graphics(session: &Session) -> Value {
    let e = session.engine.borrow();
    // The web target has neither WebGPU nor shaders, so only the frame counters apply there.
    #[cfg(target_arch = "wasm32")]
    let mut v = json!({ "adapter": null });
    #[cfg(not(target_arch = "wasm32"))]
    let mut v = {
        let mut v = rendrix_host::webgpu::stats_json(&session.app.host.borrow().gpu.borrow(), &e);
        v["adapter"] = e.gpu.as_ref().map_or(Value::Null, |ctx| {
            let mut a = rendrix_host::webgpu::adapter_info(ctx);
            for k in ["limits", "defaults"] {
                a.as_object_mut().unwrap().remove(k);
            }
            a
        });
        v
    };
    v["device_errors"] = json!(e.gpu.as_ref().map(|ctx| ctx.health.errors()).unwrap_or_default());
    v["frame"] = session.rendered.map_or(Value::Null, |(f, textures)| {
        json!({
            "draws": f.draws,
            "instances": f.instances,
            "passes": f.passes,
            "layers": f.layers,
            "layers_reused": f.layers_reused,
            "layer_cache_bytes": f.layer_cache_bytes,
            "meshes_3d": f.meshes_3d,
            "damaged_pixels": f.damaged_pixels,
            "pixels": f.pixels,
            "cpu_micros": f.cpu_micros,
            "gpu_micros": f.gpu_micros,
            "texture_bytes": textures,
        })
    });
    v["timeline"] = timeline_slice(session, 40);
    v
}

/// Recent frame timeline samples + summary statistics (avg, p95, max, layer cache hit rate).
pub fn timeline(session: &Session) -> Value {
    timeline_slice(session, session.timeline.len())
}

fn timeline_slice(session: &Session, max: usize) -> Value {
    let start = session.timeline.len().saturating_sub(max);
    let samples: Vec<_> = session.timeline.iter().skip(start).collect();
    let mut totals: Vec<u64> = samples.iter().map(|s| s.style_micros + s.layout_micros + s.paint_micros + s.cpu_micros).collect();
    totals.sort_unstable();
    let count = totals.len();
    let avg_total = if count > 0 { totals.iter().sum::<u64>() / count as u64 } else { 0 };
    let p95_total = if count > 0 { totals[(count - 1) * 95 / 100] } else { 0 };
    let max_total = totals.last().copied().unwrap_or(0);
    let gpu_vals: Vec<u64> = samples.iter().filter_map(|s| s.gpu_micros).collect();
    let avg_gpu = if !gpu_vals.is_empty() { Some(gpu_vals.iter().sum::<u64>() / gpu_vals.len() as u64) } else { None };
    let total_layers: u64 = samples.iter().map(|s| s.layers as u64).sum();
    let total_reused: u64 = samples.iter().map(|s| s.layers_reused as u64).sum();
    let cache_hit_rate = if total_layers > 0 { total_reused as f64 / total_layers as f64 } else { 0.0 };
    let frames: Vec<Value> = samples
        .iter()
        .map(|s| {
            json!({
                "frame": s.frame,
                "style_micros": s.style_micros,
                "layout_micros": s.layout_micros,
                "paint_micros": s.paint_micros,
                "cpu_micros": s.cpu_micros,
                "gpu_micros": s.gpu_micros,
                "total_micros": s.style_micros + s.layout_micros + s.paint_micros + s.cpu_micros,
                "draws": s.draws,
                "passes": s.passes,
                "layers": s.layers,
                "layers_reused": s.layers_reused,
                "damaged_pixels": s.damaged_pixels,
                "pixels": s.pixels,
                "texture_bytes": s.texture_bytes,
            })
        })
        .collect();
    json!({
        "frames": frames,
        "summary": {
            "count": count,
            "avg_total_micros": avg_total,
            "p95_total_micros": p95_total,
            "max_total_micros": max_total,
            "avg_gpu_micros": avg_gpu,
            "cache_hit_rate": cache_hit_rate,
        }
    })
}

pub fn snapshot(session: &Session) -> Value {
    let e = session.engine.borrow();
    let stats = &e.stats;
    let root = e.doc.root();
    let all = e.doc.depth_first(root);
    let node_count = all.len();
    let mut element_count = 0usize;
    let mut nodes = Vec::new();
    for id in all {
        let Some(tag) = e.doc.tag(id).map(str::to_string) else {
            continue;
        };
        element_count += 1;
        if nodes.len() >= MAX_NODES {
            continue;
        }
        nodes.push(json!({
            "tag": tag,
            "id": e.doc.get_attr(id, "id").unwrap_or(""),
            "class": e.doc.get_attr(id, "class").unwrap_or(""),
            "rect": e.element_rect(id),
            "display": e.computed_value(id, "display"),
        }));
    }
    let (vw, vh) = e.viewport;
    let display_items = e.display_list().items.len();
    let focused = e.doc.focused();
    let tick = session.app.tick_info();
    let host = session.app.host.borrow();
    let console: Vec<Value> = host
        .console
        .iter()
        .skip(host.console.len().saturating_sub(MAX_CONSOLE))
        .map(|(level, msg)| json!({ "level": level, "message": msg }))
        .collect();
    let errors: Vec<&Value> = console.iter().filter(|c| c["level"] == "error").collect();
    json!({
        "app": session.name,
        "viewport": { "width": vw, "height": vh, "scale": e.scale, "dark": e.dark },
        "stats": {
            "frames": stats.frames,
            "restyles": stats.restyles,
            "layouts": stats.layouts,
            "full_restyles": stats.full_restyles,
            "last_style_micros": stats.last_style_micros,
            "last_layout_micros": stats.last_layout_micros,
            "last_paint_micros": stats.last_paint_micros,
            "shape_count": stats.shape_count,
            "cache_hits": stats.cache_hits,
            "cache_len": stats.cache_len,
        },
        "display_items": display_items,
        "node_count": node_count,
        "element_count": element_count,
        "nodes_truncated": element_count > nodes.len(),
        "nodes": nodes,
        "focused": focused,
        "pending": { "wants_frame": tick.wants_frame, "io": tick.pending_io },
        "resources": host.resource_stats_json(),
        "console": console,
        "recent_errors": errors,
    })
}
