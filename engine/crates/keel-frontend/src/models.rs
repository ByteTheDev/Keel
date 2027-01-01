//! Live 3D scenes: imported models and their animation, copies, placement and the camera. These
//! run every frame in a game, so they go straight to the scene instead of through a description.

use crate::ffi::{float, number, string, text, unit};
use crate::objects::{self, slice};
use crate::{host_call, session};
use rendrix_gfx::scene3d::{mat4_from_trs, SceneStore};
use rendrix_gfx::models3d::Model;
use rendrix_host::Val;
use serde_json::Value;
use std::os::raw::c_char;

fn index(i: i64) -> Result<usize, String> {
    usize::try_from(i).map_err(|_| format!("there is no mesh {i}"))
}

fn finite(values: &[f64]) -> Result<(), String> {
    if values.iter().all(|v| v.is_finite()) { Ok(()) } else { Err("numbers must be finite".into()) }
}

fn node(selector: &str) -> Result<u32, String> {
    session(|s| s.app.query(selector).ok_or_else(|| format!("no element matches '{selector}'")))
}

/// Change the scene of the element matching `selector`.
unsafe fn change<T>(selector: *const c_char, f: impl FnOnce(&mut SceneStore, u64) -> Result<T, String>) -> Result<T, String> {
    let id = node(text(selector)?)? as u64;
    session(|s| {
        let mut e = s.engine.borrow_mut();
        let out = f(e.scenes_mut(), id)?;
        e.doc.dirty.paint = true;
        Ok(out)
    })
}

/// Look at the scene without making it draw again.
unsafe fn read<T>(selector: *const c_char, f: impl FnOnce(&SceneStore, u64) -> Result<T, String>) -> Result<T, String> {
    let id = node(text(selector)?)? as u64;
    session(|s| {
        let e = s.engine.borrow();
        let scenes = e.display_list().scenes.as_ref().filter(|s| s.get(id).is_some()).ok_or("the element has no scene")?;
        f(scenes, id)
    })
}

unsafe fn model<T>(selector: *const c_char, id: i64, f: impl FnOnce(&Model, &SceneStore, u64) -> Result<T, String>) -> Result<T, String> {
    read(selector, |s, scene| f(s.get(scene).ok_or("no scene")?.model(id as u32)?, s, scene))
}

/// Add a copy of a glTF or GLB file to a scene and return the model's id.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_add(selector: *const c_char, source: *const c_char, name: *const c_char, x: f64, y: f64, z: f64, turn: f64, scale: f64) -> i64 {
    number(|| {
        let (selector, source, name) = (text(selector)?, text(source)?, text(name)?);
        finite(&[x, y, z, turn, scale])?;
        let node = node(selector)?;
        let place = ([x, y, z].map(|v| v as f32), [0.0, turn as f32, 0.0], [scale as f32; 3]);
        session(|s| rendrix_host::scene3d::add_model(&s.app.host.borrow(), node, source, name, place, false)).map(i64::from)
    })
}

/// The model called `name`, or the `at`th one when `name` is empty.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_find(selector: *const c_char, name: *const c_char, at: i64) -> i64 {
    number(|| {
        let name = text(name)?;
        read(selector, |s, scene| {
            let models = &s.get(scene).ok_or("no scene")?.models;
            let found = if name.is_empty() { models.get(index(at)?) } else { models.iter().find(|m| m.name.as_deref() == Some(name)) };
            found.map(|m| m.id as i64).ok_or_else(|| if name.is_empty() { format!("the scene has {} models", models.len()) } else { format!("no model is called '{name}'") })
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_count(selector: *const c_char) -> i64 {
    number(|| read(selector, |s, scene| Ok(s.get(scene).map_or(0, |s| s.models.len()) as i64)))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_remove(selector: *const c_char, id: i64) -> i64 {
    unit(|| change(selector, |s, scene| s.remove_model(scene, id as u32)))
}

/// The mesh index of a node of the model's file, or of the whole model when `name` is empty.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_node(selector: *const c_char, id: i64, name: *const c_char) -> i64 {
    number(|| {
        let name = text(name)?;
        model(selector, id, |m, s, scene| {
            if name.is_empty() {
                return Ok(m.root as i64);
            }
            let meshes = &s.get(scene).ok_or("no scene")?.meshes;
            m.nodes.iter().find(|n| meshes[**n].name.as_deref() == Some(name)).map(|n| *n as i64).ok_or_else(|| format!("the model has no node '{name}'"))
        })
    })
}

/// Fade to a clip, or to the rest pose when `clip` is empty.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_play(selector: *const c_char, id: i64, clip: *const c_char, looping: bool, speed: f64, fade: f64) -> i64 {
    unit(|| {
        finite(&[speed, fade])?;
        let name = text(clip)?;
        let clip = if name.is_empty() { None } else { Some(model(selector, id, |m, _, _| m.clip(name))?) };
        change(selector, |s, scene| {
            s.with_player(scene, id as u32, |p, _| {
                match clip {
                    Some(clip) => p.play(clip, looping, speed as f32, fade as f32),
                    None => p.stop(fade as f32),
                }
                Ok(())
            })
        })
    })
}

/// `what`: 0 speed of all the model's clips, 1 moment of the current clip in seconds.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_set(selector: *const c_char, id: i64, what: i64, value: f64) -> i64 {
    unit(|| {
        finite(&[value])?;
        change(selector, |s, scene| {
            s.with_player(scene, id as u32, |p, _| {
                match what {
                    0 => p.speed = value as f32,
                    1 => p.seek(value as f32),
                    _ => return Err("unknown model setting".into()),
                }
                Ok(())
            })
        })
    })
}

/// Let states and rules choose the clips from now on.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_animator(selector: *const c_char, id: i64, spec: i64, fade: f64) -> i64 {
    unit(|| {
        finite(&[fade])?;
        let json = objects::spec(spec, |s| Value::Object(s.clone()).to_string())?;
        change(selector, |s, scene| {
            s.with_player(scene, id as u32, |p, clips| {
                p.run(rendrix_gfx::models3d::Machine::parse(&json, clips)?.into(), clips, fade as f32);
                Ok(())
            })
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_param(selector: *const c_char, id: i64, name: *const c_char, value: f64) -> i64 {
    unit(|| {
        finite(&[value])?;
        let name = text(name)?;
        change(selector, |s, scene| s.with_player(scene, id as u32, |p, _| p.set_param(name, value as f32)))
    })
}

/// `what`: 0 the animator's state, 1 the newest clip, 2 the model's name.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_text(selector: *const c_char, id: i64, what: i64) -> *const c_char {
    string(|| {
        model(selector, id, |m, _, _| {
            Ok(match what {
                0 => m.player.state().unwrap_or_default().to_string(),
                1 => m.player.playing(&m.clips).clip,
                2 => m.name.clone().unwrap_or_default(),
                _ => return Err("unknown model text".into()),
            })
        })
    })
}

/// About the newest clip. `what`: 0 time, 1 duration, 2 how far it has faded in, 3 whether it ended.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_num(selector: *const c_char, id: i64, what: i64) -> f64 {
    float(|| {
        model(selector, id, |m, _, _| {
            let p = m.player.playing(&m.clips);
            Ok(match what {
                0 => p.time as f64,
                1 => p.duration as f64,
                2 => p.weight as f64,
                3 => p.ended as u8 as f64,
                _ => return Err("unknown model number".into()),
            })
        })
    })
}

/// How many clips a model has, or the scene itself when `id` is 0.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_clip_count(selector: *const c_char, id: i64) -> i64 {
    number(|| clips(selector, id, |c| Ok(c.len() as i64)))
}

type Clips = [std::sync::Arc<rendrix_gfx::scene3d::AnimationClip>];

unsafe fn clips<T>(selector: *const c_char, id: i64, f: impl FnOnce(&Clips) -> Result<T, String>) -> Result<T, String> {
    read(selector, |s, scene| {
        let s = s.get(scene).ok_or("no scene")?;
        f(if id == 0 { &s.animations } else { &s.model(id as u32)?.clips })
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_clip_name(selector: *const c_char, id: i64, at: i64) -> *const c_char {
    string(|| clips(selector, id, |c| Ok(c.get(index(at)?).ok_or("no such clip")?.name.clone())))
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_clip_duration(selector: *const c_char, id: i64, at: i64) -> f64 {
    float(|| clips(selector, id, |c| Ok(c.get(index(at)?).ok_or("no such clip")?.duration as f64)))
}

/// Set the morph weights of a model's nodes called `name`, or of all that have any when it is empty.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_model_morph(selector: *const c_char, id: i64, name: *const c_char, weights: *const f64, len: i64) -> i64 {
    unit(|| {
        let name = text(name)?;
        let weights = morph_weights(weights, len)?;
        let nodes: Vec<usize> = model(selector, id, |m, s, scene| {
            let meshes = &s.get(scene).ok_or("no scene")?.meshes;
            Ok(m.nodes.iter().copied().filter(|n| meshes[*n].geometry.morph_count() > 0 && (name.is_empty() || meshes[*n].name.as_deref() == Some(name))).collect())
        })?;
        if nodes.is_empty() {
            return Err(if name.is_empty() { "the model has no morph targets".into() } else { format!("no node '{name}' with morph targets") });
        }
        change(selector, |s, scene| nodes.iter().try_for_each(|n| s.set_morph_weights(scene, *n, weights.clone())))
    })
}

unsafe fn morph_weights(weights: *const f64, len: i64) -> Result<Vec<f32>, String> {
    let weights = slice(weights, len)?;
    finite(weights)?;
    Ok(weights.iter().map(|w| *w as f32).collect())
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_morph(selector: *const c_char, mesh: i64, weights: *const f64, len: i64) -> i64 {
    unit(|| {
        let (mesh, weights) = (index(mesh)?, morph_weights(weights, len)?);
        change(selector, |s, scene| {
            if s.get(scene).and_then(|s| s.meshes.get(mesh)).is_some_and(|m| m.geometry.morph_count() == 0) {
                return Err(format!("mesh {mesh} has no morph targets"));
            }
            s.set_morph_weights(scene, mesh, weights)
        })
    })
}

/// Play one of the scene's own clips, by name.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_play_clip(selector: *const c_char, clip: *const c_char, looping: bool, speed: f64) -> i64 {
    unit(|| {
        finite(&[speed])?;
        let node = Val::Num(node(text(selector)?)? as f64);
        host_call("scene3d_play_animation", &[node, text(clip)?.into(), Val::Bool(looping), Val::Num(speed)]).map(drop)
    })
}

/// The index of the first mesh called `name`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_find(selector: *const c_char, name: *const c_char) -> i64 {
    number(|| {
        let name = text(name)?;
        read(selector, |s, scene| s.get(scene).and_then(|s| s.meshes.iter().position(|m| m.name.as_deref() == Some(name))).map(|i| i as i64).ok_or_else(|| format!("no mesh is called '{name}'")))
    })
}

/// Hang a mesh on another, or on nothing when `parent` is below 0.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_parent(selector: *const c_char, mesh: i64, parent: i64) -> i64 {
    unit(|| {
        let mesh = index(mesh)?;
        change(selector, |s, scene| s.set_mesh_parent(scene, mesh, usize::try_from(parent).ok()))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_remove(selector: *const c_char, mesh: i64) -> i64 {
    unit(|| {
        let mesh = index(mesh)?;
        change(selector, |s, scene| s.remove_mesh(scene, mesh))
    })
}

/// Place many meshes at once: seven numbers each, a position and a quaternion (x, y, z, w).
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_poses(selector: *const c_char, meshes: *const i64, count: i64, poses: *const f64, len: i64) -> i64 {
    unit(|| {
        let (meshes, poses) = (slice(meshes, count)?, slice(poses, len)?);
        // Nothing moved: nothing to draw again.
        if meshes.is_empty() && poses.is_empty() {
            return Ok(());
        }
        change(selector, |s, scene| s.set_poses(scene, meshes, poses))
    })
}

/// Place every copy of a mesh, seven numbers each.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_copies(selector: *const c_char, mesh: i64, poses: *const f64, len: i64) -> i64 {
    unit(|| {
        let (mesh, poses) = (index(mesh)?, slice(poses, len)?);
        change(selector, |s, scene| s.set_instance_poses(scene, mesh, poses))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_copy_add(selector: *const c_char, mesh: i64, x: f64, y: f64, z: f64, sx: f64, sy: f64, sz: f64) -> i64 {
    number(|| {
        finite(&[x, y, z, sx, sy, sz])?;
        let mesh = index(mesh)?;
        let place = mat4_from_trs([x, y, z].map(|v| v as f32), [0.0; 3], [sx, sy, sz].map(|v| v as f32));
        change(selector, |s, scene| s.add_instance(scene, mesh, place)).map(|i| i as i64)
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_copy_remove(selector: *const c_char, mesh: i64, copy: i64) -> i64 {
    unit(|| {
        let (mesh, copy) = (index(mesh)?, index(copy)?);
        change(selector, |s, scene| s.remove_instance(scene, mesh, copy))
    })
}

/// How many times a mesh is drawn.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_copy_count(selector: *const c_char, mesh: i64) -> i64 {
    number(|| {
        let mesh = index(mesh)?;
        read(selector, |s, scene| s.get(scene).and_then(|s| s.meshes.get(mesh)).map(|m| m.instances.len().max(1) as i64).ok_or_else(|| format!("there is no mesh {mesh}")))
    })
}

#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_look(selector: *const c_char, px: f64, py: f64, pz: f64, lx: f64, ly: f64, lz: f64) -> i64 {
    unit(|| change(selector, |s, scene| s.look(scene, [px, py, pz], [lx, ly, lz])))
}

/// Where a mesh is in the world, with its parents and animation: seven numbers into `out`.
#[no_mangle]
pub unsafe extern "C" fn keel_ui_scene_world(selector: *const c_char, mesh: i64, out: *mut f64, len: i64) -> i64 {
    unit(|| {
        let mesh = index(mesh)?;
        if out.is_null() || len != rendrix_gfx::models3d::POSE as i64 {
            return Err("a pose is seven numbers".into());
        }
        let pose = read(selector, |s, scene| s.world_pose(scene, mesh))?;
        std::ptr::copy_nonoverlapping(pose.as_ptr(), out, pose.len());
        Ok(())
    })
}
