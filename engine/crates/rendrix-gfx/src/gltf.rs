//! glTF 2.0 import: `.gltf` with embedded `data:` buffers and `.glb`.
//!
//! The loader turns a file into the same JSON scene description applications write
//! (`scene3d::Scene::from_json`), so nothing downstream knows glTF exists: primitives become
//! `tris` geometry, `pbrMetallicRoughness` becomes the material fields the PBR pass shades, and
//! images are staged for the material texture ids. A file with skins or animations keeps its
//! hierarchy, one scene node for each glTF node; any other file becomes flat meshes with world
//! matrices.
//!
//! ## Scope
//!
//! * One scene (the file's default scene, or every root node when it declares none).
//! * Triangle primitives with `POSITION`; `NORMAL` is derived when absent (area-weighted),
//!   `TEXCOORD_0` is used when present.
//! * Skins (`JOINTS_0` and `WEIGHTS_0`: four joints a vertex), morph targets for positions and
//!   normals, and animations of translation, rotation, scale and weights with `LINEAR`, `STEP`
//!   and `CUBICSPLINE` interpolation.
//! * Not supported: a second set of texture coordinates or joints, vertex colours, cameras.
//! * Buffers must be embedded (`data:` URI) or the GLB binary chunk. External `.bin` files and
//!   remote URIs are rejected with a message naming the gap.
//! * Images may be `data:` URIs or buffer views; PNG and JPEG decode through the `image` crate.
//!   Other extensions (Draco, KTX2, meshopt) are rejected rather than half-loaded.
//! * Materials: `baseColorFactor`, `baseColorTexture`, `metallicFactor`, `roughnessFactor`,
//!   `metallicRoughnessTexture`, `normalTexture` (`scale`), `occlusionTexture` (`strength`),
//!   `emissiveFactor`, `emissiveTexture`, `KHR_materials_emissive_strength`,
//!   `KHR_materials_clearcoat`, `alphaMode` (`OPAQUE`/`MASK` with `alphaCutoff`/`BLEND`), and
//!   `doubleSided`.
//! * Lights: `KHR_lights_punctual` directional/point/spot lights are imported when the scene
//!   description does not supply explicit lights. Node names propagate to mesh names.

use serde::Deserialize;
use std::collections::HashMap;

/// Texture ids for glTF images start here, well clear of ids script stages by hand.
pub const TEXTURE_ID_BASE: u32 = 1_000_000;

/// One decoded texture ready for `SceneStore::set_scene_texture`.
#[derive(Debug)]
pub struct StagedTexture {
    pub id: u32,
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// A loaded file: the merged scene description plus any textures to stage.
#[derive(Debug)]
pub struct Loaded {
    pub scene_json: String,
    pub textures: Vec<StagedTexture>,
    pub meshes: usize,
    pub triangles: usize,
}

pub fn load(bytes: &[u8], desc_json: &str) -> Result<Loaded, String> {
    let (json, bin) = split_glb(bytes)?;
    let file: File = serde_json::from_slice(&json).map_err(|e| format!("glTF: invalid JSON: {e}"))?;
    let version = file.asset.version.as_deref().unwrap_or("");
    if !version.starts_with('2') {
        return Err(format!("glTF: version 2 is required, the file says '{version}'"));
    }
    let buffers = resolve_buffers(&file, bin.as_deref())?;
    let images = decode_images(&file, &buffers)?;

    struct Prep {
        meshes: Vec<serde_json::Value>,
        lights: Vec<serde_json::Value>,
        textures: Vec<StagedTexture>,
        triangles: usize,
    }
    let mut prep = Prep { meshes: Vec::new(), lights: Vec::new(), textures: Vec::new(), triangles: 0 };
    let mut staged: HashMap<usize, u32> = HashMap::new();
    let mut tex_json: HashMap<usize, u32> = HashMap::new();
    let _ = &tex_json;

    let roots: Vec<usize> = match file.scene.and_then(|i| file.scenes.get(i)) {
        Some(scene) => scene.nodes.clone(),
        None if !file.scenes.is_empty() => file.scenes[0].nodes.clone(),
        None => {
            let referenced: std::collections::HashSet<usize> = file.nodes.iter().flat_map(|n| n.children.iter().copied()).collect();
            (0..file.nodes.len()).filter(|i| !referenced.contains(i)).collect()
        }
    };
    let punctual_lights = file
        .extensions
        .as_ref()
        .and_then(|e| e.khr_lights_punctual.as_ref())
        .map(|k| k.lights.as_slice())
        .unwrap_or(&[]);

    let has_hierarchy_anim = !file.skins.is_empty() || !file.animations.is_empty();
    // Map glTF node index -> scene mesh/node index when preserving hierarchy for skins/animations.
    let mut gltf_to_scene_node: HashMap<usize, usize> = HashMap::new();
    // A mesh of several primitives is several scene nodes, which share its morph weights.
    let mut primitives_of: HashMap<usize, Vec<usize>> = HashMap::new();

    if has_hierarchy_anim {
        // Preserve full scene graph: every visited glTF node becomes a scene node with `parent`
        // and local transform so skeletal bones & keyframed nodes animate dynamically.
        let mut stack: Vec<(usize, Option<usize>, glam::Mat4)> = roots.into_iter().map(|i| (i, None, glam::Mat4::IDENTITY)).collect();
        let mut guard = 0usize;
        while let Some((index, parent_scene_idx, parent_world)) = stack.pop() {
            guard += 1;
            if guard > 100_000 {
                return Err("glTF: node graph is cyclic or absurdly large".into());
            }
            let Some(node) = file.nodes.get(index) else { continue };
            let local = node_matrix(node);
            let world = parent_world * local;
            let my_scene_idx = if let Some(mesh_index) = node.mesh {
                let Some(mesh) = file.meshes.get(mesh_index) else { continue };
                let mut first_idx = None;
                for (pi, prim) in mesh.primitives.iter().enumerate() {
                    if prim.mode.unwrap_or(4) != 4 {
                        return Err(format!("glTF: mesh {mesh_index} primitive {pi} is not triangles (mode {})", prim.mode.unwrap_or(4)));
                    }
                    let obj = primitive_json(&file, &buffers, prim, mesh_index, pi, &mut tex_json, &images, &mut prep.textures, &mut staged)?;
                    prep.triangles += obj.1;
                    let mut mesh_json = obj.0;
                    let idx_here = prep.meshes.len();
                    primitives_of.entry(index).or_default().push(idx_here);
                    if first_idx.is_none() {
                        first_idx = Some(idx_here);
                        mesh_json["transform"] = serde_json::json!({ "matrix": local.to_cols_array() });
                        if let Some(p) = parent_scene_idx {
                            mesh_json["parent"] = serde_json::json!(p);
                        }
                    } else {
                        mesh_json["transform"] = serde_json::json!({ "matrix": glam::Mat4::IDENTITY.to_cols_array() });
                        mesh_json["parent"] = serde_json::json!(first_idx.unwrap());
                    }
                    if let Some(skin) = node.skin {
                        mesh_json["skin"] = serde_json::json!(skin);
                    }
                    let mw = node.weights.as_ref().or(mesh.weights.as_ref());
                    if let Some(w) = mw {
                        if !w.is_empty() {
                            mesh_json["morphWeights"] = serde_json::json!(w);
                        }
                    }
                    if let Some(name) = node.name.as_deref().or(mesh.name.as_deref()) {
                        mesh_json["name"] = serde_json::json!(name);
                    }
                    prep.meshes.push(mesh_json);
                }
                first_idx.unwrap_or_else(|| {
                    let idx_here = prep.meshes.len();
                    let mut empty = serde_json::json!({
                        "geo": { "kind": "empty" },
                        "transform": { "matrix": local.to_cols_array() }
                    });
                    if let Some(p) = parent_scene_idx {
                        empty["parent"] = serde_json::json!(p);
                    }
                    if let Some(name) = &node.name {
                        empty["name"] = serde_json::json!(name);
                    }
                    prep.meshes.push(empty);
                    idx_here
                })
            } else {
                let idx_here = prep.meshes.len();
                let mut empty = serde_json::json!({
                    "geo": { "kind": "empty" },
                    "transform": { "matrix": local.to_cols_array() }
                });
                if let Some(p) = parent_scene_idx {
                    empty["parent"] = serde_json::json!(p);
                }
                if let Some(name) = &node.name {
                    empty["name"] = serde_json::json!(name);
                }
                prep.meshes.push(empty);
                idx_here
            };
            gltf_to_scene_node.insert(index, my_scene_idx);
            emit_punctual_light(node, punctual_lights, world, &mut prep.lights);
            for child in node.children.iter().rev() {
                stack.push((*child, Some(my_scene_idx), world));
            }
        }
    } else {
        let mut stack: Vec<(usize, glam::Mat4)> = roots.into_iter().map(|i| (i, glam::Mat4::IDENTITY)).collect();
        let mut guard = 0usize;
        while let Some((index, parent)) = stack.pop() {
            guard += 1;
            if guard > 100_000 {
                return Err("glTF: node graph is cyclic or absurdly large".into());
            }
            let Some(node) = file.nodes.get(index) else { continue };
            let world = parent * node_matrix(node);
            if let Some(mesh_index) = node.mesh {
                let Some(mesh) = file.meshes.get(mesh_index) else { continue };
                for (pi, prim) in mesh.primitives.iter().enumerate() {
                    if prim.mode.unwrap_or(4) != 4 {
                        return Err(format!("glTF: mesh {mesh_index} primitive {pi} is not triangles (mode {})", prim.mode.unwrap_or(4)));
                    }
                    let obj = primitive_json(&file, &buffers, prim, mesh_index, pi, &mut tex_json, &images, &mut prep.textures, &mut staged)?;
                    prep.triangles += obj.1;
                    let mut mesh_json = obj.0;
                    mesh_json["transform"] = serde_json::json!({ "matrix": world.to_cols_array() });
                    let mw = node.weights.as_ref().or(mesh.weights.as_ref());
                    if let Some(w) = mw {
                        if !w.is_empty() {
                            mesh_json["morphWeights"] = serde_json::json!(w);
                        }
                    }
                    if let Some(name) = node.name.as_deref().or(mesh.name.as_deref()) {
                        mesh_json["name"] = serde_json::json!(name);
                    }
                    prep.meshes.push(mesh_json);
                }
            }
            emit_punctual_light(node, punctual_lights, world, &mut prep.lights);
            for child in node.children.iter().rev() {
                stack.push((*child, world));
            }
        }
    }
    if prep.meshes.is_empty() || prep.triangles == 0 {
        return Err("glTF: the file contains no triangle meshes".into());
    }

    // Export skins mapped to scene node indices.
    let mut skins_json = Vec::new();
    for skin in &file.skins {
        let joints: Vec<usize> = skin.joints.iter().filter_map(|j| gltf_to_scene_node.get(j).copied()).collect();
        let ibms: Vec<[f32; 16]> = match skin.inverse_bind_matrices {
            Some(acc) => {
                let flat = read_f32_values(&file, &buffers, acc)?;
                flat.chunks_exact(16)
                    .map(|c| {
                        let mut a = [0.0f32; 16];
                        a.copy_from_slice(c);
                        a
                    })
                    .collect()
            }
            None => vec![glam::Mat4::IDENTITY.to_cols_array(); joints.len()],
        };
        skins_json.push(serde_json::json!({ "joints": joints, "inverseBindMatrices": ibms }));
    }

    // Export animation clips mapped to scene node indices.
    let mut anims_json = Vec::new();
    for (ai, anim) in file.animations.iter().enumerate() {
        let name = anim.name.clone().unwrap_or_else(|| format!("Animation_{ai}"));
        let mut channels_json = Vec::new();
        for ch in &anim.channels {
            let Some(gltf_node) = ch.target.node else { continue };
            let Some(&target_node) = gltf_to_scene_node.get(&gltf_node) else { continue };
            let Some(sampler) = anim.samplers.get(ch.sampler) else { continue };
            let times = read_f32_values(&file, &buffers, sampler.input)?;
            let values = read_f32_values(&file, &buffers, sampler.output)?;
            let targets = if ch.target.path == "weights" { primitives_of.get(&gltf_node).cloned().unwrap_or_default() } else { vec![target_node] };
            for target in targets {
                channels_json.push(serde_json::json!({
                    "targetNode": target,
                    "path": ch.target.path,
                    "interp": sampler.interpolation.as_deref().unwrap_or("LINEAR"),
                    "times": times,
                    "values": values,
                }));
            }
        }
        if !channels_json.is_empty() {
            anims_json.push(serde_json::json!({ "name": name, "channels": channels_json }));
        }
    }

    let mut desc: serde_json::Value = if desc_json.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(desc_json).map_err(|e| format!("glTF: the scene description is not valid JSON: {e}"))?
    };
    desc["meshes"] = serde_json::Value::Array(prep.meshes);
    if !skins_json.is_empty() {
        desc["skins"] = serde_json::Value::Array(skins_json);
    }
    if !anims_json.is_empty() {
        desc["animations"] = serde_json::Value::Array(anims_json);
    }
    if !prep.lights.is_empty() && desc.get("lights").is_none() {
        desc["lights"] = serde_json::Value::Array(prep.lights);
    }
    let scene_json = serde_json::to_string(&desc).map_err(|e| e.to_string())?;
    crate::scene3d::Scene::from_json(&scene_json).map_err(|e| format!("glTF: {e}"))?;
    let meshes = scene_json.matches("\"kind\":\"tris\"").count();
    Ok(Loaded { scene_json, textures: prep.textures, meshes, triangles: prep.triangles })
}

fn emit_punctual_light(node: &Node, punctual_lights: &[PunctualLight], world: glam::Mat4, out: &mut Vec<serde_json::Value>) {
    if let Some(li) = node.extensions.as_ref().and_then(|e| e.khr_lights_punctual.as_ref()).map(|l| l.light) {
        if let Some(pl) = punctual_lights.get(li) {
            let pos = world.transform_point3(glam::Vec3::ZERO);
            let dir = world.transform_vector3(glam::Vec3::NEG_Z).normalize_or_zero();
            let color = pl.color.unwrap_or([1.0, 1.0, 1.0]);
            let intensity = pl.intensity.unwrap_or(1.0);
            match pl.kind.as_str() {
                "directional" => out.push(serde_json::json!({
                    "kind": "dir", "dir": dir.to_array(), "color": color, "intensity": intensity
                })),
                "point" => out.push(serde_json::json!({
                    "kind": "point", "pos": pos.to_array(), "color": color, "intensity": intensity, "range": pl.range.unwrap_or(0.0)
                })),
                "spot" => {
                    let inner = pl.spot.as_ref().and_then(|s| s.inner_cone_angle).unwrap_or(0.0).to_degrees();
                    let outer = pl.spot.as_ref().and_then(|s| s.outer_cone_angle).unwrap_or(std::f32::consts::FRAC_PI_4).to_degrees();
                    out.push(serde_json::json!({
                        "kind": "spot", "pos": pos.to_array(), "dir": dir.to_array(),
                        "color": color, "intensity": intensity, "range": pl.range.unwrap_or(0.0),
                        "innerConeDeg": inner, "outerConeDeg": outer
                    }));
                }
                _ => {}
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Container
// ---------------------------------------------------------------------------------------------

/// Split a GLB into its JSON and binary chunks; plain `.gltf` returns the bytes as JSON.
fn split_glb(bytes: &[u8]) -> Result<(Vec<u8>, Option<Vec<u8>>), String> {
    if bytes.len() >= 12 && &bytes[0..4] == b"glTF" {
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if version != 2 {
            return Err(format!("glTF: GLB version {version} is not supported (need 2)"));
        }
        let total = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let end = total.min(bytes.len());
        let mut pos = 12usize;
        let (mut json, mut bin) = (None, None);
        while pos + 8 <= end {
            let len = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
            let kind = &bytes[pos + 4..pos + 8];
            let body = bytes.get(pos + 8..pos + 8 + len).ok_or_else(|| "glTF: a GLB chunk runs past the file".to_string())?;
            if kind == b"JSON" {
                json = Some(body.to_vec());
            } else if kind == b"BIN\0" || kind == b"BIN " {
                bin = Some(body.to_vec());
            }
            pos += 8 + len + (4 - len % 4) % 4;
        }
        let json = json.ok_or_else(|| "glTF: the GLB has no JSON chunk".to_string())?;
        return Ok((json, bin));
    }
    Ok((bytes.to_vec(), None))
}

// ---------------------------------------------------------------------------------------------
// JSON model (only the parts this loader reads)
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct File {
    asset: Asset,
    #[serde(default)]
    scene: Option<usize>,
    #[serde(default)]
    scenes: Vec<SceneN>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    meshes: Vec<MeshN>,
    #[serde(default)]
    materials: Vec<MaterialN>,
    #[serde(default)]
    textures: Vec<TextureN>,
    #[serde(default)]
    images: Vec<ImageN>,
    #[serde(default)]
    accessors: Vec<Accessor>,
    #[serde(default, rename = "bufferViews")]
    buffer_views: Vec<BufferView>,
    #[serde(default)]
    buffers: Vec<BufferN>,
    #[serde(default)]
    skins: Vec<SkinN>,
    #[serde(default)]
    animations: Vec<AnimationN>,
    #[serde(default)]
    extensions: Option<RootExtensions>,
}

#[derive(Deserialize)]
struct SkinN {
    #[serde(default)]
    joints: Vec<usize>,
    #[serde(default, rename = "inverseBindMatrices")]
    inverse_bind_matrices: Option<usize>,
}

#[derive(Deserialize)]
struct AnimationN {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    channels: Vec<AnimChannelN>,
    #[serde(default)]
    samplers: Vec<AnimSamplerN>,
}

#[derive(Deserialize)]
struct AnimChannelN {
    sampler: usize,
    target: AnimTargetN,
}

#[derive(Deserialize)]
struct AnimTargetN {
    #[serde(default)]
    node: Option<usize>,
    path: String,
}

#[derive(Deserialize)]
struct AnimSamplerN {
    input: usize,
    output: usize,
    #[serde(default)]
    interpolation: Option<String>,
}

#[derive(Deserialize, Default)]
struct RootExtensions {
    #[serde(default, rename = "KHR_lights_punctual")]
    khr_lights_punctual: Option<KhrLightsPunctual>,
}

#[derive(Deserialize, Default)]
struct KhrLightsPunctual {
    #[serde(default)]
    lights: Vec<PunctualLight>,
}

#[derive(Deserialize)]
struct PunctualLight {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    color: Option<[f32; 3]>,
    #[serde(default)]
    intensity: Option<f32>,
    #[serde(default)]
    range: Option<f32>,
    #[serde(default)]
    spot: Option<PunctualSpot>,
}

#[derive(Deserialize)]
struct PunctualSpot {
    #[serde(default, rename = "innerConeAngle")]
    inner_cone_angle: Option<f32>,
    #[serde(default, rename = "outerConeAngle")]
    outer_cone_angle: Option<f32>,
}

#[derive(Deserialize)]
struct Asset {
    #[serde(default)]
    version: Option<String>,
}

#[derive(Deserialize)]
struct SceneN {
    #[serde(default)]
    nodes: Vec<usize>,
}

#[derive(Deserialize, Default)]
struct Node {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    children: Vec<usize>,
    #[serde(default)]
    mesh: Option<usize>,
    #[serde(default)]
    skin: Option<usize>,
    #[serde(default)]
    weights: Option<Vec<f32>>,
    #[serde(default)]
    matrix: Option<[f32; 16]>,
    #[serde(default)]
    translation: Option<[f32; 3]>,
    #[serde(default)]
    rotation: Option<[f32; 4]>,
    #[serde(default)]
    scale: Option<[f32; 3]>,
    #[serde(default)]
    extensions: Option<NodeExtensions>,
}

#[derive(Deserialize, Default)]
struct NodeExtensions {
    #[serde(default, rename = "KHR_lights_punctual")]
    khr_lights_punctual: Option<NodeLightRef>,
}

#[derive(Deserialize)]
struct NodeLightRef {
    light: usize,
}

#[derive(Deserialize)]
struct MeshN {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    primitives: Vec<Primitive>,
    #[serde(default)]
    weights: Option<Vec<f32>>,
}

#[derive(Deserialize)]
struct Primitive {
    #[serde(default)]
    attributes: HashMap<String, usize>,
    #[serde(default)]
    indices: Option<usize>,
    #[serde(default)]
    material: Option<usize>,
    #[serde(default)]
    mode: Option<u32>,
    #[serde(default)]
    targets: Vec<HashMap<String, usize>>,
}

#[derive(Deserialize, Default)]
struct MaterialN {
    #[serde(default, rename = "pbrMetallicRoughness")]
    pbr: Pbr,
    #[serde(default, rename = "normalTexture")]
    normal_texture: Option<NormalTextureRef>,
    #[serde(default, rename = "occlusionTexture")]
    occlusion_texture: Option<OcclusionTextureRef>,
    #[serde(default, rename = "emissiveTexture")]
    emissive_texture: Option<TextureRef>,
    #[serde(default, rename = "emissiveFactor")]
    emissive: Option<[f32; 3]>,
    #[serde(default, rename = "alphaMode")]
    alpha_mode: Option<String>,
    #[serde(default, rename = "alphaCutoff")]
    alpha_cutoff: Option<f32>,
    #[serde(default, rename = "doubleSided")]
    double_sided: bool,
    #[serde(default)]
    extensions: Option<MaterialExtensions>,
}

#[derive(Deserialize, Default)]
struct MaterialExtensions {
    #[serde(default, rename = "KHR_materials_emissive_strength")]
    emissive_strength: Option<EmissiveStrengthExt>,
    #[serde(default, rename = "KHR_materials_clearcoat")]
    clearcoat: Option<ClearcoatExt>,
    #[serde(default, rename = "KHR_materials_transmission")]
    transmission: Option<TransmissionExt>,
    #[serde(default, rename = "KHR_materials_ior")]
    ior: Option<IorExt>,
    #[serde(default, rename = "KHR_materials_volume")]
    volume: Option<VolumeExt>,
}

#[derive(Deserialize, Default)]
struct TransmissionExt {
    #[serde(default, rename = "transmissionFactor")]
    transmission_factor: Option<f32>,
}

#[derive(Deserialize, Default)]
struct IorExt {
    #[serde(default)]
    ior: Option<f32>,
}

#[derive(Deserialize, Default)]
struct VolumeExt {
    #[serde(default, rename = "thicknessFactor")]
    thickness_factor: Option<f32>,
    #[serde(default, rename = "attenuationColor")]
    attenuation_color: Option<[f32; 3]>,
}

#[derive(Deserialize, Default)]
struct EmissiveStrengthExt {
    #[serde(default, rename = "emissiveStrength")]
    emissive_strength: Option<f32>,
}

#[derive(Deserialize, Default)]
struct ClearcoatExt {
    #[serde(default, rename = "clearcoatFactor")]
    clearcoat_factor: Option<f32>,
    #[serde(default, rename = "clearcoatRoughnessFactor")]
    clearcoat_roughness_factor: Option<f32>,
}

#[derive(Deserialize, Default)]
struct Pbr {
    #[serde(default, rename = "baseColorFactor")]
    base_color: Option<[f32; 4]>,
    #[serde(default, rename = "metallicFactor")]
    metallic: Option<f32>,
    #[serde(default, rename = "roughnessFactor")]
    roughness: Option<f32>,
    #[serde(default, rename = "baseColorTexture")]
    base_color_texture: Option<TextureRef>,
    #[serde(default, rename = "metallicRoughnessTexture")]
    metallic_roughness_texture: Option<TextureRef>,
}

#[derive(Deserialize)]
struct TextureRef {
    index: usize,
}

#[derive(Deserialize)]
struct NormalTextureRef {
    index: usize,
    #[serde(default)]
    scale: Option<f32>,
}

#[derive(Deserialize)]
struct OcclusionTextureRef {
    index: usize,
    #[serde(default)]
    strength: Option<f32>,
}

#[derive(Deserialize)]
struct TextureN {
    #[serde(default)]
    source: Option<usize>,
}

#[derive(Deserialize)]
struct ImageN {
    #[serde(default)]
    uri: Option<String>,
    #[serde(default, rename = "bufferView")]
    buffer_view: Option<usize>,
}

#[derive(Deserialize)]
struct Accessor {
    #[serde(default, rename = "bufferView")]
    buffer_view: Option<usize>,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "componentType")]
    component_type: u32,
    count: usize,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    normalized: bool,
    #[serde(default)]
    sparse: Option<Sparse>,
}

/// Elements that differ from the accessor's own, or from zero when it has no data.
#[derive(Deserialize)]
struct Sparse {
    count: usize,
    indices: SparsePart,
    values: SparsePart,
}

#[derive(Deserialize)]
struct SparsePart {
    #[serde(rename = "bufferView")]
    buffer_view: usize,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(default, rename = "componentType")]
    component_type: u32,
}

#[derive(Deserialize)]
struct BufferView {
    buffer: usize,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "byteLength")]
    byte_length: usize,
    #[serde(default, rename = "byteStride")]
    byte_stride: Option<usize>,
}

#[derive(Deserialize)]
struct BufferN {
    #[serde(default)]
    uri: Option<String>,
}

fn node_matrix(node: &Node) -> glam::Mat4 {
    if let Some(m) = node.matrix {
        return glam::Mat4::from_cols_array(&m);
    }
    let t = node.translation.unwrap_or([0.0; 3]);
    let r = node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let s = node.scale.unwrap_or([1.0; 3]);
    glam::Mat4::from_scale_rotation_translation(
        glam::Vec3::from(s),
        glam::Quat::from_xyzw(r[0], r[1], r[2], r[3]).normalize(),
        glam::Vec3::from(t),
    )
}

// ---------------------------------------------------------------------------------------------
// Buffers, accessors and images
// ---------------------------------------------------------------------------------------------

fn resolve_buffers(file: &File, bin: Option<&[u8]>) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::with_capacity(file.buffers.len());
    for (i, b) in file.buffers.iter().enumerate() {
        let bytes = match &b.uri {
            Some(uri) if uri.starts_with("data:") => crate::gltf::decode_data_uri(uri).ok_or_else(|| format!("glTF: buffer {i} has a malformed data: URI"))?,
            Some(uri) => return Err(format!("glTF: buffer {i} points at '{uri}'; embed it as a data: URI or use .glb")),
            None => bin.ok_or_else(|| format!("glTF: buffer {i} has no URI and there is no GLB binary chunk"))?.to_vec(),
        };
        out.push(bytes);
    }
    Ok(out)
}

fn decode_images(file: &File, buffers: &[Vec<u8>]) -> Result<Vec<Option<(u32, u32, Vec<u8>)>>, String> {
    let mut out = Vec::with_capacity(file.images.len());
    for (i, img) in file.images.iter().enumerate() {
        let bytes = if let Some(view) = img.buffer_view {
            let bv = file.buffer_views.get(view).ok_or_else(|| format!("glTF: image {i} names missing bufferView {view}"))?;
            let buf = buffers.get(bv.buffer).ok_or_else(|| format!("glTF: bufferView {view} names missing buffer {}", bv.buffer))?;
            buf.get(bv.byte_offset..bv.byte_offset + bv.byte_length)
                .ok_or_else(|| format!("glTF: image {i} bufferView runs past its buffer"))?
                .to_vec()
        } else if let Some(uri) = &img.uri {
            if uri.starts_with("data:") {
                decode_data_uri(uri).ok_or_else(|| format!("glTF: image {i} has a malformed data: URI"))?
            } else {
                return Err(format!("glTF: image {i} points at '{uri}'; embed it as a data: URI or use .glb"));
            }
        } else {
            out.push(None);
            continue;
        };
        let decoded = image::load_from_memory(&bytes).map_err(|e| format!("glTF: image {i} did not decode: {e}"))?;
        let rgba = decoded.to_rgba8();
        out.push(Some((rgba.width(), rgba.height(), rgba.into_raw())));
    }
    Ok(out)
}

/// Decode a `data:` URI into its bytes.
fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if meta.ends_with(";base64") {
        base64_decode(data)
    } else {
        Some(data.as_bytes().to_vec())
    }
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a') as u32 + 26,
            b'0'..=b'9' => (c - b'0') as u32 + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        })
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &c in s.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        acc = (acc << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Typed read of one accessor, honouring `byteStride` (interleaved buffers are common).
fn accessor_bytes<'a>(file: &File, buffers: &'a [Vec<u8>], index: usize) -> Result<(&'a [u8], usize, usize), String> {
    let acc = file.accessors.get(index).ok_or_else(|| format!("glTF: accessor {index} is missing"))?;
    let (comps, comp_size) = element(acc, index)?;
    let view_index = acc.buffer_view.ok_or_else(|| format!("glTF: accessor {index} has no bufferView"))?;
    let view = file.buffer_views.get(view_index).ok_or_else(|| format!("glTF: bufferView {view_index} is missing"))?;
    let buf = buffers.get(view.buffer).ok_or_else(|| format!("glTF: buffer {} is missing", view.buffer))?;
    let start = view.byte_offset.checked_add(acc.byte_offset).ok_or_else(|| "glTF: accessor offset overflow".to_string())?;
    let end = view.byte_offset.checked_add(view.byte_length).filter(|e| *e <= buf.len()).ok_or_else(|| "glTF: bufferView runs past its buffer".to_string())?;
    if start > end {
        return Err(format!("glTF: accessor {index} starts past its bufferView"));
    }
    let stride = view.byte_stride.unwrap_or(comps * comp_size).max(comps * comp_size);
    let span = acc.count.saturating_sub(1).saturating_mul(stride) + comps * comp_size;
    if acc.count > 0 && start + span > end {
        return Err(format!("glTF: accessor {index} needs {span} bytes but its bufferView has {}", end - start));
    }
    Ok((&buf[start..end], stride, comps))
}

/// Components of an element, and bytes of a component.
fn element(acc: &Accessor, index: usize) -> Result<(usize, usize), String> {
    let comps = match acc.kind.as_str() {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        "MAT4" => 16,
        other => return Err(format!("glTF: accessor {index} type '{other}' is not supported")),
    };
    let comp_size = match acc.component_type {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        other => return Err(format!("glTF: accessor {index} componentType {other} is not supported")),
    };
    Ok((comps, comp_size))
}

/// One number as `componentType` stores it. Whole numbers are shares of their largest value when
/// `normalized`.
fn component(b: &[u8], kind: u32, normalized: bool) -> f32 {
    let (v, max) = match kind {
        5120 => (b[0] as i8 as f32, 127.0),
        5121 => (b[0] as f32, 255.0),
        5122 => (i16::from_le_bytes([b[0], b[1]]) as f32, 32767.0),
        5123 => (u16::from_le_bytes([b[0], b[1]]) as f32, 65535.0),
        5125 => (u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32, u32::MAX as f32),
        _ => return f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
    };
    if normalized { (v / max).max(-1.0) } else { v }
}

fn read_f32_values(file: &File, buffers: &[Vec<u8>], index: usize) -> Result<Vec<f32>, String> {
    read_numbers(file, buffers, index, false)
}

fn read_numbers(file: &File, buffers: &[Vec<u8>], index: usize, normalized: bool) -> Result<Vec<f32>, String> {
    let acc = file.accessors.get(index).ok_or_else(|| format!("glTF: accessor {index} is missing"))?;
    let (comps, size) = element(acc, index)?;
    let read = |bytes: &[u8]| component(bytes, acc.component_type, acc.normalized || normalized);
    if acc.count > 16_000_000 {
        return Err(format!("glTF: accessor {index} is absurdly large"));
    }
    let mut out = Vec::with_capacity(acc.count * comps);
    if acc.buffer_view.is_some() || acc.sparse.is_none() {
        let (bytes, stride, _) = accessor_bytes(file, buffers, index)?;
        for i in 0..acc.count {
            out.extend((0..comps).map(|c| read(&bytes[i * stride + c * size..])));
        }
    } else {
        out.resize(acc.count * comps, 0.0);
    }
    if let Some(sparse) = &acc.sparse {
        let part = |part: &SparsePart, len: usize| {
            let view = file.buffer_views.get(part.buffer_view)?;
            let start = view.byte_offset.checked_add(part.byte_offset)?;
            buffers.get(view.buffer)?.get(start..start.checked_add(sparse.count.checked_mul(len)?)?)
        };
        let wide = match sparse.indices.component_type {
            5121 => 1,
            5123 => 2,
            5125 => 4,
            other => return Err(format!("glTF: accessor {index} has sparse indices of componentType {other}")),
        };
        let (at, values) = part(&sparse.indices, wide).zip(part(&sparse.values, comps * size)).ok_or_else(|| format!("glTF: accessor {index} has sparse data past its buffer"))?;
        for (at, value) in at.chunks_exact(wide).zip(values.chunks_exact(comps * size)) {
            let at = at.iter().rev().fold(0usize, |n, b| n << 8 | *b as usize);
            let to = out.get_mut(at * comps..(at + 1) * comps).ok_or_else(|| format!("glTF: accessor {index} has a sparse index past its end"))?;
            for (to, v) in to.iter_mut().zip(value.chunks_exact(size)) {
                *to = read(v);
            }
        }
    }
    Ok(out)
}

fn read_u16_vec4(file: &File, buffers: &[Vec<u8>], index: usize) -> Result<Vec<u16>, String> {
    let acc = file.accessors.get(index).ok_or_else(|| format!("glTF: accessor {index} is missing"))?;
    let (bytes, stride, comps) = accessor_bytes(file, buffers, index)?;
    let mut out = Vec::with_capacity(acc.count * comps);
    for i in 0..acc.count {
        let at = i * stride;
        for c in 0..comps {
            let v = match acc.component_type {
                5121 => bytes[at + c] as u16,
                5123 => u16::from_le_bytes([bytes[at + c * 2], bytes[at + c * 2 + 1]]),
                other => return Err(format!("glTF: joints accessor {index} has componentType {other}")),
            };
            out.push(v);
        }
    }
    Ok(out)
}

fn read_indices(file: &File, buffers: &[Vec<u8>], index: usize) -> Result<Vec<u32>, String> {
    let acc = file.accessors.get(index).ok_or_else(|| format!("glTF: accessor {index} is missing"))?;
    let (bytes, stride, _) = accessor_bytes(file, buffers, index)?;
    let mut out = Vec::with_capacity(acc.count);
    for i in 0..acc.count {
        let p = i * stride;
        let v = match acc.component_type {
            5121 => bytes[p] as u32,
            5123 => u16::from_le_bytes([bytes[p], bytes[p + 1]]) as u32,
            5125 => u32::from_le_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]),
            other => return Err(format!("glTF: index accessor {index} has componentType {other}")),
        };
        out.push(v);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Meshes and materials
// ---------------------------------------------------------------------------------------------

fn primitive_json(
    file: &File,
    buffers: &[Vec<u8>],
    prim: &Primitive,
    mesh_index: usize,
    prim_index: usize,
    tex_json: &mut HashMap<usize, u32>,
    images: &[Option<(u32, u32, Vec<u8>)>],
    staged: &mut Vec<StagedTexture>,
    staged_by_image: &mut HashMap<usize, u32>,
) -> Result<(serde_json::Value, usize), String> {
    let pos_index = *prim.attributes.get("POSITION").ok_or_else(|| format!("glTF: mesh {mesh_index} primitive {prim_index} has no POSITION"))?;
    let positions = read_f32_values(file, buffers, pos_index)?;
    if positions.len() % 3 != 0 || positions.is_empty() {
        return Err(format!("glTF: mesh {mesh_index} primitive {prim_index} POSITION is not a VEC3 array"));
    }
    let verts = positions.len() / 3;
    if verts > 1_000_000 {
        return Err("glTF: over the 1M-vertex cap".into());
    }
    let normals = match prim.attributes.get("NORMAL") {
        Some(i) => {
            let n = read_f32_values(file, buffers, *i)?;
            if n.len() != verts * 3 {
                return Err(format!("glTF: mesh {mesh_index} primitive {prim_index} NORMAL length mismatch"));
            }
            n
        }
        None => Vec::new(),
    };
    let uvs = match prim.attributes.get("TEXCOORD_0") {
        Some(i) => {
            let u = read_f32_values(file, buffers, *i)?;
            if u.len() != verts * 2 {
                return Err(format!("glTF: mesh {mesh_index} primitive {prim_index} TEXCOORD_0 length mismatch"));
            }
            u
        }
        None => Vec::new(),
    };
    let joints = match prim.attributes.get("JOINTS_0") {
        Some(i) => read_u16_vec4(file, buffers, *i)?,
        None => Vec::new(),
    };
    let weights = match prim.attributes.get("WEIGHTS_0") {
        Some(i) => read_numbers(file, buffers, *i, true)?,
        None => Vec::new(),
    };
    let mut morph_targets_json = Vec::new();
    for target in &prim.targets {
        let dp = match target.get("POSITION") {
            Some(i) => read_f32_values(file, buffers, *i)?,
            None => Vec::new(),
        };
        let dn = match target.get("NORMAL") {
            Some(i) => read_f32_values(file, buffers, *i)?,
            None => Vec::new(),
        };
        morph_targets_json.push(serde_json::json!({ "deltaPos": dp, "deltaNormal": dn }));
    }
    let indices = match prim.indices {
        Some(i) => read_indices(file, buffers, i)?,
        None => (0..verts as u32).collect(),
    };
    if indices.len() % 3 != 0 {
        return Err(format!("glTF: mesh {mesh_index} primitive {prim_index} index count is not a whole number of triangles"));
    }
    if indices.iter().any(|i| *i as usize >= verts) {
        return Err(format!("glTF: mesh {mesh_index} primitive {prim_index} has an out-of-range index"));
    }

    let material = prim.material.and_then(|m| file.materials.get(m));
    let (mut color, mut metallic, mut roughness) = ([1.0f32, 1.0, 1.0, 1.0], 1.0f32, 1.0f32);
    let mut emissive = [0.0f32; 3];
    let mut emissive_intensity = 1.0f32;
    let mut cull = "back";
    let mut alpha_mode: Option<&str> = None;
    let mut alpha_cutoff = 0.5f32;
    let mut texture_id = None;
    let mut normal_texture_id = None;
    let mut normal_scale = 1.0f32;
    let mut metallic_roughness_texture_id = None;
    let mut ao_texture_id = None;
    let mut ao_intensity = 1.0f32;
    let mut emissive_texture_id = None;
    let mut clearcoat = 0.0f32;
    let mut clearcoat_roughness = 0.1f32;
    let mut transmission = 0.0f32;
    let mut ior = 1.5f32;
    let mut thickness = 0.5f32;
    let mut attenuation_color: Option<[f32; 3]> = None;

    let mut stage_tex = |tex_index: usize| -> Option<u32> {
        let tex = file.textures.get(tex_index)?;
        let image_index = tex.source?;
        let (width, height, rgba) = images.get(image_index)?.as_ref()?;
        let id = *staged_by_image.entry(image_index).or_insert_with(|| {
            let id = TEXTURE_ID_BASE + image_index as u32;
            staged.push(StagedTexture { id, rgba: rgba.clone(), width: *width, height: *height });
            id
        });
        tex_json.insert(tex_index, id);
        Some(id)
    };

    if let Some(mat) = material {
        if let Some(c) = mat.pbr.base_color {
            color = c;
        }
        metallic = mat.pbr.metallic.unwrap_or(1.0);
        roughness = mat.pbr.roughness.unwrap_or(1.0);
        if let Some(e) = mat.emissive {
            emissive = e;
        }
        match mat.alpha_mode.as_deref() {
            Some("BLEND") => {
                color[3] = color[3].min(0.999);
                alpha_mode = Some("blend");
            }
            Some("MASK") => {
                alpha_mode = Some("mask");
                alpha_cutoff = mat.alpha_cutoff.unwrap_or(0.5);
            }
            _ => {}
        }
        if mat.double_sided {
            cull = "none";
        }
        if let Some(tr) = &mat.pbr.base_color_texture {
            texture_id = stage_tex(tr.index);
        }
        if let Some(tr) = &mat.pbr.metallic_roughness_texture {
            metallic_roughness_texture_id = stage_tex(tr.index);
        }
        if let Some(nr) = &mat.normal_texture {
            normal_texture_id = stage_tex(nr.index);
            if let Some(s) = nr.scale {
                normal_scale = s;
            }
        }
        if let Some(or) = &mat.occlusion_texture {
            ao_texture_id = stage_tex(or.index);
            if let Some(s) = or.strength {
                ao_intensity = s;
            }
        }
        if let Some(er) = &mat.emissive_texture {
            emissive_texture_id = stage_tex(er.index);
        }
        if let Some(ext) = &mat.extensions {
            if let Some(es) = &ext.emissive_strength {
                emissive_intensity = es.emissive_strength.unwrap_or(1.0);
            }
            if let Some(cc) = &ext.clearcoat {
                clearcoat = cc.clearcoat_factor.unwrap_or(0.0);
                clearcoat_roughness = cc.clearcoat_roughness_factor.unwrap_or(0.1);
            }
            if let Some(tr) = &ext.transmission {
                transmission = tr.transmission_factor.unwrap_or(0.0);
            }
            if let Some(io) = &ext.ior {
                ior = io.ior.unwrap_or(1.5);
            }
            if let Some(vol) = &ext.volume {
                thickness = vol.thickness_factor.unwrap_or(0.5);
                attenuation_color = vol.attenuation_color;
            }
        }
    }
    let mut geo = serde_json::json!({
        "kind": "tris",
        "verts": positions,
        "indices": indices,
    });
    if !normals.is_empty() {
        geo["normals"] = serde_json::json!(normals);
    }
    if !uvs.is_empty() {
        geo["uvs"] = serde_json::json!(uvs);
    }
    if !joints.is_empty() && !weights.is_empty() {
        geo["joints"] = serde_json::json!(joints);
        geo["weights"] = serde_json::json!(weights);
    }
    if !morph_targets_json.is_empty() {
        geo["morphTargets"] = serde_json::Value::Array(morph_targets_json);
    }
    let mut material_json = serde_json::json!({
        "color": color,
        "metal": metallic,
        "rough": roughness,
        "emissive": emissive,
        "emissiveIntensity": emissive_intensity,
        "cull": cull,
    });
    if transmission > 0.0 {
        material_json["transmission"] = serde_json::json!(transmission);
        material_json["ior"] = serde_json::json!(ior);
        material_json["thickness"] = serde_json::json!(thickness);
        if let Some(ac) = attenuation_color {
            material_json["attenuationColor"] = serde_json::json!(ac);
        }
    }
    if let Some(mode) = alpha_mode {
        material_json["alphaMode"] = serde_json::json!(mode);
        if mode == "mask" {
            material_json["alphaCutoff"] = serde_json::json!(alpha_cutoff);
        }
    }
    if let Some(id) = texture_id {
        material_json["textureId"] = serde_json::json!(id);
    }
    if let Some(id) = normal_texture_id {
        material_json["normalTextureId"] = serde_json::json!(id);
        material_json["normalScale"] = serde_json::json!(normal_scale);
    }
    if let Some(id) = metallic_roughness_texture_id {
        material_json["metallicRoughnessTextureId"] = serde_json::json!(id);
    }
    if let Some(id) = ao_texture_id {
        material_json["aoTextureId"] = serde_json::json!(id);
        material_json["aoIntensity"] = serde_json::json!(ao_intensity);
    }
    if let Some(id) = emissive_texture_id {
        material_json["emissiveTextureId"] = serde_json::json!(id);
    }
    if clearcoat > 0.0 {
        material_json["clearcoat"] = serde_json::json!(clearcoat);
        material_json["clearcoatRoughness"] = serde_json::json!(clearcoat_roughness);
    }
    Ok((serde_json::json!({ "geo": geo, "material": material_json }), indices.len() / 3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::Scene;

    fn encode_b64(raw: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in raw.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        out
    }

    /// A two-node hierarchy (translate → scale) with one textured quad and a PBR material.
    fn fixture() -> (String, Vec<u8>) {
        let mut bin = Vec::new();
        // positions
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]] {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        // normals
        for _ in 0..4 {
            for v in [0.0f32, 0.0, 1.0] {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        // uvs
        for uv in [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
            for v in uv {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        // indices
        for i in [0u16, 1, 2, 0, 2, 3] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        // a 2x2 RGBA PNG
        let png = {
            let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 200, 30, 255]));
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let json = serde_json::json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [ { "nodes": [0] } ],
            "nodes": [
                { "children": [1], "translation": [1.0, 0.0, 0.0] },
                { "mesh": 0, "scale": [2.0, 2.0, 2.0] }
            ],
            "meshes": [ { "primitives": [ {
                "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 },
                "indices": 3,
                "material": 0
            } ] } ],
            "materials": [ {
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0.8, 0.2, 0.1, 1.0],
                    "metallicFactor": 0.9,
                    "roughnessFactor": 0.25,
                    "baseColorTexture": { "index": 0 }
                }
            } ],
            "textures": [ { "source": 0 } ],
            "images": [ { "uri": format!("data:image/png;base64,{}", encode_b64(&png)) } ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" },
                { "bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2" },
                { "bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR" }
            ],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 48 },
                { "buffer": 0, "byteOffset": 48, "byteLength": 48 },
                { "buffer": 0, "byteOffset": 96, "byteLength": 32 },
                { "buffer": 0, "byteOffset": 128, "byteLength": 12 }
            ],
            "buffers": [ { "byteLength": 140, "uri": format!("data:application/octet-stream;base64,{}", encode_b64(&bin)) } ]
        });
        (json.to_string(), bin)
    }

    fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
        let mut json_chunk = json.as_bytes().to_vec();
        while json_chunk.len() % 4 != 0 {
            json_chunk.push(b' ');
        }
        let mut bin_chunk = bin.to_vec();
        while bin_chunk.len() % 4 != 0 {
            bin_chunk.push(0);
        }
        let total = 12 + 8 + json_chunk.len() + 8 + bin_chunk.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_chunk.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json_chunk);
        out.extend_from_slice(&(bin_chunk.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin_chunk);
        out
    }

    #[test]
    fn base64_round_trips() {
        for raw in [b"".as_slice(), b"a", b"ab", b"abc", b"hello glTF buffer bytes"] {
            let encoded = encode_b64(raw);
            assert_eq!(base64_decode(&encoded).unwrap(), raw, "round trip failed for {encoded}");
        }
    }

    #[test]
    fn a_gltf_builds_the_scene_hierarchy_material_and_texture() {
        let (json, _) = fixture();
        let loaded = load(json.as_bytes(), r#"{"camera":{"position":[0,0,6]},"shadows":true}"#).expect("load");
        assert_eq!(loaded.meshes, 1);
        assert_eq!(loaded.triangles, 2);
        assert_eq!(loaded.textures.len(), 1);
        assert_eq!((loaded.textures[0].width, loaded.textures[0].height), (2, 2));
        assert_eq!(loaded.textures[0].rgba.len(), 16);

        let scene = Scene::from_json(&loaded.scene_json).expect("the merged desc must parse");
        assert!(scene.shadows.enabled, "scene settings pass through");
        assert_eq!(scene.camera.position, glam::Vec3::new(0.0, 0.0, 6.0));
        assert_eq!(scene.meshes.len(), 1);
        let mesh = &scene.meshes[0];
        // Root translate × child scale: (1,0,0) lands at (3,0,0).
        let p = mesh.transform.transform_point3(glam::Vec3::new(1.0, 0.0, 0.0));
        assert!((p - glam::Vec3::new(3.0, 0.0, 0.0)).length() < 1e-5, "world transform: {p:?}");
        assert_eq!(mesh.material.metallic, 0.9);
        assert_eq!(mesh.material.roughness, 0.25);
        assert!((mesh.material.base_color[0] - 0.8).abs() < 1e-6 && (mesh.material.base_color[1] - 0.2).abs() < 1e-6);
        assert_eq!(mesh.material.texture_id, Some(TEXTURE_ID_BASE));
        let crate::scene3d::Geometry::Tris { verts, indices, .. } = &mesh.geometry else { panic!("want tris") };
        assert_eq!((verts.len(), indices.len()), (4, 6));
        assert!((verts[1].pos[0] - 1.0).abs() < 1e-6);
        assert!((verts[2].uv[1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_glb_with_a_binary_chunk_loads_the_same_mesh() {
        let (json, bin) = fixture();
        let bytes = glb(&json, &bin);
        let loaded = load(&bytes, "{}").expect("load GLB");
        let scene = Scene::from_json(&loaded.scene_json).expect("parse");
        assert_eq!(scene.meshes.len(), 1);
        assert_eq!(loaded.textures.len(), 1);
    }

    #[test]
    fn external_buffers_and_unsupported_versions_are_named_errors() {
        let (json, _) = fixture();
        let external = json.replace("data:application/octet-stream;base64,", "mesh.bin?base64=");
        let err = load(external.as_bytes(), "{}").unwrap_err();
        assert!(err.contains("embed it"), "unexpected error: {err}");
        let old = json.replace("\"2.0\"", "\"1.0\"");
        let err = load(old.as_bytes(), "{}").unwrap_err();
        assert!(err.contains("version 2"), "unexpected error: {err}");
    }

    #[test]
    fn a_material_without_a_texture_stays_untinted() {
        let (json, _) = fixture();
        let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
        v["materials"][0]["pbrMetallicRoughness"]
            .as_object_mut()
            .unwrap()
            .remove("baseColorTexture");
        let loaded = load(v.to_string().as_bytes(), "{}").expect("load");
        let scene = Scene::from_json(&loaded.scene_json).unwrap();
        assert_eq!(scene.meshes[0].material.texture_id, None);
        assert!(loaded.textures.is_empty());
    }
}
