//! Operations on the engine-owned CPU and GPU 3D scene descriptions, fast incremental
//! mutations, glTF import, texture staging, and Rust-accelerated raycasting.
use crate::val::Val;
use crate::host::{base64_decode, Host};
use rendrix_core::Engine;
use rendrix_gfx::canvas_scene::CanvasScene;
use rendrix_gfx::scene3d::RaycastHit;

fn is_gpu_host(engine: &Engine, n: u32) -> bool {
    let tag = engine.doc.tag(n);
    tag == Some("rendrix-scene") || (tag == Some("canvas") && engine.doc.has_attr(n, "data-3d"))
}

pub(crate) fn run(host: &Host, op: &str, args: &[Val]) -> Result<Val, String> {
    match op {
        "scene3d_upsert" => {
            let n = node(args, 0)?;
            let json = str_of(args, 1);
            upsert(host, n, &json)?;
            Ok(Val::Null)
        }
        "scene3d_remove" => {
            let n = node(args, 0)?;
            host.engine.borrow_mut().remove_scene(n);
            Ok(Val::Null)
        }
        "scene3d_get" => {
            let n = node(args, 0)?;
            let engine = host.engine.borrow();
            if let Some(st) = engine.canvas_scenes.get(&n) {
                return Ok(Val::Str(st.canonical_json()));
            }
            if let Some(scene) = engine.display_list().scenes.as_ref().and_then(|s| s.get(n as u64)) {
                return Ok(Val::Str(scene_summary_json(scene)));
            }
            Ok(Val::Null)
        }
        "scene3d_set_camera" => {
            let n = node(args, 0)?;
            let json = str_of(args, 1);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_camera(n as u64, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_transform" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let json = str_of(args, 2);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_mesh_transform(n as u64, idx, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_instances" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let json = str_of(args, 2);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_mesh_instances(n as u64, idx, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_material" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let json = str_of(args, 2);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_mesh_material(n as u64, idx, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_visible" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let vis = args.get(2).map(|v| v.as_bool()).unwrap_or(true);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_mesh_visible(n as u64, idx, vis)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_add_mesh" => {
            let n = node(args, 0)?;
            let json = str_of(args, 1);
            let mut engine = host.engine.borrow_mut();
            let idx = engine.scenes_mut().add_mesh_json(n as u64, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Num(idx as f64))
        }
        "scene3d_set_light" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let json = str_of(args, 2);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_light(n as u64, idx, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_environment" => {
            let n = node(args, 0)?;
            let json = str_of(args, 1);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_environment(n as u64, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_post" => {
            let n = node(args, 0)?;
            let json = str_of(args, 1);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_post(n as u64, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_fog" => {
            let n = node(args, 0)?;
            let json = str_of(args, 1);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_fog(n as u64, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_volumetrics" | "scene3d_set_particles" => {
            let n = node(args, 0)?;
            let json = str_of(args, 1);
            let mut engine = host.engine.borrow_mut();
            let scenes = engine.scenes_mut();
            if op == "scene3d_set_particles" { scenes.set_particles(n as u64, &json)? } else { scenes.set_volumetrics(n as u64, &json)? }
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_motion" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let json = str_of(args, 2);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_mesh_motion(n as u64, idx, &json)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_step_view" => {
            let n = node(args, 0)?;
            let dt = num_arg(args, 1)? as f32;
            let mut engine = host.engine.borrow_mut();
            let changed = engine.scenes_mut().step_view(n as u64, dt)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Bool(changed))
        }
        "scene3d_raycast" => {
            let n = node(args, 0)?;
            let ox = num_arg(args, 1)? as f32;
            let oy = num_arg(args, 2)? as f32;
            let oz = num_arg(args, 3)? as f32;
            let dx = num_arg(args, 4)? as f32;
            let dy = num_arg(args, 5)? as f32;
            let dz = num_arg(args, 6)? as f32;
            let engine = host.engine.borrow();
            let hits = engine
                .display_list()
                .scenes
                .as_ref()
                .and_then(|s| s.get(n as u64))
                .map(|scene| scene.raycast_arr([ox, oy, oz], [dx, dy, dz]))
                .unwrap_or_default();
            Ok(Val::Str(hits_json(&hits)))
        }
        "scene3d_raycast_screen" => {
            let n = node(args, 0)?;
            let nx = num_arg(args, 1)? as f32;
            let ny = num_arg(args, 2)? as f32;
            let w = num_arg(args, 3)? as f32;
            let h = num_arg(args, 4)? as f32;
            let engine = host.engine.borrow();
            let hits = engine
                .display_list()
                .scenes
                .as_ref()
                .and_then(|s| s.get(n as u64))
                .map(|scene| scene.raycast_screen(nx, ny, w.max(1.0), h.max(1.0)))
                .unwrap_or_default();
            Ok(Val::Str(hits_json(&hits)))
        }
        "scene3d_texture" => {
            let id = num_arg(args, 0)? as u32;
            let payload = base64_decode(&str_of(args, 1)).ok_or_else(|| {
                "EncodingError: scene3d_texture payload is not valid base64".to_string()
            })?;
            let w = num_arg(args, 2)? as u32;
            let h = num_arg(args, 3)? as u32;
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_scene_texture(id, payload, w, h)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_texture_from_canvas" => {
            let id = num_arg(args, 0)? as u32;
            let canvas_node = node(args, 1)?;
            let (w, h, rgba) = {
                let engine = host.engine.borrow();
                let (w, h) = crate::canvas_ops::canvas_dims(&engine, canvas_node);
                if w == 0 || h == 0 {
                    return Err("InvalidStateError: source canvas has zero size".to_string());
                }
                let rgba = engine.canvases.with_canvas(canvas_node, w, h, |c| c.get_data(0, 0, w, h));
                (w, h, rgba)
            };
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_scene_texture(id, rgba, w, h)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_texture_remove" => {
            let id = num_arg(args, 0)? as u32;
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().remove_scene_texture(id);
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_hdri" => {
            let id = num_arg(args, 0)? as u32;
            let src = str_of(args, 1);
            let bytes = if let Some(rest) = src.strip_prefix("data:") {
                rest.split_once(',')
                    .filter(|(meta, _)| meta.ends_with(";base64"))
                    .and_then(|(_, data)| base64_decode(data))
                    .ok_or_else(|| "EncodingError: HDRI data: URL must be base64".to_string())?
            } else if !src.contains("://") {
                if let Some(asset) = host.engine.borrow().read_asset(&src) {
                    asset
                } else {
                    base64_decode(&src).ok_or_else(|| {
                        format!("NotFoundError: HDRI asset '{src}' not found and not valid base64")
                    })?
                }
            } else {
                return Err("NotSupportedError: load HDRI from an app asset, data: URL, or bytes".into());
            };
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_hdri(id, &bytes)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_remove_hdri" => {
            let id = num_arg(args, 0)? as u32;
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().remove_hdri(id);
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_register_shader" => {
            let id = num_arg(args, 0)? as u32;
            let wgsl = str_of(args, 1);
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().register_shader(id, wgsl)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_remove_shader" => {
            let id = num_arg(args, 0)? as u32;
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().remove_shader(id);
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_parent" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let raw_parent = args.get(2).and_then(|v| v.as_f64()).unwrap_or(-1.0);
            let parent = if raw_parent < 0.0 { None } else { Some(raw_parent as usize) };
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_mesh_parent(n as u64, idx, parent)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_set_morph_weights" => {
            let n = node(args, 0)?;
            let idx = num_arg(args, 1)? as usize;
            let json = str_of(args, 2);
            let weights: Vec<f32> = serde_json::from_str(&json)
                .map_err(|e| format!("TypeError: morph weights: {e}"))?;
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_morph_weights(n as u64, idx, weights)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_play_animation" => {
            let n = node(args, 0)?;
            let clip = str_of(args, 1);
            let looping = args.get(2).map(|v| v.as_bool()).unwrap_or(true);
            let speed = args.get(3).and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
            let mut engine = host.engine.borrow_mut();
            let idx = engine.scenes_mut().play_animation(n as u64, &clip, looping, speed)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Num(idx as f64))
        }
        "scene3d_stop_animation" => {
            let n = node(args, 0)?;
            let raw = args.get(1).and_then(|v| v.as_f64()).unwrap_or(-1.0);
            let clip_idx = if raw < 0.0 { None } else { Some(raw as usize) };
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().stop_animation(n as u64, clip_idx)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_step_animations" => {
            let n = node(args, 0)?;
            let dt = num_arg(args, 1)? as f32;
            let mut engine = host.engine.borrow_mut();
            let changed = engine.scenes_mut().step_animations(n as u64, dt)?;
            if changed {
                engine.doc.dirty.paint = true;
            }
            Ok(Val::Bool(changed))
        }
        "scene3d_list_animations" => {
            let n = node(args, 0)?;
            let engine = host.engine.borrow();
            let clips: Vec<serde_json::Value> = engine
                .display_list()
                .scenes
                .as_ref()
                .and_then(|s| s.get(n as u64))
                .map(|scene| {
                    scene
                        .animations
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            serde_json::json!({
                                "index": i,
                                "name": c.name,
                                "duration": c.duration,
                                "channels": c.channels.len(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(Val::Str(serde_json::Value::Array(clips).to_string()))
        }
        "scene3d_set_time" => {
            let n = node(args, 0)?;
            let t = num_arg(args, 1)? as f32;
            let mut engine = host.engine.borrow_mut();
            engine.scenes_mut().set_time(n as u64, t)?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        "scene3d_gltf" => {
            let n = node(args, 0)?;
            let src = str_of(args, 1);
            let desc = args.get(2).and_then(|v| v.as_str()).unwrap_or("{}");
            let bytes = load_gltf_bytes(host, n, &src)?;
            let loaded = rendrix_gfx::gltf::load(&bytes, desc)?;
            let mut engine = host.engine.borrow_mut();
            let json = engine.scenes_mut().upsert_gltf(n as u64, loaded)?;
            engine.canvas_scenes.remove(&n);
            engine.doc.dirty.paint = true;
            Ok(Val::Str(json))
        }
        // A model the scene's description has: source, name, transform.
        "scene3d_add_model" => {
            let n = node(args, 0)?;
            let (src, name) = (str_of(args, 1), str_of(args, 2));
            let place = transform_of(args.get(3).and_then(|v| v.as_str()).unwrap_or(""))?;
            Ok(Val::Num(add_model(host, n, &src, &name, place, true)? as f64))
        }
        // The `index`th model of the description: transform, or visibility.
        "scene3d_set_model" => {
            let n = node(args, 0)?;
            let index = num_arg(args, 1)? as usize;
            let mut engine = host.engine.borrow_mut();
            let root = engine.display_list().scenes.as_ref().and_then(|s| s.get(n as u64)).and_then(|s| s.models.get(index)).map(|m| m.root).ok_or("the scene has no such model")?;
            match args.get(2) {
                Some(Val::Bool(visible)) => engine.scenes_mut().set_mesh_visible(n as u64, root, *visible)?,
                other => engine.scenes_mut().set_mesh_transform(n as u64, root, other.and_then(|v| v.as_str()).unwrap_or("{}"))?,
            }
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        // The `index`th model of the description: clip ("" stops), loop, speed, fade.
        "scene3d_play_model" => {
            let n = node(args, 0)?;
            let index = num_arg(args, 1)? as usize;
            let (clip, looping) = (str_of(args, 2), args.get(3).map(|v| v.as_bool()).unwrap_or(true));
            let (speed, fade) = (num_arg(args, 4)? as f32, num_arg(args, 5)? as f32);
            let mut engine = host.engine.borrow_mut();
            let (id, clip) = {
                let model = engine.display_list().scenes.as_ref().and_then(|s| s.get(n as u64)).and_then(|s| s.models.get(index)).ok_or("the scene has no such model")?;
                (model.id, if clip.is_empty() { None } else { Some(model.clip(&clip)?) })
            };
            engine.scenes_mut().with_player(n as u64, id, |p, _| {
                match clip {
                    Some(clip) => p.play(clip, looping, speed, fade),
                    None => p.stop(fade),
                }
                Ok(())
            })?;
            engine.doc.dirty.paint = true;
            Ok(Val::Null)
        }
        _ => Err(format!("unknown native operation '{op}'")),
    }
}

/// Import a file unless the scene has it already, and add a copy of it.
pub fn add_model(host: &Host, n: u32, src: &str, name: &str, place: Transform, declared: bool) -> Result<u32, String> {
    let known = host.engine.borrow().display_list().scenes.as_ref().is_some_and(|s| s.has_template(n as u64, src));
    let loaded = if known { None } else { Some(rendrix_gfx::gltf::load(&load_gltf_bytes(host, n, src)?, "{}")?) };
    let mut engine = host.engine.borrow_mut();
    let scenes = engine.scenes_mut();
    if scenes.get(n as u64).is_none() {
        return Err("the element has no scene to add a model to".into());
    }
    if let Some(loaded) = loaded {
        scenes.add_template(n as u64, src, loaded)?;
    }
    let id = scenes.add_model(n as u64, src, Some(name).filter(|n| !n.is_empty()), rendrix_gfx::scene3d::mat4_from_trs(place.0, place.1, place.2), declared)?;
    engine.doc.dirty.paint = true;
    Ok(id)
}

/// Position, rotation in degrees around x, y and z, and scale.
pub type Transform = ([f32; 3], [f32; 3], [f32; 3]);

fn transform_of(json: &str) -> Result<Transform, String> {
    let v: serde_json::Value = if json.trim().is_empty() { serde_json::Value::Null } else { serde_json::from_str(json).map_err(|e| format!("transform: {e}"))? };
    let scale = match v.get("scale") {
        Some(serde_json::Value::Number(n)) => [n.as_f64().unwrap_or(1.0) as f32; 3],
        other => json_vec3(other, [1.0; 3]),
    };
    Ok((json_vec3(v.get("pos"), [0.0; 3]), json_vec3(v.get("rotEulerDeg").or_else(|| v.get("rot")), [0.0; 3]), scale))
}

fn json_vec3(v: Option<&serde_json::Value>, def: [f32; 3]) -> [f32; 3] {
    match v.and_then(|v| v.as_array()) {
        Some(a) if a.len() >= 3 => [
            a[0].as_f64().unwrap_or(def[0] as f64) as f32,
            a[1].as_f64().unwrap_or(def[1] as f64) as f32,
            a[2].as_f64().unwrap_or(def[2] as f64) as f32,
        ],
        _ => def,
    }
}

fn load_gltf_bytes(host: &Host, n: u32, src: &str) -> Result<Vec<u8>, String> {
    {
        let e = host.engine.borrow();
        if !e.doc.is_alive(n) || !is_gpu_host(&e, n) {
            return Err("NotSupportedError: glTF scenes need a GPU scene host (<rendrix-scene> or <canvas data-3d>)".to_string());
        }
    }
    if let Some(rest) = src.strip_prefix("data:") {
        rest.split_once(',')
            .filter(|(meta, _)| meta.ends_with(";base64"))
            .and_then(|(_, data)| base64_decode(data))
            .ok_or_else(|| "EncodingError: the glTF data: URL must be base64".to_string())
    } else if !src.contains("://") {
        host.engine
            .borrow()
            .read_asset(src)
            .ok_or_else(|| format!("NotFoundError: asset '{src}' is not one of the app's assets"))
    } else {
        Err("NotSupportedError: load glTF from an app asset or a data: URL".to_string())
    }
}

fn hits_json(hits: &[RaycastHit]) -> String {
    let arr: Vec<serde_json::Value> = hits
        .iter()
        .map(|h| {
            serde_json::json!({
                "meshIndex": h.mesh_index,
                "instanceIndex": h.instance_index,
                "distance": h.distance,
                "point": h.point,
                "normal": h.normal,
                "name": h.name,
            })
        })
        .collect();
    serde_json::Value::Array(arr).to_string()
}

fn scene_summary_json(s: &rendrix_gfx::scene3d::Scene) -> String {
    let meshes: Vec<serde_json::Value> = s
        .meshes
        .iter()
        .map(|m| {
            let kind = match &m.geometry {
                rendrix_gfx::scene3d::Geometry::Empty => "empty",
                rendrix_gfx::scene3d::Geometry::Box => "box",
                rendrix_gfx::scene3d::Geometry::Plane => "plane",
                rendrix_gfx::scene3d::Geometry::Sphere => "sphere",
                rendrix_gfx::scene3d::Geometry::Cylinder => "cylinder",
                rendrix_gfx::scene3d::Geometry::Cone => "cone",
                rendrix_gfx::scene3d::Geometry::Torus => "torus",
                rendrix_gfx::scene3d::Geometry::Capsule => "capsule",
                rendrix_gfx::scene3d::Geometry::Icosphere => "icosphere",
                rendrix_gfx::scene3d::Geometry::Tris { .. } => "tris",
            };
            serde_json::json!({
                "name": m.name,
                "geo": { "kind": kind },
                "material": {
                    "color": m.material.base_color,
                    "metal": m.material.metallic,
                    "rough": m.material.roughness,
                    "emissive": m.material.emissive,
                },
                "visible": m.visible,
            })
        })
        .collect();
    // Where the camera is now, orbit controls included.
    let camera = s.view_camera();
    serde_json::json!({
        "camera": {
            "fovY": camera.fov_y_deg,
            "near": camera.near,
            "far": camera.far,
            "position": camera.position.to_array(),
            "lookAt": camera.target.to_array(),
        },
        "meshes": meshes,
        "background": s.background,
        "time": s.time,
        "live": s.is_live(),
    })
    .to_string()
}

fn node(args: &[Val], i: usize) -> Result<u32, String> {
    args.get(i)
        .and_then(|v| v.as_f64())
        .map(|n| n as u32)
        .ok_or_else(|| format!("TypeError: scene op argument {i} must be a node id"))
}

fn num_arg(args: &[Val], i: usize) -> Result<f64, String> {
    args.get(i)
        .and_then(|v| v.as_f64())
        .ok_or_else(|| format!("TypeError: scene op argument {i} must be a number"))
}

fn str_of(args: &[Val], i: usize) -> String {
    args.get(i)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn upsert(host: &Host, n: u32, json: &str) -> Result<(), String> {
    let gpu = {
        let e = host.engine.borrow();
        let tag = e.doc.tag(n);
        if !e.doc.is_alive(n) || !matches!(tag, Some("canvas") | Some("rendrix-scene")) {
            return Err("InvalidStateError: scene host element is not in the document".to_string());
        }
        is_gpu_host(&e, n)
    };
    if gpu {
        // GPU scene host (<canvas data-3d> or <rendrix-scene>): parse directly into the full
        // PBR / HDR / shadows / environment / post-processing SceneStore without going through
        // the CPU software rasterizer schema.
        let mut engine = host.engine.borrow_mut();
        engine.scenes_mut().upsert_json(n as u64, json).map_err(|e| {
            if e.contains("geo.kind") || e.contains("verts") {
                format!("NotSupportedError: {e}")
            } else {
                e
            }
        })?;
        engine.canvas_scenes.remove(&n);
        engine.doc.dirty.paint = true;
        return Ok(());
    }
    // Plain <canvas> without `data-3d`: CPU software fallback + best-effort GPU sync.
    let scene = CanvasScene::parse(json)?;
    let mut engine = host.engine.borrow_mut();
    if let Err(e) = engine
        .scenes_mut()
        .upsert_json(n as u64, &scene.canonical_json())
    {
        engine.scenes_mut().remove(n as u64);
        eprintln!("[rendrix] GPU scene bridge rejected scene {n}: {e}");
    }
    engine.canvas_scenes.insert(n, scene);
    engine.doc.dirty.paint = true;
    Ok(())
}

fn size(engine: &Engine, node: u32) -> (u32, u32) {
    crate::canvas_ops::canvas_dims(engine, node)
}

/// Only visit CPU canvas scene hosts (skip GPU `<canvas data-3d>` hosts).
pub fn sync_scenes(engine: &mut Engine) {
    if engine.canvas_scenes.iter().any(|(&n, scene)| {
        engine.doc.tag(n) == Some("canvas")
            && !engine.doc.has_attr(n, "data-3d")
            && scene.dirty(size(engine, n))
            && engine.doc.is_connected(n)
    }) {
        engine.doc.dirty.paint = true;
    }
}

pub fn flush_scenes(engine: &Engine) {
    for (&n, scene) in &engine.canvas_scenes {
        if engine.doc.tag(n) == Some("canvas")
            && !engine.doc.has_attr(n, "data-3d")
            && engine.doc.is_connected(n)
        {
            scene.flush(&engine.canvases, n, size(engine, n));
        }
    }
}
