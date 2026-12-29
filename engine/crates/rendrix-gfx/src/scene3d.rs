//! CPU-side 3D scene store, procedural geometry, PBR material/lighting/environment/post-processing
//! schema, raycasting, and incremental mutation APIs.
//!
//! A scene is keyed by a `u64` scene id (the DOM `NodeId` of the `<canvas data-3d>` or
//! `<rendrix-scene>` element that hosts it). Script calls [`SceneStore::upsert_json`] or fast
//! incremental mutators (`set_camera`, `set_mesh_transform`, `set_mesh_instances`, etc.); the
//! renderer reads scenes back when it composites [`SceneDraw`] viewports from the display list.

use glam::{EulerRot, Mat4, Vec3, Vec4};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Scene id = the hosting element's DOM `NodeId`.
pub type SceneId = u64;

fn next_geo_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Right-handed, Y-up world. Camera looks down -Z in view space (glam/wgpu convention).
#[derive(Debug, Clone)]
pub struct Camera {
    pub fov_y_deg: f32,
    pub near: f32,
    pub far: f32,
    pub position: Vec3,
    pub target: Vec3,
    pub up: Vec3,
}

impl Default for Camera {
    fn default() -> Self {
        Camera {
            fov_y_deg: 60.0,
            near: 0.1,
            far: 200.0,
            position: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            up: Vec3::Y,
        }
    }
}

impl Camera {
    /// `proj * view` for a viewport with `width/height` aspect. Uses the wgpu NDC
    /// convention (Z in [0,1], Y-up); aspect is guarded against degenerate rects.
    pub fn view_proj(&self, width: f32, height: f32) -> Mat4 {
        let aspect = if height.abs() < 1e-6 { 1.0 } else { (width / height).max(1e-6) };
        let proj = glam::camera::rh::proj::directx::perspective(
            self.fov_y_deg.to_radians(),
            aspect,
            self.near,
            self.far,
        );
        let up = if self.up.length_squared() > 1e-9 { self.up.normalize() } else { Vec3::Y };
        let fwd = (self.target - self.position).normalize_or_zero();
        let safe_up = if fwd.dot(up).abs() > 0.999 { Vec3::Z } else { up };
        let view = glam::camera::rh::view::look_at_mat4(self.position, self.target, safe_up);
        proj * view
    }

    /// World-space ray `(origin, normalized_dir)` for normalized viewport coordinates
    /// `nx, ny` in `[0, 1]` (top-left origin).
    pub fn screen_ray(&self, nx: f32, ny: f32, width: f32, height: f32) -> (Vec3, Vec3) {
        let inv_vp = self.view_proj(width, height).inverse();
        let ndc_x = nx * 2.0 - 1.0;
        let ndc_y = 1.0 - ny * 2.0;
        let near_h = inv_vp * Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
        let far_h = inv_vp * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
        let near_p = near_h.truncate() / near_h.w.max(1e-6);
        let far_p = far_h.truncate() / far_h.w.max(1e-6);
        let dir = (far_p - near_p).normalize_or_zero();
        (self.position, if dir.length_squared() > 1e-9 { dir } else { (self.target - self.position).normalize_or_zero() })
    }
}

/// One vertex of CPU-side geometry: position + normal + UV.
#[derive(Debug, Clone, Copy, Default)]
pub struct Vertex3 {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

/// Geometry kinds: built-in procedural primitives + custom indexed triangle meshes.
#[derive(Debug, Clone)]
pub enum Geometry {
    Box,
    Plane,
    Sphere,
    Cylinder,
    Cone,
    Torus,
    Capsule,
    Icosphere,
    Tris { geo_id: u64, verts: Vec<Vertex3>, indices: Vec<u32> },
}

impl Geometry {
    /// Local-space bounding sphere (centre, radius) for frustum culling and raycast broadphase.
    pub fn bounds(&self) -> ([f32; 3], f32) {
        match self {
            Geometry::Box => ([0.0; 3], 0.8660255),
            Geometry::Plane => ([0.0; 3], std::f32::consts::FRAC_1_SQRT_2),
            Geometry::Sphere => ([0.0; 3], 0.5),
            Geometry::Cylinder => ([0.0; 3], std::f32::consts::FRAC_1_SQRT_2),
            Geometry::Cone => ([0.0; 3], std::f32::consts::FRAC_1_SQRT_2),
            Geometry::Torus => ([0.0; 3], 0.68),
            Geometry::Capsule => ([0.0; 3], 0.6),
            Geometry::Icosphere => ([0.0; 3], 0.5),
            Geometry::Tris { verts, .. } => bound_verts(verts),
        }
    }

    /// Borrow or build triangle data for CPU-side raycasting.
    pub fn triangles(&self) -> (Vec<Vertex3>, Vec<u32>) {
        match self {
            Geometry::Box => build_box(),
            Geometry::Plane => build_plane(),
            Geometry::Sphere => build_sphere(),
            Geometry::Cylinder => build_cylinder(0.5, 0.5, 1.0, 32),
            Geometry::Cone => build_cone(0.5, 1.0, 32),
            Geometry::Torus => build_torus(0.5, 0.18, 24, 48),
            Geometry::Capsule => build_capsule(0.3, 0.6, 12, 28),
            Geometry::Icosphere => build_icosphere(2),
            Geometry::Tris { verts, indices, .. } => (verts.clone(), indices.clone()),
        }
    }
}

fn bound_verts(verts: &[Vertex3]) -> ([f32; 3], f32) {
    if verts.is_empty() {
        return ([0.0; 3], 0.0);
    }
    let mut min = verts[0].pos;
    let mut max = verts[0].pos;
    for v in &verts[1..] {
        for i in 0..3 {
            min[i] = min[i].min(v.pos[i]);
            max[i] = max[i].max(v.pos[i]);
        }
    }
    let c = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0, (min[2] + max[2]) / 2.0];
    let r = verts.iter().map(|v| dist3(v.pos, c)).fold(0.0f32, f32::max);
    (c, r)
}

fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Which faces the GPU pipeline should cull. `None` is the default for raw
/// triangle soup without an enforced winding convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaceCull {
    None,
    Back,
    Front,
}

/// Alpha handling mode (glTF 2.0 compatible).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Mask,
    Blend,
}

/// Full metallic-roughness PBR material with optional clearcoat and texture maps.
#[derive(Debug, Clone)]
pub struct Material {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    pub emissive_intensity: f32,
    pub texture_id: Option<u32>,
    pub normal_texture_id: Option<u32>,
    pub normal_scale: f32,
    pub metallic_roughness_texture_id: Option<u32>,
    pub ao_texture_id: Option<u32>,
    pub ao_intensity: f32,
    pub emissive_texture_id: Option<u32>,
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub uv_scale: [f32; 2],
    pub uv_offset: [f32; 2],
    pub cull: FaceCull,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub unlit: bool,
}

impl Default for Material {
    fn default() -> Self {
        Material {
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 0.0,
            roughness: 0.8,
            emissive: [0.0; 3],
            emissive_intensity: 1.0,
            texture_id: None,
            normal_texture_id: None,
            normal_scale: 1.0,
            metallic_roughness_texture_id: None,
            ao_texture_id: None,
            ao_intensity: 1.0,
            emissive_texture_id: None,
            clearcoat: 0.0,
            clearcoat_roughness: 0.1,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.0,
            uv_scale: [1.0, 1.0],
            uv_offset: [0.0, 0.0],
            cull: FaceCull::None,
            cast_shadow: true,
            receive_shadow: true,
            unlit: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub name: Option<String>,
    pub geometry: Geometry,
    pub material: Material,
    /// World matrix for the single-copy case; build with [`mat4_from_trs`].
    pub transform: Mat4,
    /// When non-empty, the world matrix of each copy of the same geometry. The GPU renderer
    /// draws every copy from one instance buffer in a single draw call.
    pub instances: Vec<Mat4>,
    /// Local-space bounding sphere, derived from the geometry at parse time.
    pub bounds: ([f32; 3], f32),
    /// Visibility toggle (invisible meshes skip draw, shadow, and raycast passes).
    pub visible: bool,
}

impl Mesh {
    /// Every world matrix this mesh draws with: the single `transform`, or the instance list.
    pub fn world_matrices(&self) -> std::borrow::Cow<'_, [Mat4]> {
        if self.instances.is_empty() {
            std::borrow::Cow::Owned(vec![self.transform])
        } else {
            std::borrow::Cow::Borrowed(&self.instances)
        }
    }

    /// World-space bounding sphere around every copy: centres transformed, radius grown by the
    /// largest basis-vector length (exact for uniform scale, conservative otherwise).
    pub fn world_sphere(&self) -> ([f32; 3], f32) {
        let matrices = self.world_matrices();
        let (mut centre, mut radius) = (Vec3::ZERO, 0.0f32);
        for (i, m) in matrices.iter().enumerate() {
            let c = m.transform_point3(Vec3::from(self.bounds.0));
            let r = self.bounds.1
                * m.x_axis
                    .truncate()
                    .length()
                    .max(m.y_axis.truncate().length())
                    .max(m.z_axis.truncate().length())
                    .max(1e-9);
            if i == 0 {
                (centre, radius) = (c, r);
                continue;
            }
            let d = c.distance(centre);
            if d + r > radius {
                if d + radius > r {
                    let grown = (radius + d + r) * 0.5;
                    centre = centre + (c - centre) * ((d + r - grown) / d.max(1e-6));
                    radius = grown;
                } else {
                    (centre, radius) = (c, r);
                }
            }
        }
        ([centre.x, centre.y, centre.z], radius)
    }
}

/// Shadow-map settings for a scene. Off by default: existing scenes opt in with `"shadows": true`.
#[derive(Debug, Clone, Copy)]
pub struct ShadowSettings {
    pub enabled: bool,
    /// Edge length of the directional depth map. Point lights use a cube map with half this per face.
    pub map_size: u32,
    /// Depth-comparison bias; the shader also offsets along the normal scaled by slope.
    pub bias: f32,
    /// PCF filter radius in texels (default 1.5 for smooth soft penumbras).
    pub radius: f32,
    /// Whether the first point light casts a cube-map shadow.
    pub point: bool,
}

impl Default for ShadowSettings {
    fn default() -> Self {
        ShadowSettings { enabled: false, map_size: 2048, bias: 0.0012, radius: 1.75, point: true }
    }
}

/// Procedural sky / IBL environment lighting and optional skybox dome.
#[derive(Debug, Clone, Copy)]
pub struct Environment {
    /// IBL strength (0.0 disables analytic sky IBL and falls back to ambient/hemisphere).
    pub intensity: f32,
    pub sky_color: [f32; 3],
    pub horizon_color: [f32; 3],
    pub ground_color: [f32; 3],
    /// Direction *toward* the sun (normalized).
    pub sun_dir: [f32; 3],
    pub sun_color: [f32; 3],
    pub sun_intensity: f32,
    /// Draw the procedural sky gradient + sun disk as the 3D viewport background.
    pub skybox: bool,
}

impl Default for Environment {
    fn default() -> Self {
        Environment {
            intensity: 0.0,
            sky_color: [0.22, 0.48, 0.88],
            horizon_color: [0.78, 0.85, 0.94],
            ground_color: [0.24, 0.21, 0.19],
            sun_dir: [0.4, 0.72, 0.56],
            sun_color: [1.0, 0.95, 0.84],
            sun_intensity: 2.2,
            skybox: false,
        }
    }
}

impl Environment {
    pub fn preset(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Self::default()),
            "daylight" | "sky" | "outdoor" => Some(Environment {
                intensity: 0.9,
                sky_color: [0.10, 0.34, 0.82],
                horizon_color: [0.68, 0.82, 0.96],
                ground_color: [0.18, 0.17, 0.16],
                sun_dir: Vec3::new(0.45, 0.72, 0.52).normalize().to_array(),
                sun_color: [1.0, 0.95, 0.84],
                sun_intensity: 2.6,
                skybox: true,
            }),
            "sunset" | "golden" | "dusk" => Some(Environment {
                intensity: 1.0,
                sky_color: [0.14, 0.18, 0.42],
                horizon_color: [0.96, 0.48, 0.24],
                ground_color: [0.16, 0.11, 0.10],
                sun_dir: Vec3::new(0.6, 0.2, 0.77).normalize().to_array(),
                sun_color: [1.0, 0.65, 0.3],
                sun_intensity: 4.5,
                skybox: true,
            }),
            "night" | "moonlit" => Some(Environment {
                intensity: 0.7,
                sky_color: [0.02, 0.04, 0.12],
                horizon_color: [0.07, 0.11, 0.22],
                ground_color: [0.03, 0.03, 0.05],
                sun_dir: Vec3::new(-0.3, 0.65, 0.7).normalize().to_array(),
                sun_color: [0.6, 0.76, 1.0],
                sun_intensity: 1.4,
                skybox: true,
            }),
            "studio" | "softbox" => Some(Environment {
                intensity: 1.05,
                sky_color: [0.68, 0.74, 0.84],
                horizon_color: [0.85, 0.84, 0.82],
                ground_color: [0.20, 0.20, 0.22],
                sun_dir: Vec3::new(0.42, 0.78, 0.46).normalize().to_array(),
                sun_color: [1.0, 0.98, 0.95],
                sun_intensity: 2.4,
                skybox: false,
            }),
            "city" | "cyber" | "neon" => Some(Environment {
                intensity: 0.9,
                sky_color: [0.06, 0.08, 0.22],
                horizon_color: [0.28, 0.12, 0.36],
                ground_color: [0.06, 0.08, 0.12],
                sun_dir: Vec3::new(-0.4, 0.4, -0.82).normalize().to_array(),
                sun_color: [0.45, 0.85, 1.0],
                sun_intensity: 2.8,
                skybox: true,
            }),
            _ => None,
        }
    }
}

/// Distance fog mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FogMode {
    None = 0,
    Linear = 1,
    Exp2 = 2,
}

#[derive(Debug, Clone, Copy)]
pub struct Fog {
    pub mode: FogMode,
    pub color: [f32; 3],
    pub near: f32,
    pub far: f32,
    pub density: f32,
}

impl Default for Fog {
    fn default() -> Self {
        Fog { mode: FogMode::None, color: [0.76, 0.84, 0.92], near: 12.0, far: 60.0, density: 0.025 }
    }
}

/// Tone mapping operator applied during the HDR -> display resolve pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneMapping {
    None = 0,
    Aces = 1,
    Agx = 2,
    Reinhard = 3,
}

/// Per-scene HDR post-processing & anti-aliasing settings.
#[derive(Debug, Clone, Copy)]
pub struct PostProcess {
    pub tone_mapping: ToneMapping,
    pub exposure: f32,
    /// MSAA sample count (1 or 4). Automatically clamped to 1 on downlevel devices.
    pub msaa: u32,
    pub bloom_enabled: bool,
    pub bloom_threshold: f32,
    pub bloom_intensity: f32,
    pub bloom_radius: f32,
    pub vignette: f32,
    pub saturation: f32,
    pub contrast: f32,
    /// When true, material base colors & albedo/emissive textures are treated as sRGB
    /// and converted to linear for PBR shading, then encoded back to sRGB on output.
    pub srgb: bool,
}

impl Default for PostProcess {
    fn default() -> Self {
        PostProcess {
            tone_mapping: ToneMapping::None,
            exposure: 1.0,
            msaa: 4,
            bloom_enabled: false,
            bloom_threshold: 1.0,
            bloom_intensity: 0.45,
            bloom_radius: 1.0,
            vignette: 0.0,
            saturation: 1.0,
            contrast: 1.0,
            srgb: false,
        }
    }
}

/// Lights retained by the scene. All directional/point/spot lights shade; ambient & hemisphere sum.
#[derive(Debug, Clone)]
pub enum Light {
    /// `dir` is the direction light travels (towards the surface).
    Directional { dir: Vec3, color: [f32; 3], intensity: f32 },
    Ambient { color: [f32; 3], intensity: f32 },
    Hemisphere { sky_color: [f32; 3], ground_color: [f32; 3], intensity: f32 },
    /// `pos` is the light position; `range` <= 0 means no distance cutoff.
    Point { pos: Vec3, color: [f32; 3], intensity: f32, range: f32 },
    /// `pos` is position, `dir` is travel direction, cone angles are half-angles in degrees.
    Spot {
        pos: Vec3,
        dir: Vec3,
        color: [f32; 3],
        intensity: f32,
        range: f32,
        inner_cone_deg: f32,
        outer_cone_deg: f32,
    },
}

/// Fixed capacities of the per-frame light arrays in the GPU uniform block.
pub const MAX_DIR_LIGHTS: usize = 4;
pub const MAX_POINT_LIGHTS: usize = 8;
pub const MAX_SPOT_LIGHTS: usize = 4;

/// Packed lighting for the GPU's per-scene uniform block.
#[derive(Debug, Clone, Copy)]
pub struct Lighting {
    /// xyz = normalized travel direction, w = intensity.
    pub dir: [[f32; 4]; MAX_DIR_LIGHTS],
    /// rgb = color, a unused.
    pub dir_color: [[f32; 4]; MAX_DIR_LIGHTS],
    pub dir_count: u32,
    /// xyz = position, w = range (<= 0 = infinite).
    pub point: [[f32; 4]; MAX_POINT_LIGHTS],
    /// rgb = color, a = intensity.
    pub point_color: [[f32; 4]; MAX_POINT_LIGHTS],
    pub point_count: u32,
    /// xyz = position, w = range.
    pub spot_pos: [[f32; 4]; MAX_SPOT_LIGHTS],
    /// xyz = normalized travel dir, w = cos(inner).
    pub spot_dir: [[f32; 4]; MAX_SPOT_LIGHTS],
    /// rgb = color, a = intensity.
    pub spot_color: [[f32; 4]; MAX_SPOT_LIGHTS],
    /// x = cos(outer), y/z/w unused.
    pub spot_params: [[f32; 4]; MAX_SPOT_LIGHTS],
    pub spot_count: u32,
    pub ambient: [f32; 3],
    pub hemi_sky: [f32; 3],
    pub hemi_ground: [f32; 3],
    pub has_hemi: bool,
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub camera: Camera,
    pub meshes: Vec<Mesh>,
    pub lights: Vec<Light>,
    pub shadows: ShadowSettings,
    pub background: [f32; 4],
    pub environment: Environment,
    pub fog: Fog,
    pub post: PostProcess,
    /// Bumped on every mutation.
    pub revision: u64,
}

/// One intersection result from [`Scene::raycast`].
#[derive(Debug, Clone)]
pub struct RaycastHit {
    pub mesh_index: usize,
    pub instance_index: usize,
    pub distance: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub name: Option<String>,
}

impl Scene {
    /// First directional light, else a fixed frustration-free default.
    pub fn key_light(&self) -> (Vec3, [f32; 3]) {
        for l in &self.lights {
            if let Light::Directional { dir, color, intensity } = l {
                let d = if dir.length_squared() > 1e-12 {
                    dir.normalize()
                } else {
                    Vec3::new(0.35, -0.7, -0.9).normalize()
                };
                return (d, [color[0] * intensity, color[1] * intensity, color[2] * intensity]);
            }
        }
        (Vec3::new(0.35, -0.7, -0.9).normalize(), [1.0, 1.0, 1.0])
    }

    /// Sum of ambient lights, else a fixed default so unlit scenes stay readable.
    pub fn ambient(&self) -> [f32; 3] {
        let mut acc = [0.0f32; 3];
        let mut any = false;
        for l in &self.lights {
            if let Light::Ambient { color, intensity } = l {
                any = true;
                for i in 0..3 {
                    acc[i] += color[i] * intensity;
                }
            }
        }
        if any {
            acc
        } else if self.environment.intensity > 0.0 || self.lights.iter().any(|l| matches!(l, Light::Hemisphere { .. })) {
            [0.0, 0.0, 0.0]
        } else {
            [0.35, 0.35, 0.35]
        }
    }

    /// Pack every directional, point, spot, hemisphere, and ambient light for the GPU frame block.
    pub fn lighting(&self) -> Lighting {
        let mut out = Lighting {
            dir: [[0.0; 4]; MAX_DIR_LIGHTS],
            dir_color: [[0.0; 4]; MAX_DIR_LIGHTS],
            dir_count: 0,
            point: [[0.0; 4]; MAX_POINT_LIGHTS],
            point_color: [[0.0; 4]; MAX_POINT_LIGHTS],
            point_count: 0,
            spot_pos: [[0.0; 4]; MAX_SPOT_LIGHTS],
            spot_dir: [[0.0; 4]; MAX_SPOT_LIGHTS],
            spot_color: [[0.0; 4]; MAX_SPOT_LIGHTS],
            spot_params: [[0.0; 4]; MAX_SPOT_LIGHTS],
            spot_count: 0,
            ambient: self.ambient(),
            hemi_sky: [0.0; 3],
            hemi_ground: [0.0; 3],
            has_hemi: false,
        };
        for l in &self.lights {
            match l {
                Light::Directional { dir, color, intensity } => {
                    if (out.dir_count as usize) >= MAX_DIR_LIGHTS {
                        continue;
                    }
                    let d = if dir.length_squared() > 1e-12 {
                        dir.normalize()
                    } else {
                        Vec3::new(0.35, -0.7, -0.9).normalize()
                    };
                    let i = out.dir_count as usize;
                    out.dir[i] = [d.x, d.y, d.z, *intensity];
                    out.dir_color[i] = [color[0], color[1], color[2], 0.0];
                    out.dir_count += 1;
                }
                Light::Point { pos, color, intensity, range } => {
                    if (out.point_count as usize) >= MAX_POINT_LIGHTS {
                        continue;
                    }
                    let i = out.point_count as usize;
                    out.point[i] = [pos.x, pos.y, pos.z, *range];
                    out.point_color[i] = [color[0], color[1], color[2], *intensity];
                    out.point_count += 1;
                }
                Light::Spot { pos, dir, color, intensity, range, inner_cone_deg, outer_cone_deg } => {
                    if (out.spot_count as usize) >= MAX_SPOT_LIGHTS {
                        continue;
                    }
                    let i = out.spot_count as usize;
                    let d = if dir.length_squared() > 1e-12 { dir.normalize() } else { Vec3::NEG_Y };
                    let inner = inner_cone_deg.clamp(0.0, 89.0).to_radians().cos();
                    let outer = outer_cone_deg.clamp(inner_cone_deg.clamp(0.0, 89.0) + 0.1, 89.9).to_radians().cos();
                    out.spot_pos[i] = [pos.x, pos.y, pos.z, *range];
                    out.spot_dir[i] = [d.x, d.y, d.z, inner];
                    out.spot_color[i] = [color[0], color[1], color[2], *intensity];
                    out.spot_params[i] = [outer, 0.0, 0.0, 0.0];
                    out.spot_count += 1;
                }
                Light::Hemisphere { sky_color, ground_color, intensity } => {
                    out.has_hemi = true;
                    for c in 0..3 {
                        out.hemi_sky[c] += sky_color[c] * *intensity;
                        out.hemi_ground[c] += ground_color[c] * *intensity;
                    }
                }
                Light::Ambient { .. } => {}
            }
        }
        // Keep the previous default key light when no directional/spot/point/environment was named,
        // or when no directional light was supplied in legacy scenes.
        if out.dir_count == 0 && out.spot_count == 0 && self.environment.intensity <= 0.0 {
            let d = Vec3::new(0.35, -0.7, -0.9).normalize();
            out.dir[0] = [d.x, d.y, d.z, 1.0];
            out.dir_color[0] = [1.0, 1.0, 1.0, 0.0];
            out.dir_count = 1;
        }
        out
    }

    /// Indices of visible meshes whose world sphere intersects the view frustum.
    pub fn visible_meshes(&self, view_proj: &Mat4) -> Vec<usize> {
        let planes = frustum_planes(view_proj);
        self.meshes
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                if !m.visible {
                    return false;
                }
                let (c, r) = m.world_sphere();
                sphere_visible(&planes, Vec3::from(c), r)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Raycast against all visible meshes and their instances, returning hits sorted nearest-first.
    pub fn raycast(&self, origin: Vec3, dir: Vec3) -> Vec<RaycastHit> {
        let dir = dir.normalize_or_zero();
        if dir.length_squared() < 1e-9 {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for (mi, mesh) in self.meshes.iter().enumerate() {
            if !mesh.visible {
                continue;
            }
            let (sc, sr) = mesh.world_sphere();
            if !ray_intersects_sphere(origin, dir, Vec3::from(sc), sr) {
                continue;
            }
            let (verts, indices) = mesh.geometry.triangles();
            let matrices = mesh.world_matrices();
            for (ii, world) in matrices.iter().enumerate() {
                let c = world.transform_point3(Vec3::from(mesh.bounds.0));
                let r = mesh.bounds.1
                    * world
                        .x_axis
                        .truncate()
                        .length()
                        .max(world.y_axis.truncate().length())
                        .max(world.z_axis.truncate().length())
                        .max(1e-9);
                if !ray_intersects_sphere(origin, dir, c, r) {
                    continue;
                }
                let inv = world.inverse();
                let local_o = inv.transform_point3(origin);
                let local_d = inv.transform_vector3(dir);
                let mut best_t = f32::INFINITY;
                let mut best_n = Vec3::Y;
                for tri in indices.chunks_exact(3) {
                    let v0 = Vec3::from(verts[tri[0] as usize].pos);
                    let v1 = Vec3::from(verts[tri[1] as usize].pos);
                    let v2 = Vec3::from(verts[tri[2] as usize].pos);
                    if let Some((t, u, v)) = ray_triangle(local_o, local_d, v0, v1, v2) {
                        if t > 1e-5 && t < best_t {
                            best_t = t;
                            let n0 = Vec3::from(verts[tri[0] as usize].normal);
                            let n1 = Vec3::from(verts[tri[1] as usize].normal);
                            let n2 = Vec3::from(verts[tri[2] as usize].normal);
                            best_n = (n0 * (1.0 - u - v) + n1 * u + n2 * v).normalize_or_zero();
                        }
                    }
                }
                if best_t.is_finite() {
                    let hit_local = local_o + local_d * best_t;
                    let hit_world = world.transform_point3(hit_local);
                    let dist = (hit_world - origin).dot(dir);
                    if dist > 0.0 {
                        let normal_mat = inv.transpose();
                        let wn = normal_mat.transform_vector3(best_n).normalize_or_zero();
                        hits.push(RaycastHit {
                            mesh_index: mi,
                            instance_index: ii,
                            distance: dist,
                            point: hit_world.to_array(),
                            normal: wn.to_array(),
                            name: mesh.name.clone(),
                        });
                    }
                }
            }
        }
        hits.sort_by(|a, b| a.distance.partial_cmp(&b.distance).unwrap_or(std::cmp::Ordering::Equal));
        hits
    }

    /// Raycast from array origin + direction (convenience for crates without a `glam` dependency).
    pub fn raycast_arr(&self, origin: [f32; 3], dir: [f32; 3]) -> Vec<RaycastHit> {
        self.raycast(Vec3::from(origin), Vec3::from(dir))
    }

    /// Raycast from normalized viewport coordinates `(nx, ny)` in `[0, 1]` (top-left origin).
    pub fn raycast_screen(&self, nx: f32, ny: f32, width: f32, height: f32) -> Vec<RaycastHit> {
        let (origin, dir) = self.camera.screen_ray(nx, ny, width, height);
        self.raycast(origin, dir)
    }
}

fn ray_intersects_sphere(o: Vec3, d: Vec3, c: Vec3, r: f32) -> bool {
    let oc = o - c;
    let b = oc.dot(d);
    let c_val = oc.dot(oc) - r * r;
    if c_val <= 0.0 {
        return true;
    }
    if b > 0.0 {
        return false;
    }
    b * b - c_val >= 0.0
}

fn ray_triangle(o: Vec3, d: Vec3, v0: Vec3, v1: Vec3, v2: Vec3) -> Option<(f32, f32, f32)> {
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-7 {
        return None;
    }
    let inv_det = 1.0 / det;
    let t_vec = o - v0;
    let u = t_vec.dot(p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = t_vec.cross(e1);
    let v = d.dot(q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv_det;
    if t > 0.0 { Some((t, u, v)) } else { None }
}

/// `M = T(pos) * Ry(yaw) * Rx(pitch) * Rz(roll) * S(scale)`, angles in degrees.
pub fn mat4_from_trs(pos: [f32; 3], euler_deg: [f32; 3], scale: [f32; 3]) -> Mat4 {
    let t = Mat4::from_translation(Vec3::from(pos));
    let r = Mat4::from_euler(
        EulerRot::YXZ,
        euler_deg[1].to_radians(),
        euler_deg[0].to_radians(),
        euler_deg[2].to_radians(),
    );
    let s = Mat4::from_scale(Vec3::from(scale));
    t * r * s
}

/// Six inward-facing frustum planes (normal + distance) for NDC x/y in [-1,1], z in [0,1].
pub fn frustum_planes(vp: &Mat4) -> [Vec4; 6] {
    let row = |i: usize| Vec4::new(vp.x_axis[i], vp.y_axis[i], vp.z_axis[i], vp.w_axis[i]);
    let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
    let norm = |mut p: Vec4| {
        let l = p.truncate().length().max(1e-9);
        p /= l;
        p
    };
    [
        norm(r3 + r0), // left
        norm(r3 - r0), // right
        norm(r3 + r1), // bottom
        norm(r3 - r1), // top
        norm(r2),      // near (z >= 0)
        norm(r3 - r2), // far  (z <= w)
    ]
}

/// True when the sphere is (at least partly) inside every frustum plane.
pub fn sphere_visible(planes: &[Vec4; 6], center: Vec3, radius: f32) -> bool {
    planes.iter().all(|p| p.truncate().dot(center) + p.w >= -radius)
}

// -------------------------------------------------------------------------------------------
// Shadow views
// -------------------------------------------------------------------------------------------

/// Sphere around every shadow-casting visible mesh in the scene.
pub fn scene_sphere(meshes: &[Mesh]) -> (Vec3, f32) {
    let (mut centre, mut radius) = (Vec3::ZERO, 0.0f32);
    let mut first = true;
    for m in meshes.iter().filter(|m| m.visible) {
        let (c, r) = m.world_sphere();
        let c = Vec3::from(c);
        if first {
            (centre, radius) = (c, r);
            first = false;
            continue;
        }
        let d = c.distance(centre);
        if d + r > radius {
            if d + radius > r {
                let grown = (radius + d + r) * 0.5;
                centre = centre + (c - centre) * ((d + r - grown) / d.max(1e-6));
                radius = grown;
            } else {
                (centre, radius) = (c, r);
            }
        }
    }
    (centre, radius.max(1.0))
}

fn shadow_up(dir: Vec3) -> Vec3 {
    if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y }
}

/// Directional shadow map view-projection: an orthographic box around the scene, looking along
/// the light's travel direction, with texel snapping to suppress shadow-edge swimming.
pub fn directional_shadow_vp(centre: Vec3, radius: f32, travel_dir: Vec3) -> Mat4 {
    directional_shadow_vp_snapped(centre, radius, travel_dir, 0)
}

pub fn directional_shadow_vp_snapped(centre: Vec3, radius: f32, travel_dir: Vec3, map_size: u32) -> Mat4 {
    let r = radius.max(0.05);
    let dir = if travel_dir.length_squared() > 1e-12 {
        travel_dir.normalize()
    } else {
        Vec3::new(0.35, -0.7, -0.9).normalize()
    };
    let eye = centre - dir * (r * 2.0);
    let view = glam::camera::rh::view::look_at_mat4(eye, centre, shadow_up(dir));
    let mut proj = glam::camera::rh::proj::directx::orthographic(-r, r, -r, r, 0.01, r * 4.0);
    if map_size >= 16 {
        let shadow_origin = (proj * view) * Vec4::new(0.0, 0.0, 0.0, 1.0);
        let half = map_size as f32 * 0.5;
        let sx = shadow_origin.x * half;
        let sy = shadow_origin.y * half;
        let rx = (sx.round() - sx) / half;
        let ry = (sy.round() - sy) / half;
        proj.w_axis.x += rx;
        proj.w_axis.y += ry;
    }
    proj * view
}

/// Six 90° view-projections of a point light's cube-map shadow `[+X, -X, +Y, -Y, +Z, -Z]`.
pub fn point_shadow_vps(pos: Vec3, range: f32) -> [Mat4; 6] {
    let far = range.max(1.0);
    let near = (far * 0.01).max(0.01);
    let proj = glam::camera::rh::proj::directx::perspective(90f32.to_radians(), 1.0, near, far);
    let faces: [(Vec3, Vec3); 6] = [
        (Vec3::X, Vec3::NEG_Y),
        (Vec3::NEG_X, Vec3::NEG_Y),
        (Vec3::Y, Vec3::Z),
        (Vec3::NEG_Y, Vec3::NEG_Z),
        (Vec3::Z, Vec3::NEG_Y),
        (Vec3::NEG_Z, Vec3::NEG_Y),
    ];
    faces.map(|(forward, up)| proj * glam::camera::rh::view::look_at_mat4(pos, pos + forward, up))
}

// -------------------------------------------------------------------------------------------
// Procedural geometry
// -------------------------------------------------------------------------------------------

/// Unit box, side 1 centred on the origin, with per-face normals (24 verts).
pub fn build_box() -> (Vec<Vertex3>, Vec<u32>) {
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([1.0, 0.0, 0.0], [[0.5, -0.5, -0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5]]),
        ([-1.0, 0.0, 0.0], [[-0.5, -0.5, 0.5], [-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [-0.5, 0.5, 0.5]]),
        ([0.0, 1.0, 0.0], [[-0.5, 0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5]]),
        ([0.0, -1.0, 0.0], [[-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, -0.5, -0.5], [-0.5, -0.5, -0.5]]),
        ([0.0, 0.0, 1.0], [[-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, -0.5, 0.5]]),
        ([0.0, 0.0, -1.0], [[0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5], [-0.5, -0.5, -0.5]]),
    ];
    let mut verts = Vec::with_capacity(24);
    let mut idx = Vec::with_capacity(36);
    let face_uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    for (n, corners) in faces {
        let base = verts.len() as u32;
        for (i, p) in corners.into_iter().enumerate() {
            verts.push(Vertex3 { pos: p, normal: n, uv: face_uv[i] });
        }
        idx.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
    }
    (verts, idx)
}

/// 1x1 plane in XY facing +Z.
pub fn build_plane() -> (Vec<Vertex3>, Vec<u32>) {
    build_plane_subdivided(1, 1)
}

/// Subdivided 1x1 plane in XY facing +Z.
pub fn build_plane_subdivided(segs_x: usize, segs_y: usize) -> (Vec<Vertex3>, Vec<u32>) {
    let sx = segs_x.clamp(1, 256);
    let sy = segs_y.clamp(1, 256);
    let mut verts = Vec::with_capacity((sx + 1) * (sy + 1));
    let mut idx = Vec::with_capacity(sx * sy * 6);
    for y in 0..=sy {
        let v = y as f32 / sy as f32;
        for x in 0..=sx {
            let u = x as f32 / sx as f32;
            verts.push(Vertex3 {
                pos: [u - 0.5, v - 0.5, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [u, v],
            });
        }
    }
    let row = (sx + 1) as u32;
    for y in 0..sy as u32 {
        for x in 0..sx as u32 {
            let a = y * row + x;
            let b = a + 1;
            let c = a + row + 1;
            let d = a + row;
            idx.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    (verts, idx)
}

/// Smooth UV sphere, radius 0.5 (32 segments x 24 rings), with clean seam UVs.
pub fn build_sphere() -> (Vec<Vertex3>, Vec<u32>) {
    build_sphere_detailed(32, 24)
}

/// Parameterized UV sphere, radius 0.5.
pub fn build_sphere_detailed(segs: usize, rings: usize) -> (Vec<Vertex3>, Vec<u32>) {
    let segs = segs.clamp(6, 128);
    let rings = rings.clamp(4, 96);
    let mut verts = Vec::with_capacity((rings + 1) * (segs + 1));
    let mut idx = Vec::with_capacity(rings * segs * 6);
    for j in 0..=rings {
        let v = j as f32 / rings as f32;
        let theta = std::f32::consts::PI * v;
        let (st, ct) = (theta.sin(), theta.cos());
        for i in 0..=segs {
            let u = i as f32 / segs as f32;
            let phi = std::f32::consts::TAU * u;
            let (sp, cp) = (phi.sin(), phi.cos());
            let n = [st * cp, ct, st * sp];
            verts.push(Vertex3 { pos: [n[0] * 0.5, n[1] * 0.5, n[2] * 0.5], normal: n, uv: [u, v] });
        }
    }
    let stride = (segs + 1) as u32;
    for j in 0..rings as u32 {
        for i in 0..segs as u32 {
            let a = j * stride + i;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            // Outward CCW winding: phi goes +X -> +Z (clockwise seen from +Y), so
            // stepping to (i+1) moves right; (a, b, c) faces outward.
            if j > 0 {
                idx.extend_from_slice(&[a, b, c]);
            }
            if j + 1 < rings as u32 {
                idx.extend_from_slice(&[b, d, c]);
            }
        }
    }
    (verts, idx)
}

/// Cylinder (or frustum when `radius_top != radius_bottom`) centered at origin, axis along Y.
pub fn build_cylinder(radius_top: f32, radius_bottom: f32, height: f32, segs: usize) -> (Vec<Vertex3>, Vec<u32>) {
    let segs = segs.clamp(6, 128);
    let rt = radius_top.max(0.0);
    let rb = radius_bottom.max(0.0);
    let half_h = height.max(1e-4) * 0.5;
    let slope = (rb - rt) / height.max(1e-4);
    let mut verts = Vec::new();
    let mut idx = Vec::new();

    // Barrel
    let base = verts.len() as u32;
    for j in 0..=1 {
        let (y, r, v) = if j == 0 { (half_h, rt, 0.0) } else { (-half_h, rb, 1.0) };
        for i in 0..=segs {
            let u = i as f32 / segs as f32;
            let phi = std::f32::consts::TAU * u;
            let (sp, cp) = (phi.sin(), phi.cos());
            let n = Vec3::new(cp, slope, sp).normalize_or_zero();
            verts.push(Vertex3 { pos: [cp * r, y, sp * r], normal: n.to_array(), uv: [u, v] });
        }
    }
    let stride = (segs + 1) as u32;
    for i in 0..segs as u32 {
        let a = base + i;
        let b = a + 1;
        let c = a + stride;
        let d = c + 1;
        idx.extend_from_slice(&[a, b, c, b, d, c]);
    }

    // Top cap (+Y)
    if rt > 1e-5 {
        let center = verts.len() as u32;
        verts.push(Vertex3 { pos: [0.0, half_h, 0.0], normal: [0.0, 1.0, 0.0], uv: [0.5, 0.5] });
        let ring = verts.len() as u32;
        for i in 0..=segs {
            let phi = std::f32::consts::TAU * i as f32 / segs as f32;
            let (sp, cp) = (phi.sin(), phi.cos());
            verts.push(Vertex3 {
                pos: [cp * rt, half_h, sp * rt],
                normal: [0.0, 1.0, 0.0],
                uv: [cp * 0.5 + 0.5, sp * 0.5 + 0.5],
            });
        }
        for i in 0..segs as u32 {
            idx.extend_from_slice(&[center, ring + i + 1, ring + i]);
        }
    }

    // Bottom cap (-Y)
    if rb > 1e-5 {
        let center = verts.len() as u32;
        verts.push(Vertex3 { pos: [0.0, -half_h, 0.0], normal: [0.0, -1.0, 0.0], uv: [0.5, 0.5] });
        let ring = verts.len() as u32;
        for i in 0..=segs {
            let phi = std::f32::consts::TAU * i as f32 / segs as f32;
            let (sp, cp) = (phi.sin(), phi.cos());
            verts.push(Vertex3 {
                pos: [cp * rb, -half_h, sp * rb],
                normal: [0.0, -1.0, 0.0],
                uv: [cp * 0.5 + 0.5, sp * 0.5 + 0.5],
            });
        }
        for i in 0..segs as u32 {
            idx.extend_from_slice(&[center, ring + i, ring + i + 1]);
        }
    }
    (verts, idx)
}

/// Cone centered at origin, apex at +height/2, base at -height/2.
pub fn build_cone(radius: f32, height: f32, segs: usize) -> (Vec<Vertex3>, Vec<u32>) {
    build_cylinder(0.0, radius, height, segs)
}

/// Torus centered at origin lying in the XZ plane (hole along Y).
pub fn build_torus(radius: f32, tube: f32, radial_segs: usize, tubular_segs: usize) -> (Vec<Vertex3>, Vec<u32>) {
    let rs = radial_segs.clamp(6, 96);
    let ts = tubular_segs.clamp(8, 128);
    let mut verts = Vec::with_capacity((rs + 1) * (ts + 1));
    let mut idx = Vec::with_capacity(rs * ts * 6);
    for j in 0..=rs {
        let v_frac = j as f32 / rs as f32;
        let v = std::f32::consts::TAU * v_frac;
        let (sv, cv) = (v.sin(), v.cos());
        for i in 0..=ts {
            let u_frac = i as f32 / ts as f32;
            let u = std::f32::consts::TAU * u_frac;
            let (su, cu) = (u.sin(), u.cos());
            let r_pos = radius + tube * cv;
            let pos = [r_pos * cu, tube * sv, r_pos * su];
            let n = [cv * cu, sv, cv * su];
            verts.push(Vertex3 { pos, normal: n, uv: [u_frac * 2.0, v_frac] });
        }
    }
    let stride = (ts + 1) as u32;
    for j in 0..rs as u32 {
        for i in 0..ts as u32 {
            let a = j * stride + i;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            idx.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    (verts, idx)
}

/// Capsule centered at origin along Y: cylinder of `length` capped by two hemispheres of `radius`.
pub fn build_capsule(radius: f32, length: f32, cap_segs: usize, radial_segs: usize) -> (Vec<Vertex3>, Vec<u32>) {
    let cs = cap_segs.clamp(4, 32);
    let rs = radial_segs.clamp(8, 96);
    let half = length.max(0.0) * 0.5;
    let total_h = (length + 2.0 * radius).max(1e-4);
    let mut rings_data: Vec<(f32, f32, f32, f32)> = Vec::new(); // (y, ring_r, ny, nr)
    // Top hemisphere: theta from 0 (north pole) to PI/2
    for j in 0..=cs {
        let t = (j as f32 / cs as f32) * std::f32::consts::FRAC_PI_2;
        let (st, ct) = (t.sin(), t.cos());
        rings_data.push((half + ct * radius, st * radius, ct, st));
    }
    // Bottom hemisphere: theta from PI/2 to PI
    for j in 0..=cs {
        let t = std::f32::consts::FRAC_PI_2 + (j as f32 / cs as f32) * std::f32::consts::FRAC_PI_2;
        let (st, ct) = (t.sin(), t.cos());
        rings_data.push((-half + ct * radius, st * radius, ct, st));
    }
    let mut verts = Vec::with_capacity(rings_data.len() * (rs + 1));
    for &(y, ring_r, ny, nr) in &rings_data {
        let v = 0.5 - y / total_h;
        for i in 0..=rs {
            let u = i as f32 / rs as f32;
            let phi = std::f32::consts::TAU * u;
            let (sp, cp) = (phi.sin(), phi.cos());
            verts.push(Vertex3 {
                pos: [cp * ring_r, y, sp * ring_r],
                normal: [cp * nr, ny, sp * nr],
                uv: [u, v],
            });
        }
    }
    let stride = (rs + 1) as u32;
    let mut idx = Vec::new();
    for j in 0..(rings_data.len() - 1) as u32 {
        for i in 0..rs as u32 {
            let a = j * stride + i;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            if j > 0 {
                idx.extend_from_slice(&[a, b, c]);
            }
            if (j as usize) + 2 < rings_data.len() {
                idx.extend_from_slice(&[b, d, c]);
            }
        }
    }
    (verts, idx)
}

/// Geodesic icosphere of radius 0.5 with `subdivisions` (0..=4).
pub fn build_icosphere(subdivisions: u32) -> (Vec<Vertex3>, Vec<u32>) {
    let sub = subdivisions.min(4);
    let t = (1.0 + 5.0f32.sqrt()) * 0.5;
    let mut pts: Vec<Vec3> = vec![
        Vec3::new(-1.0, t, 0.0), Vec3::new(1.0, t, 0.0), Vec3::new(-1.0, -t, 0.0), Vec3::new(1.0, -t, 0.0),
        Vec3::new(0.0, -1.0, t), Vec3::new(0.0, 1.0, t), Vec3::new(0.0, -1.0, -t), Vec3::new(0.0, 1.0, -t),
        Vec3::new(t, 0.0, -1.0), Vec3::new(t, 0.0, 1.0), Vec3::new(-t, 0.0, -1.0), Vec3::new(-t, 0.0, 1.0),
    ]
    .into_iter()
    .map(|v| v.normalize())
    .collect();
    let mut tris: Vec<[u32; 3]> = vec![
        [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11],
        [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
        [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9],
        [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
    ];
    for _ in 0..sub {
        let mut mid_cache: HashMap<(u32, u32), u32> = HashMap::new();
        let mut next = Vec::with_capacity(tris.len() * 4);
        let mut midpoint = |a: u32, b: u32, pts: &mut Vec<Vec3>| -> u32 {
            let key = if a < b { (a, b) } else { (b, a) };
            if let Some(&id) = mid_cache.get(&key) {
                return id;
            }
            let m = (pts[a as usize] + pts[b as usize]).normalize();
            let id = pts.len() as u32;
            pts.push(m);
            mid_cache.insert(key, id);
            id
        };
        for [a, b, c] in tris {
            let ab = midpoint(a, b, &mut pts);
            let bc = midpoint(b, c, &mut pts);
            let ca = midpoint(c, a, &mut pts);
            next.push([a, ab, ca]);
            next.push([b, bc, ab]);
            next.push([c, ca, bc]);
            next.push([ab, bc, ca]);
        }
        tris = next;
    }
    let verts = pts
        .into_iter()
        .map(|n| {
            let u = 0.5 + n.z.atan2(n.x) / std::f32::consts::TAU;
            let v = 0.5 - n.y.clamp(-1.0, 1.0).asin() / std::f32::consts::PI;
            Vertex3 { pos: (n * 0.5).to_array(), normal: n.to_array(), uv: [u, v] }
        })
        .collect();
    let indices = tris.into_iter().flat_map(|t| t).collect();
    (verts, indices)
}

/// Area-weighted smooth normals, matching vertex count of `positions`.
pub fn derive_smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![[0.0f32; 3]; positions.len()];
    for tri in indices.chunks_exact(3) {
        let (a, b, c) = (positions[tri[0] as usize], positions[tri[1] as usize], positions[tri[2] as usize]);
        let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        for k in tri {
            for i in 0..3 {
                acc[*k as usize][i] += n[i];
            }
        }
    }
    acc.into_iter()
        .map(|n| {
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if l > 1e-12 { [n[0] / l, n[1] / l, n[2] / l] } else { [0.0, 1.0, 0.0] }
        })
        .collect()
}

// -------------------------------------------------------------------------------------------
// JSON parsing with validation
// -------------------------------------------------------------------------------------------

use serde::Deserialize;

#[derive(Debug, Deserialize, Default)]
struct Desc {
    #[serde(default)]
    camera: CameraDesc,
    #[serde(default)]
    meshes: Vec<MeshDesc>,
    #[serde(default)]
    lights: Vec<LightDesc>,
    #[serde(default)]
    shadows: ShadowsDesc,
    #[serde(default)]
    background: Option<serde_json::Value>,
    #[serde(rename = "clearColor", default)]
    clear_color: Option<serde_json::Value>,
    #[serde(default)]
    environment: Option<serde_json::Value>,
    #[serde(default)]
    fog: Option<serde_json::Value>,
    #[serde(default)]
    post: Option<serde_json::Value>,
}

/// `"shadows": true` or `{ "enabled": true, "mapSize": 2048, "bias": 0.0012, "radius": 1.75, "point": true }`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ShadowsDesc {
    Flag(bool),
    Config {
        #[serde(default = "d_true")]
        enabled: bool,
        #[serde(rename = "mapSize", default = "d_map_size")]
        map_size: u32,
        #[serde(default = "d_bias")]
        bias: f32,
        #[serde(default = "d_shadow_radius")]
        radius: f32,
        #[serde(default = "d_true")]
        point: bool,
    },
}

impl Default for ShadowsDesc {
    fn default() -> Self {
        ShadowsDesc::Config {
            enabled: false,
            map_size: d_map_size(),
            bias: d_bias(),
            radius: d_shadow_radius(),
            point: true,
        }
    }
}

fn d_true() -> bool { true }
fn d_map_size() -> u32 { 2048 }
fn d_bias() -> f32 { 0.0012 }
fn d_shadow_radius() -> f32 { 1.75 }

#[derive(Debug, Deserialize)]
struct CameraDesc {
    #[serde(rename = "fovY", default = "d_fov")]
    fov_y: f32,
    #[serde(default = "d_near")]
    near: f32,
    #[serde(default = "d_far")]
    far: f32,
    #[serde(default = "d_cam_pos")]
    position: [f32; 3],
    #[serde(rename = "lookAt", default = "d_target")]
    look_at: [f32; 3],
    #[serde(default = "d_up")]
    up: [f32; 3],
}

impl Default for CameraDesc {
    fn default() -> Self {
        CameraDesc {
            fov_y: d_fov(),
            near: d_near(),
            far: d_far(),
            position: d_cam_pos(),
            look_at: d_target(),
            up: d_up(),
        }
    }
}

fn d_fov() -> f32 { 60.0 }
fn d_near() -> f32 { 0.1 }
fn d_far() -> f32 { 200.0 }
fn d_cam_pos() -> [f32; 3] { [0.0, 0.0, 5.0] }
fn d_target() -> [f32; 3] { [0.0, 0.0, 0.0] }
fn d_up() -> [f32; 3] { [0.0, 1.0, 0.0] }

#[derive(Debug, Deserialize, Default)]
struct MeshDesc {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    geo: GeoDesc,
    #[serde(default)]
    material: MatDesc,
    #[serde(default)]
    transform: TrDesc,
    #[serde(default)]
    instances: Vec<TrDesc>,
    #[serde(default = "d_true")]
    visible: bool,
}

#[derive(Debug, Deserialize)]
struct GeoDesc {
    #[serde(default = "d_kind")]
    kind: String,
    #[serde(default)]
    size: Option<serde_json::Value>,
    #[serde(default)]
    verts: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    normals: Option<Vec<f32>>,
    #[serde(default)]
    indices: Option<Vec<u32>>,
    #[serde(default)]
    uvs: Option<Vec<f32>>,
    #[serde(default)]
    segments: Option<usize>,
    #[serde(default)]
    rings: Option<usize>,
    #[serde(rename = "radiusTop", default)]
    radius_top: Option<f32>,
    #[serde(rename = "radiusBottom", default)]
    radius_bottom: Option<f32>,
    #[serde(default)]
    radius: Option<f32>,
    #[serde(default)]
    tube: Option<f32>,
    #[serde(default)]
    height: Option<f32>,
    #[serde(default)]
    length: Option<f32>,
    #[serde(default)]
    subdivisions: Option<u32>,
}

impl Default for GeoDesc {
    fn default() -> Self {
        GeoDesc {
            kind: d_kind(),
            size: None,
            verts: None,
            normals: None,
            indices: None,
            uvs: None,
            segments: None,
            rings: None,
            radius_top: None,
            radius_bottom: None,
            radius: None,
            tube: None,
            height: None,
            length: None,
            subdivisions: None,
        }
    }
}

fn d_kind() -> String { "box".to_string() }

#[derive(Debug, Deserialize)]
struct MatDesc {
    #[serde(default)]
    color: Option<serde_json::Value>,
    #[serde(rename = "metal", alias = "metallic", default)]
    metallic: f32,
    #[serde(rename = "rough", alias = "roughness", default = "d_rough")]
    roughness: f32,
    #[serde(default)]
    emissive: Option<serde_json::Value>,
    #[serde(rename = "emissiveIntensity", default = "d_one")]
    emissive_intensity: f32,
    #[serde(rename = "textureId", alias = "map", alias = "baseColorTextureId", default)]
    texture_id: Option<u32>,
    #[serde(rename = "normalTextureId", alias = "normalMap", default)]
    normal_texture_id: Option<u32>,
    #[serde(rename = "normalScale", default = "d_one")]
    normal_scale: f32,
    #[serde(rename = "metallicRoughnessTextureId", alias = "metallicRoughnessMap", alias = "roughnessMap", default)]
    metallic_roughness_texture_id: Option<u32>,
    #[serde(rename = "aoTextureId", alias = "aoMap", default)]
    ao_texture_id: Option<u32>,
    #[serde(rename = "aoIntensity", default = "d_one")]
    ao_intensity: f32,
    #[serde(rename = "emissiveTextureId", alias = "emissiveMap", default)]
    emissive_texture_id: Option<u32>,
    #[serde(default)]
    clearcoat: f32,
    #[serde(rename = "clearcoatRoughness", default = "d_cc_rough")]
    clearcoat_roughness: f32,
    #[serde(rename = "alphaMode", default)]
    alpha_mode: Option<String>,
    #[serde(rename = "alphaCutoff", default = "d_cutoff")]
    alpha_cutoff: f32,
    #[serde(rename = "uvScale", default)]
    uv_scale: Option<serde_json::Value>,
    #[serde(rename = "uvOffset", default)]
    uv_offset: Option<[f32; 2]>,
    #[serde(default)]
    cull: Option<String>,
    #[serde(rename = "doubleSided", default)]
    double_sided: Option<bool>,
    #[serde(rename = "castShadow", default = "d_true")]
    cast_shadow: bool,
    #[serde(rename = "receiveShadow", default = "d_true")]
    receive_shadow: bool,
    #[serde(default)]
    unlit: bool,
}

impl Default for MatDesc {
    fn default() -> Self {
        MatDesc {
            color: None,
            metallic: 0.0,
            roughness: d_rough(),
            emissive: None,
            emissive_intensity: 1.0,
            texture_id: None,
            normal_texture_id: None,
            normal_scale: 1.0,
            metallic_roughness_texture_id: None,
            ao_texture_id: None,
            ao_intensity: 1.0,
            emissive_texture_id: None,
            clearcoat: 0.0,
            clearcoat_roughness: d_cc_rough(),
            alpha_mode: None,
            alpha_cutoff: d_cutoff(),
            uv_scale: None,
            uv_offset: None,
            cull: None,
            double_sided: None,
            cast_shadow: true,
            receive_shadow: true,
            unlit: false,
        }
    }
}

fn d_rough() -> f32 { 0.8 }
fn d_one() -> f32 { 1.0 }
fn d_cc_rough() -> f32 { 0.1 }
fn d_cutoff() -> f32 { 0.5 }

#[derive(Debug, Deserialize)]
struct TrDesc {
    #[serde(default = "d_pos")]
    pos: Vec<f32>,
    #[serde(rename = "rotEulerDeg", alias = "rot", default = "d_rot")]
    rot: Vec<f32>,
    #[serde(default = "d_scl", deserialize_with = "scale_from_json")]
    scale: Vec<f32>,
    #[serde(default)]
    matrix: Option<Vec<f32>>,
}

impl Default for TrDesc {
    fn default() -> Self {
        TrDesc { pos: d_pos(), rot: d_rot(), scale: d_scl(), matrix: None }
    }
}

fn d_pos() -> Vec<f32> { vec![0.0, 0.0, 0.0] }
fn d_rot() -> Vec<f32> { vec![0.0, 0.0, 0.0] }
fn d_scl() -> Vec<f32> { vec![1.0, 1.0, 1.0] }

fn scale_from_json<'de, D>(deserializer: D) -> Result<Vec<f32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(f32),
        Many(Vec<f32>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(v) => vec![v],
        OneOrMany::Many(v) => v,
    })
}

#[derive(Debug, Deserialize)]
struct LightDesc {
    #[serde(default = "d_light_kind")]
    kind: String,
    #[serde(alias = "direction", default = "d_dir")]
    dir: Vec<f32>,
    #[serde(default)]
    color: Option<serde_json::Value>,
    #[serde(rename = "skyColor", default)]
    sky_color: Option<serde_json::Value>,
    #[serde(rename = "groundColor", default)]
    ground_color: Option<serde_json::Value>,
    #[serde(default = "d_intensity")]
    intensity: f32,
    #[serde(alias = "position", default = "d_light_pos")]
    pos: Vec<f32>,
    #[serde(default = "d_range")]
    range: f32,
    #[serde(rename = "innerConeDeg", default = "d_inner_cone")]
    inner_cone_deg: f32,
    #[serde(rename = "outerConeDeg", default = "d_outer_cone")]
    outer_cone_deg: f32,
}

fn d_light_kind() -> String { "dir".to_string() }
fn d_dir() -> Vec<f32> { vec![0.35, -0.7, -0.9] }
fn d_intensity() -> f32 { 1.0 }
fn d_light_pos() -> Vec<f32> { vec![0.0, 0.0, 0.0] }
fn d_range() -> f32 { 0.0 }
fn d_inner_cone() -> f32 { 20.0 }
fn d_outer_cone() -> f32 { 35.0 }

fn f3(name: &str, v: &[f32], what: &str) -> Result<[f32; 3], String> {
    if v.len() != 3 {
        return Err(format!("{name}: {what} must have exactly 3 numbers, got {}", v.len()));
    }
    if v.iter().any(|x| !x.is_finite()) {
        return Err(format!("{name}: {what} must be finite numbers"));
    }
    Ok([v[0], v[1], v[2]])
}

fn parse_color_rgba(name: &str, v: Option<&serde_json::Value>, def: [f32; 4]) -> Result<[f32; 4], String> {
    let Some(val) = v else { return Ok(def) };
    match val {
        serde_json::Value::Array(a) => {
            if a.len() != 3 && a.len() != 4 {
                return Err(format!("{name}: color must have 3 or 4 numbers, got {}", a.len()));
            }
            let mut c = [def[0], def[1], def[2], def[3]];
            for (i, item) in a.iter().enumerate() {
                let Some(n) = item.as_f64().filter(|x| x.is_finite()) else {
                    return Err(format!("{name}: color must be finite numbers"));
                };
                c[i] = n as f32;
            }
            if a.len() == 3 {
                c[3] = 1.0;
            }
            if c[0] > 1.0 || c[1] > 1.0 || c[2] > 1.0 || c[3] > 1.0 {
                for x in &mut c {
                    *x = (*x / 255.0).clamp(0.0, 1.0);
                }
            } else {
                for x in &mut c {
                    *x = x.clamp(0.0, 1.0);
                }
            }
            Ok(c)
        }
        serde_json::Value::String(s) => crate::canvas::parse_color(s)
            .map(|c| [c.r, c.g, c.b, c.a])
            .ok_or_else(|| format!("{name}: invalid color string \"{s}\"")),
        _ => Err(format!("{name}: color must be an array or CSS color string")),
    }
}

fn parse_rgb_hdr(name: &str, v: Option<&serde_json::Value>, def: [f32; 3]) -> Result<[f32; 3], String> {
    let Some(val) = v else { return Ok(def) };
    match val {
        serde_json::Value::Number(n) => {
            let x = n.as_f64().filter(|x| x.is_finite()).ok_or_else(|| format!("{name}: must be finite"))? as f32;
            let x = x.max(0.0);
            Ok([x, x, x])
        }
        serde_json::Value::Array(a) => {
            if a.len() != 3 {
                return Err(format!("{name}: must have exactly 3 numbers, got {}", a.len()));
            }
            let mut out = [0.0f32; 3];
            for (i, item) in a.iter().enumerate() {
                let Some(n) = item.as_f64().filter(|x| x.is_finite()) else {
                    return Err(format!("{name}: must be finite numbers"));
                };
                out[i] = (n as f32).max(0.0);
            }
            Ok(out)
        }
        serde_json::Value::String(s) => crate::canvas::parse_color(s)
            .map(|c| [c.r, c.g, c.b])
            .ok_or_else(|| format!("{name}: invalid color string \"{s}\"")),
        _ => Err(format!("{name}: expected [r,g,b], number, or CSS color string")),
    }
}

fn scale_vec(v: &[f32]) -> Result<[f32; 3], String> {
    match v.len() {
        1 => Ok([v[0], v[0], v[0]]),
        3 => Ok([v[0], v[1], v[2]]),
        n => Err(format!("transform.scale must have 1 or 3 numbers, got {n}")),
    }
}

fn parse_geo_size(v: Option<&serde_json::Value>) -> Vec<f32> {
    match v {
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|x| x.is_finite() && *x > 0.0).map(|x| vec![x as f32]).unwrap_or_default(),
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|x| x.as_f64().filter(|n| n.is_finite() && *n > 0.0).map(|n| n as f32)).collect(),
        _ => Vec::new(),
    }
}

fn parse_transform_desc(tag: &str, tr: &TrDesc, extra_scale: [f32; 3]) -> Result<Mat4, String> {
    if let Some(v) = &tr.matrix {
        if v.len() != 16 || v.iter().any(|x| !x.is_finite()) {
            return Err(format!("{tag}.transform.matrix must be 16 finite numbers, got {}", v.len()));
        }
        let mut a = [0.0f32; 16];
        a.copy_from_slice(v);
        return Ok(Mat4::from_cols_array(&a));
    }
    let pos = f3(tag, &tr.pos, "transform.pos")?;
    let rot = f3(tag, &tr.rot, "transform.rotEulerDeg")?;
    if tr.scale.iter().any(|x| !x.is_finite()) {
        return Err(format!("{tag}: transform.scale must be finite numbers"));
    }
    let mut scl = scale_vec(&tr.scale).map_err(|e| format!("{tag}: {e}"))?;
    scl[0] *= extra_scale[0];
    scl[1] *= extra_scale[1];
    scl[2] *= extra_scale[2];
    Ok(mat4_from_trs(pos, rot, scl))
}

fn parse_material_desc(tag: &str, mat: &MatDesc) -> Result<Material, String> {
    let base_color = parse_color_rgba(&format!("{tag}.material"), mat.color.as_ref(), [1.0, 1.0, 1.0, 1.0])?;
    if !mat.metallic.is_finite() || !(0.0..=1.0).contains(&mat.metallic) {
        return Err(format!("{tag}.material.metal must be in [0, 1], got {}", mat.metallic));
    }
    if !mat.roughness.is_finite() || !(0.0..=1.0).contains(&mat.roughness) {
        return Err(format!("{tag}.material.rough must be in [0, 1], got {}", mat.roughness));
    }
    let cull = match mat.cull.as_deref() {
        Some("none") => FaceCull::None,
        Some("back") => FaceCull::Back,
        Some("front") => FaceCull::Front,
        Some(other) => return Err(format!("{tag}.material.cull must be one of none|back|front, got \"{other}\"")),
        None => match mat.double_sided {
            Some(false) => FaceCull::Back,
            _ => FaceCull::None,
        },
    };
    let alpha_mode = match mat.alpha_mode.as_deref().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("opaque") => AlphaMode::Opaque,
        Some("mask") => AlphaMode::Mask,
        Some("blend") => AlphaMode::Blend,
        Some(other) => return Err(format!("{tag}.material.alphaMode must be opaque|mask|blend, got \"{other}\"")),
        None => if base_color[3] < 1.0 { AlphaMode::Blend } else { AlphaMode::Opaque },
    };
    let uv_scale = match &mat.uv_scale {
        Some(serde_json::Value::Number(n)) => {
            let s = n.as_f64().unwrap_or(1.0) as f32;
            [s, s]
        }
        Some(serde_json::Value::Array(a)) if a.len() >= 2 => {
            [a[0].as_f64().unwrap_or(1.0) as f32, a[1].as_f64().unwrap_or(1.0) as f32]
        }
        _ => [1.0, 1.0],
    };
    Ok(Material {
        base_color,
        metallic: mat.metallic,
        roughness: mat.roughness,
        emissive: parse_rgb_hdr(&format!("{tag}.material.emissive"), mat.emissive.as_ref(), [0.0; 3])?,
        emissive_intensity: if mat.emissive_intensity.is_finite() { mat.emissive_intensity.max(0.0) } else { 1.0 },
        texture_id: mat.texture_id,
        normal_texture_id: mat.normal_texture_id,
        normal_scale: if mat.normal_scale.is_finite() { mat.normal_scale.clamp(0.0, 4.0) } else { 1.0 },
        metallic_roughness_texture_id: mat.metallic_roughness_texture_id,
        ao_texture_id: mat.ao_texture_id,
        ao_intensity: if mat.ao_intensity.is_finite() { mat.ao_intensity.clamp(0.0, 2.0) } else { 1.0 },
        emissive_texture_id: mat.emissive_texture_id,
        clearcoat: if mat.clearcoat.is_finite() { mat.clearcoat.clamp(0.0, 1.0) } else { 0.0 },
        clearcoat_roughness: if mat.clearcoat_roughness.is_finite() { mat.clearcoat_roughness.clamp(0.02, 1.0) } else { 0.1 },
        alpha_mode,
        alpha_cutoff: if alpha_mode == AlphaMode::Mask { mat.alpha_cutoff.clamp(0.0, 1.0) } else { 0.0 },
        uv_scale,
        uv_offset: mat.uv_offset.unwrap_or([0.0, 0.0]),
        cull,
        cast_shadow: mat.cast_shadow,
        receive_shadow: mat.receive_shadow,
        unlit: mat.unlit,
    })
}

fn parse_mesh_desc(tag: &str, m: &MeshDesc) -> Result<Mesh, String> {
    let sz = parse_geo_size(m.geo.size.as_ref());
    let at = |i: usize, def: f32| sz.get(i).copied().unwrap_or(def);
    let mut size_scale = [1.0f32; 3];
    let geometry = match m.geo.kind.to_ascii_lowercase().as_str() {
        "box" | "cube" => {
            if !sz.is_empty() {
                let s0 = at(0, 1.0);
                size_scale = [s0, at(1, s0), at(2, s0)];
            }
            Geometry::Box
        }
        "plane" | "quad" => {
            if !sz.is_empty() {
                let s0 = at(0, 1.0);
                size_scale = [s0, at(1, s0), 1.0];
            }
            if let Some(segs) = m.geo.segments.filter(|&s| s > 1) {
                let (verts, indices) = build_plane_subdivided(segs, m.geo.rings.unwrap_or(segs));
                Geometry::Tris { geo_id: next_geo_id(), verts, indices }
            } else {
                Geometry::Plane
            }
        }
        "sphere" | "ball" => {
            if !sz.is_empty() {
                let d = at(0, 0.5) * 2.0;
                size_scale = [d, d, d];
            }
            if m.geo.segments.is_some() || m.geo.rings.is_some() {
                let (verts, indices) = build_sphere_detailed(m.geo.segments.unwrap_or(32), m.geo.rings.unwrap_or(24));
                Geometry::Tris { geo_id: next_geo_id(), verts, indices }
            } else {
                Geometry::Sphere
            }
        }
        "cylinder" => {
            if m.geo.radius_top.is_some() || m.geo.radius_bottom.is_some() || m.geo.radius.is_some() || m.geo.height.is_some() || m.geo.segments.is_some() {
                let r = m.geo.radius.unwrap_or(0.5);
                let rt = m.geo.radius_top.unwrap_or(r);
                let rb = m.geo.radius_bottom.unwrap_or(r);
                let h = m.geo.height.unwrap_or(1.0);
                let (verts, indices) = build_cylinder(rt, rb, h, m.geo.segments.unwrap_or(32));
                Geometry::Tris { geo_id: next_geo_id(), verts, indices }
            } else {
                if !sz.is_empty() {
                    let s0 = at(0, 1.0);
                    size_scale = [s0, at(1, s0), s0];
                }
                Geometry::Cylinder
            }
        }
        "cone" => {
            if m.geo.radius.is_some() || m.geo.height.is_some() || m.geo.segments.is_some() {
                let (verts, indices) = build_cone(m.geo.radius.unwrap_or(0.5), m.geo.height.unwrap_or(1.0), m.geo.segments.unwrap_or(32));
                Geometry::Tris { geo_id: next_geo_id(), verts, indices }
            } else {
                if !sz.is_empty() {
                    let s0 = at(0, 1.0);
                    size_scale = [s0, at(1, s0), s0];
                }
                Geometry::Cone
            }
        }
        "torus" => {
            if m.geo.radius.is_some() || m.geo.tube.is_some() || m.geo.segments.is_some() || m.geo.rings.is_some() {
                let (verts, indices) = build_torus(
                    m.geo.radius.unwrap_or(0.5),
                    m.geo.tube.unwrap_or(0.18),
                    m.geo.rings.unwrap_or(24),
                    m.geo.segments.unwrap_or(48),
                );
                Geometry::Tris { geo_id: next_geo_id(), verts, indices }
            } else {
                if !sz.is_empty() {
                    let s0 = at(0, 1.0);
                    size_scale = [s0, s0, s0];
                }
                Geometry::Torus
            }
        }
        "capsule" => {
            if m.geo.radius.is_some() || m.geo.length.is_some() || m.geo.segments.is_some() {
                let (verts, indices) = build_capsule(
                    m.geo.radius.unwrap_or(0.3),
                    m.geo.length.unwrap_or(0.6),
                    m.geo.rings.unwrap_or(12),
                    m.geo.segments.unwrap_or(28),
                );
                Geometry::Tris { geo_id: next_geo_id(), verts, indices }
            } else {
                if !sz.is_empty() {
                    let s0 = at(0, 1.0);
                    size_scale = [s0, s0, s0];
                }
                Geometry::Capsule
            }
        }
        "icosphere" => {
            if let Some(sub) = m.geo.subdivisions {
                let (verts, indices) = build_icosphere(sub);
                Geometry::Tris { geo_id: next_geo_id(), verts, indices }
            } else {
                if !sz.is_empty() {
                    let d = at(0, 0.5) * 2.0;
                    size_scale = [d, d, d];
                }
                Geometry::Icosphere
            }
        }
        "tris" | "triangles" => {
            let raw = m.geo.verts.as_ref().ok_or_else(|| format!("{tag}.geo: kind \"tris\" needs \"verts\""))?;
            let mut positions: Vec<[f32; 3]> = Vec::new();
            if raw.first().is_some_and(|v| v.is_array()) {
                for (j, v) in raw.iter().enumerate() {
                    let a = v.as_array().unwrap();
                    if a.len() != 3 || a.iter().any(|x| !x.as_f64().is_some_and(f64::is_finite)) {
                        return Err(format!("{tag}.geo.verts[{j}]: must be [x, y, z] finite numbers"));
                    }
                    positions.push([a[0].as_f64().unwrap() as f32, a[1].as_f64().unwrap() as f32, a[2].as_f64().unwrap() as f32]);
                }
            } else {
                let flat: Vec<f32> = raw
                    .iter()
                    .map(|v| v.as_f64().filter(|x| x.is_finite()).unwrap_or(f64::NAN) as f32)
                    .collect();
                if flat.iter().any(|x| !x.is_finite()) {
                    return Err(format!("{tag}.geo.verts: must be finite numbers"));
                }
                if flat.len() % 3 != 0 {
                    return Err(format!("{tag}.geo.verts: length must be a multiple of 3, got {}", flat.len()));
                }
                positions = flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            }
            if positions.len() < 3 {
                return Err(format!("{tag}.geo.verts: need at least 3 vertices, got {}", positions.len()));
            }
            if positions.len() > 2_000_000 {
                return Err(format!("{tag}.geo.verts: over the 2M-vertex cap"));
            }
            let indices: Vec<u32> = match &m.geo.indices {
                Some(ix) => {
                    for (j, k) in ix.iter().enumerate() {
                        if *k as usize >= positions.len() {
                            return Err(format!("{tag}.geo.indices[{j}]: index {k} out of range ({})", positions.len()));
                        }
                    }
                    if ix.len() % 3 != 0 {
                        return Err(format!("{tag}.geo.indices: length must be a multiple of 3, got {}", ix.len()));
                    }
                    ix.clone()
                }
                None => {
                    if positions.len() % 3 != 0 {
                        return Err(format!("{tag}.geo: without indices, verts must form whole triangles (multiple of 3 vertices)"));
                    }
                    (0..positions.len() as u32).collect()
                }
            };
            let normals: Vec<[f32; 3]> = match &m.geo.normals {
                Some(n) => {
                    if n.len() != positions.len() * 3 {
                        return Err(format!("{tag}.geo.normals: need {} numbers (3 per vertex), got {}", positions.len() * 3, n.len()));
                    }
                    if n.iter().any(|x| !x.is_finite()) {
                        return Err(format!("{tag}.geo.normals: must be finite numbers"));
                    }
                    n.chunks_exact(3)
                        .map(|c| {
                            let l = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
                            if l > 1e-12 { [c[0] / l, c[1] / l, c[2] / l] } else { [0.0, 1.0, 0.0] }
                        })
                        .collect()
                }
                None => derive_smooth_normals(&positions, &indices),
            };
            let uvs: Vec<[f32; 2]> = match &m.geo.uvs {
                Some(u) => {
                    if u.len() != positions.len() * 2 {
                        return Err(format!("{tag}.geo.uvs: need {} numbers (2 per vertex), got {}", positions.len() * 2, u.len()));
                    }
                    u.chunks_exact(2).map(|c| [c[0], c[1]]).collect()
                }
                None => positions.iter().map(|p| [p[0] + 0.5, p[1] + 0.5]).collect(),
            };
            let verts = positions
                .into_iter()
                .zip(normals)
                .zip(uvs)
                .map(|((pos, normal), uv)| Vertex3 { pos, normal, uv })
                .collect();
            Geometry::Tris { geo_id: next_geo_id(), verts, indices }
        }
        other => return Err(format!("{tag}.geo.kind must be one of box|plane|sphere|cylinder|cone|torus|capsule|icosphere|tris, got \"{other}\"")),
    };
    let material = parse_material_desc(tag, &m.material)?;
    let transform = parse_transform_desc(tag, &m.transform, size_scale)?;
    let bounds = geometry.bounds();
    let mut instances = Vec::with_capacity(m.instances.len());
    for (j, it) in m.instances.iter().enumerate() {
        instances.push(parse_transform_desc(&format!("{tag}.instances[{j}]"), it, size_scale)?);
    }
    Ok(Mesh { name: m.name.clone(), geometry, material, transform, instances, bounds, visible: m.visible })
}

fn parse_light_desc(tag: &str, l: &LightDesc) -> Result<Light, String> {
    if !l.intensity.is_finite() || l.intensity < 0.0 {
        return Err(format!("{tag}: intensity must be >= 0, got {}", l.intensity));
    }
    match l.kind.to_ascii_lowercase().as_str() {
        "dir" | "directional" => {
            let dir = f3(tag, &l.dir, "dir")?;
            let color = parse_rgb_hdr(tag, l.color.as_ref(), [1.0, 1.0, 1.0])?;
            Ok(Light::Directional { dir: Vec3::from(dir), color, intensity: l.intensity })
        }
        "ambient" => {
            let color = parse_rgb_hdr(tag, l.color.as_ref(), [1.0, 1.0, 1.0])?;
            Ok(Light::Ambient { color, intensity: l.intensity })
        }
        "hemisphere" | "hemi" => {
            let sky_color = parse_rgb_hdr(tag, l.sky_color.as_ref().or(l.color.as_ref()), [0.65, 0.8, 1.0])?;
            let ground_color = parse_rgb_hdr(tag, l.ground_color.as_ref(), [0.22, 0.2, 0.18])?;
            Ok(Light::Hemisphere { sky_color, ground_color, intensity: l.intensity })
        }
        "point" => {
            let pos = f3(tag, &l.pos, "pos")?;
            let color = parse_rgb_hdr(tag, l.color.as_ref(), [1.0, 1.0, 1.0])?;
            if !l.range.is_finite() || l.range < 0.0 {
                return Err(format!("{tag}: range must be >= 0, got {}", l.range));
            }
            Ok(Light::Point { pos: Vec3::from(pos), color, intensity: l.intensity, range: l.range })
        }
        "spot" => {
            let pos = f3(tag, &l.pos, "pos")?;
            let dir = f3(tag, &l.dir, "dir")?;
            let color = parse_rgb_hdr(tag, l.color.as_ref(), [1.0, 1.0, 1.0])?;
            if !l.range.is_finite() || l.range < 0.0 {
                return Err(format!("{tag}: range must be >= 0, got {}", l.range));
            }
            Ok(Light::Spot {
                pos: Vec3::from(pos),
                dir: Vec3::from(dir),
                color,
                intensity: l.intensity,
                range: l.range,
                inner_cone_deg: l.inner_cone_deg,
                outer_cone_deg: l.outer_cone_deg,
            })
        }
        other => Err(format!("{tag}: kind must be one of dir|ambient|hemisphere|point|spot, got \"{other}\"")),
    }
}

fn parse_environment(v: Option<&serde_json::Value>) -> Result<Environment, String> {
    let Some(val) = v else { return Ok(Environment::default()) };
    match val {
        serde_json::Value::String(name) => Environment::preset(name)
            .ok_or_else(|| format!("scene.environment: unknown preset \"{name}\"")),
        serde_json::Value::Bool(true) => Ok(Environment::preset("studio").unwrap()),
        serde_json::Value::Bool(false) | serde_json::Value::Null => Ok(Environment::default()),
        serde_json::Value::Object(o) => {
            let mut env = match o.get("preset").and_then(|p| p.as_str()) {
                Some(p) => Environment::preset(p).ok_or_else(|| format!("scene.environment.preset: unknown \"{p}\""))?,
                None => Environment { intensity: 1.0, ..Environment::default() },
            };
            if let Some(i) = o.get("intensity").and_then(|v| v.as_f64()) {
                env.intensity = (i as f32).max(0.0);
            }
            if let Some(c) = o.get("skyColor").or_else(|| o.get("sky")) {
                env.sky_color = parse_rgb_hdr("scene.environment.skyColor", Some(c), env.sky_color)?;
            }
            if let Some(c) = o.get("horizonColor").or_else(|| o.get("horizon")) {
                env.horizon_color = parse_rgb_hdr("scene.environment.horizonColor", Some(c), env.horizon_color)?;
            }
            if let Some(c) = o.get("groundColor").or_else(|| o.get("ground")) {
                env.ground_color = parse_rgb_hdr("scene.environment.groundColor", Some(c), env.ground_color)?;
            }
            if let Some(a) = o.get("sunDir").and_then(|v| v.as_array()) {
                if a.len() == 3 {
                    let d = Vec3::new(
                        a[0].as_f64().unwrap_or(0.4) as f32,
                        a[1].as_f64().unwrap_or(0.7) as f32,
                        a[2].as_f64().unwrap_or(0.5) as f32,
                    );
                    if d.length_squared() > 1e-9 {
                        env.sun_dir = d.normalize().to_array();
                    }
                }
            }
            if let Some(c) = o.get("sunColor") {
                env.sun_color = parse_rgb_hdr("scene.environment.sunColor", Some(c), env.sun_color)?;
            }
            if let Some(i) = o.get("sunIntensity").and_then(|v| v.as_f64()) {
                env.sun_intensity = (i as f32).max(0.0);
            }
            if let Some(b) = o.get("skybox").and_then(|v| v.as_bool()) {
                env.skybox = b;
            }
            Ok(env)
        }
        _ => Err("scene.environment must be a preset string, boolean, or object".into()),
    }
}

fn parse_fog(v: Option<&serde_json::Value>) -> Result<Fog, String> {
    let Some(val) = v else { return Ok(Fog::default()) };
    if val.is_null() || val.as_bool() == Some(false) {
        return Ok(Fog::default());
    }
    let Some(o) = val.as_object() else {
        return Err("scene.fog must be an object".into());
    };
    let mut fog = Fog::default();
    let mode_str = o.get("mode").and_then(|m| m.as_str()).unwrap_or(if o.contains_key("density") { "exp2" } else { "linear" });
    fog.mode = match mode_str.to_ascii_lowercase().as_str() {
        "none" | "off" => FogMode::None,
        "linear" => FogMode::Linear,
        "exp" | "exp2" => FogMode::Exp2,
        other => return Err(format!("scene.fog.mode must be none|linear|exp2, got \"{other}\"")),
    };
    fog.color = parse_rgb_hdr("scene.fog.color", o.get("color"), fog.color)?;
    if let Some(n) = o.get("near").and_then(|v| v.as_f64()) {
        fog.near = (n as f32).max(0.0);
    }
    if let Some(f) = o.get("far").and_then(|v| v.as_f64()) {
        fog.far = (f as f32).max(fog.near + 0.01);
    }
    if let Some(d) = o.get("density").and_then(|v| v.as_f64()) {
        fog.density = (d as f32).max(0.0);
    }
    Ok(fog)
}

fn parse_post(v: Option<&serde_json::Value>) -> Result<PostProcess, String> {
    let Some(val) = v else { return Ok(PostProcess::default()) };
    if val.is_null() || val.as_bool() == Some(false) {
        return Ok(PostProcess::default());
    }
    if val.as_bool() == Some(true) {
        return Ok(PostProcess {
            tone_mapping: ToneMapping::Aces,
            bloom_enabled: true,
            srgb: true,
            ..PostProcess::default()
        });
    }
    let Some(o) = val.as_object() else {
        return Err("scene.post must be a boolean or object".into());
    };
    let mut post = PostProcess::default();
    if let Some(tm) = o.get("toneMapping").and_then(|v| v.as_str()) {
        post.tone_mapping = match tm.to_ascii_lowercase().as_str() {
            "none" | "linear" => ToneMapping::None,
            "aces" | "acesfilmic" => ToneMapping::Aces,
            "agx" => ToneMapping::Agx,
            "reinhard" => ToneMapping::Reinhard,
            other => return Err(format!("scene.post.toneMapping must be none|aces|agx|reinhard, got \"{other}\"")),
        };
        // Tone-mapped scenes default to proper sRGB color management unless explicitly overridden.
        if post.tone_mapping != ToneMapping::None {
            post.srgb = true;
        }
    }
    if let Some(e) = o.get("exposure").and_then(|v| v.as_f64()) {
        post.exposure = (e as f32).clamp(0.01, 16.0);
    }
    if let Some(m) = o.get("msaa").and_then(|v| v.as_u64()) {
        post.msaa = if m <= 1 { 1 } else { 4 };
    }
    if let Some(s) = o.get("srgb").and_then(|v| v.as_bool()) {
        post.srgb = s;
    }
    if let Some(b) = o.get("bloom") {
        match b {
            serde_json::Value::Bool(en) => post.bloom_enabled = *en,
            serde_json::Value::Object(bo) => {
                post.bloom_enabled = bo.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                if let Some(t) = bo.get("threshold").and_then(|v| v.as_f64()) {
                    post.bloom_threshold = (t as f32).max(0.0);
                }
                if let Some(i) = bo.get("intensity").and_then(|v| v.as_f64()) {
                    post.bloom_intensity = (i as f32).clamp(0.0, 4.0);
                }
                if let Some(r) = bo.get("radius").and_then(|v| v.as_f64()) {
                    post.bloom_radius = (r as f32).clamp(0.1, 4.0);
                }
            }
            _ => {}
        }
    }
    if let Some(v) = o.get("vignette").and_then(|v| v.as_f64()) {
        post.vignette = (v as f32).clamp(0.0, 1.0);
    }
    if let Some(s) = o.get("saturation").and_then(|v| v.as_f64()) {
        post.saturation = (s as f32).clamp(0.0, 3.0);
    }
    if let Some(c) = o.get("contrast").and_then(|v| v.as_f64()) {
        post.contrast = (c as f32).clamp(0.2, 3.0);
    }
    Ok(post)
}

impl Scene {
    /// Parse + validate the JSON contract. `revision` is assigned by the store.
    pub fn from_json(json: &str) -> Result<Scene, String> {
        let desc: Desc = serde_json::from_str(json).map_err(|e| format!("scene: invalid JSON: {e}"))?;
        let c = desc.camera;
        if !(c.fov_y > 0.0 && c.fov_y < 180.0) {
            return Err(format!("scene.camera.fovY must be in (0, 180), got {}", c.fov_y));
        }
        if !(c.near > 0.0) {
            return Err(format!("scene.camera.near must be > 0, got {}", c.near));
        }
        if !(c.far > c.near) {
            return Err(format!("scene.camera.far ({}) must exceed near ({})", c.far, c.near));
        }
        for (k, v) in [("position", &c.position), ("lookAt", &c.look_at), ("up", &c.up)] {
            if v.iter().any(|x| !x.is_finite()) {
                return Err(format!("scene.camera.{k} must be finite numbers"));
            }
        }
        let camera = Camera {
            fov_y_deg: c.fov_y,
            near: c.near,
            far: c.far,
            position: Vec3::from(c.position),
            target: Vec3::from(c.look_at),
            up: Vec3::from(c.up),
        };

        let mut meshes = Vec::with_capacity(desc.meshes.len());
        for (i, m) in desc.meshes.iter().enumerate() {
            meshes.push(parse_mesh_desc(&format!("scene.meshes[{i}]"), m)?);
        }

        let mut lights = Vec::with_capacity(desc.lights.len());
        for (i, l) in desc.lights.iter().enumerate() {
            lights.push(parse_light_desc(&format!("scene.lights[{i}]"), l)?);
        }

        let shadows = match desc.shadows {
            ShadowsDesc::Flag(enabled) => ShadowSettings { enabled, ..ShadowSettings::default() },
            ShadowsDesc::Config { enabled, map_size, bias, radius, point } => {
                if !(16..=8192).contains(&map_size) {
                    return Err(format!("scene.shadows.mapSize must be in 16..=8192, got {map_size}"));
                }
                if !bias.is_finite() || bias < 0.0 {
                    return Err(format!("scene.shadows.bias must be a finite value >= 0, got {bias}"));
                }
                ShadowSettings {
                    enabled,
                    map_size: map_size.next_power_of_two().min(8192),
                    bias,
                    radius: if radius.is_finite() { radius.clamp(0.0, 8.0) } else { 1.75 },
                    point,
                }
            }
        };

        let background = parse_color_rgba(
            "scene.background",
            desc.background.as_ref().or(desc.clear_color.as_ref()),
            [0.0, 0.0, 0.0, 0.0],
        )?;
        let environment = parse_environment(desc.environment.as_ref())?;
        let fog = parse_fog(desc.fog.as_ref())?;
        let post = parse_post(desc.post.as_ref())?;

        Ok(Scene { camera, meshes, lights, shadows, background, environment, fog, post, revision: 0 })
    }
}

// -------------------------------------------------------------------------------------------
// Document-local scenes and materials
// -------------------------------------------------------------------------------------------

fn revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub(crate) struct Texture {
    pub rgba: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub revision: u64,
}

/// Script textures are document-local, imported image indices are file-local.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum TextureKey {
    Script(u32),
    Embedded(SceneId, u32),
}

/// Document-local scene descriptions. Display-list snapshots share immutable payloads.
#[derive(Debug, Default, Clone)]
pub struct SceneStore {
    scenes: HashMap<SceneId, Arc<Scene>>,
    pub(crate) textures: HashMap<TextureKey, Texture>,
    pub(crate) texture_revision: u64,
}

impl SceneStore {
    pub fn new() -> Self {
        SceneStore::default()
    }

    /// Parse, validate and insert/replace the scene under `id`.
    pub fn upsert_json(&mut self, id: SceneId, desc_json: &str) -> Result<(), String> {
        let mut scene = Scene::from_json(desc_json)?;
        scene.revision = revision();
        if self.scenes.insert(id, Arc::new(scene)).is_some() {
            self.remove_embedded(id);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: SceneId) -> bool {
        if self.scenes.remove(&id).is_none() {
            return false;
        }
        self.remove_embedded(id);
        true
    }

    fn remove_embedded(&mut self, id: SceneId) {
        let before = self.textures.len();
        self.textures.retain(|key, _| !matches!(key, TextureKey::Embedded(owner, _) if *owner == id));
        if self.textures.len() != before {
            self.texture_revision = revision();
        }
    }

    /// Validate the whole import before committing either geometry or textures.
    pub fn upsert_gltf(&mut self, id: SceneId, loaded: crate::gltf::Loaded) -> Result<String, String> {
        for tex in &loaded.textures {
            Self::validate_texture(&tex.rgba, tex.width, tex.height)?;
        }
        self.upsert_json(id, &loaded.scene_json)?;
        for tex in loaded.textures {
            self.insert_texture(TextureKey::Embedded(id, tex.id), tex.rgba, tex.width, tex.height);
        }
        Ok(loaded.scene_json)
    }

    /// Append meshes and textures from a loaded glTF into an existing scene without replacing it.
    pub fn append_gltf(&mut self, id: SceneId, loaded: crate::gltf::Loaded, root_transform: Option<Mat4>) -> Result<Vec<usize>, String> {
        for tex in &loaded.textures {
            Self::validate_texture(&tex.rgba, tex.width, tex.height)?;
        }
        let parsed = Scene::from_json(&loaded.scene_json)?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let mut_scene = Arc::make_mut(scene);
        // Offset embedded texture IDs past any already staged for this scene.
        let mut max_tex = crate::gltf::TEXTURE_ID_BASE;
        for key in self.textures.keys() {
            if let TextureKey::Embedded(owner, tid) = key {
                if *owner == id {
                    max_tex = max_tex.max(*tid + 1);
                }
            }
        }
        let offset = max_tex.saturating_sub(crate::gltf::TEXTURE_ID_BASE);
        let remap = |opt: Option<u32>| opt.map(|t| if t >= crate::gltf::TEXTURE_ID_BASE { t + offset } else { t });
        let mut indices = Vec::with_capacity(parsed.meshes.len());
        for mut mesh in parsed.meshes {
            mesh.material.texture_id = remap(mesh.material.texture_id);
            mesh.material.normal_texture_id = remap(mesh.material.normal_texture_id);
            mesh.material.metallic_roughness_texture_id = remap(mesh.material.metallic_roughness_texture_id);
            mesh.material.ao_texture_id = remap(mesh.material.ao_texture_id);
            mesh.material.emissive_texture_id = remap(mesh.material.emissive_texture_id);
            if let Some(root) = root_transform {
                mesh.transform = root * mesh.transform;
            }
            indices.push(mut_scene.meshes.len());
            mut_scene.meshes.push(mesh);
        }
        mut_scene.revision = revision();
        for tex in loaded.textures {
            let new_id = if tex.id >= crate::gltf::TEXTURE_ID_BASE { tex.id + offset } else { tex.id };
            self.insert_texture(TextureKey::Embedded(id, new_id), tex.rgba, tex.width, tex.height);
        }
        Ok(indices)
    }

    // ---- Fast incremental mutators (preserve `geo_id` so GPU mesh buffers never re-upload) ----

    pub fn set_camera(&mut self, id: SceneId, cam_json: &str) -> Result<(), String> {
        let val: serde_json::Value = serde_json::from_str(cam_json).map_err(|e| format!("camera: invalid JSON: {e}"))?;
        let Some(o) = val.as_object() else { return Err("camera must be an object".into()) };
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        if let Some(f) = o.get("fovY").and_then(|v| v.as_f64()) {
            let f = f as f32;
            if !(f > 0.0 && f < 180.0) { return Err(format!("camera.fovY must be in (0, 180), got {f}")); }
            s.camera.fov_y_deg = f;
        }
        if let Some(n) = o.get("near").and_then(|v| v.as_f64()) {
            let n = n as f32;
            if !(n > 0.0) { return Err(format!("camera.near must be > 0, got {n}")); }
            s.camera.near = n;
        }
        if let Some(f) = o.get("far").and_then(|v| v.as_f64()) {
            let f = f as f32;
            if !(f > s.camera.near) { return Err(format!("camera.far must exceed near")); }
            s.camera.far = f;
        }
        for (key, dst) in [("position", &mut s.camera.position), ("lookAt", &mut s.camera.target), ("up", &mut s.camera.up)] {
            if let Some(a) = o.get(key).and_then(|v| v.as_array()) {
                if a.len() == 3 && a.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)) {
                    *dst = Vec3::new(a[0].as_f64().unwrap() as f32, a[1].as_f64().unwrap() as f32, a[2].as_f64().unwrap() as f32);
                }
            }
        }
        s.revision = revision();
        Ok(())
    }

    pub fn set_mesh_transform(&mut self, id: SceneId, index: usize, transform_json: &str) -> Result<(), String> {
        let tr: TrDesc = serde_json::from_str(transform_json).map_err(|e| format!("transform: invalid JSON: {e}"))?;
        let mat = parse_transform_desc("transform", &tr, [1.0, 1.0, 1.0])?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        let mesh = s.meshes.get_mut(index).ok_or_else(|| format!("RangeError: mesh index {index} out of range"))?;
        mesh.transform = mat;
        s.revision = revision();
        Ok(())
    }

    pub fn set_mesh_instances(&mut self, id: SceneId, index: usize, instances_json: &str) -> Result<(), String> {
        let list: Vec<TrDesc> = serde_json::from_str(instances_json).map_err(|e| format!("instances: invalid JSON: {e}"))?;
        let mut mats = Vec::with_capacity(list.len());
        for (i, tr) in list.iter().enumerate() {
            mats.push(parse_transform_desc(&format!("instances[{i}]"), tr, [1.0, 1.0, 1.0])?);
        }
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        let mesh = s.meshes.get_mut(index).ok_or_else(|| format!("RangeError: mesh index {index} out of range"))?;
        mesh.instances = mats;
        s.revision = revision();
        Ok(())
    }

    pub fn set_mesh_material(&mut self, id: SceneId, index: usize, mat_json: &str) -> Result<(), String> {
        let md: MatDesc = serde_json::from_str(mat_json).map_err(|e| format!("material: invalid JSON: {e}"))?;
        let mat = parse_material_desc("material", &md)?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        let mesh = s.meshes.get_mut(index).ok_or_else(|| format!("RangeError: mesh index {index} out of range"))?;
        mesh.material = mat;
        s.revision = revision();
        Ok(())
    }

    pub fn set_mesh_visible(&mut self, id: SceneId, index: usize, visible: bool) -> Result<(), String> {
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        let mesh = s.meshes.get_mut(index).ok_or_else(|| format!("RangeError: mesh index {index} out of range"))?;
        mesh.visible = visible;
        s.revision = revision();
        Ok(())
    }

    pub fn add_mesh_json(&mut self, id: SceneId, mesh_json: &str) -> Result<usize, String> {
        let md: MeshDesc = serde_json::from_str(mesh_json).map_err(|e| format!("mesh: invalid JSON: {e}"))?;
        let mesh = parse_mesh_desc("mesh", &md)?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        let idx = s.meshes.len();
        s.meshes.push(mesh);
        s.revision = revision();
        Ok(idx)
    }

    pub fn set_light(&mut self, id: SceneId, index: usize, light_json: &str) -> Result<(), String> {
        let ld: LightDesc = serde_json::from_str(light_json).map_err(|e| format!("light: invalid JSON: {e}"))?;
        let light = parse_light_desc("light", &ld)?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        if index < s.lights.len() {
            s.lights[index] = light;
        } else if index == s.lights.len() {
            s.lights.push(light);
        } else {
            return Err(format!("RangeError: light index {index} out of range"));
        }
        s.revision = revision();
        Ok(())
    }

    pub fn set_environment(&mut self, id: SceneId, env_json: &str) -> Result<(), String> {
        let val: serde_json::Value = serde_json::from_str(env_json).map_err(|e| format!("environment: invalid JSON: {e}"))?;
        let env = parse_environment(Some(&val))?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        s.environment = env;
        s.revision = revision();
        Ok(())
    }

    pub fn set_post(&mut self, id: SceneId, post_json: &str) -> Result<(), String> {
        let val: serde_json::Value = serde_json::from_str(post_json).map_err(|e| format!("post: invalid JSON: {e}"))?;
        let post = parse_post(Some(&val))?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        s.post = post;
        s.revision = revision();
        Ok(())
    }

    pub fn set_fog(&mut self, id: SceneId, fog_json: &str) -> Result<(), String> {
        let val: serde_json::Value = serde_json::from_str(fog_json).map_err(|e| format!("fog: invalid JSON: {e}"))?;
        let fog = parse_fog(Some(&val))?;
        let scene = self.scenes.get_mut(&id).ok_or_else(|| "InvalidStateError: scene does not exist".to_string())?;
        let s = Arc::make_mut(scene);
        s.fog = fog;
        s.revision = revision();
        Ok(())
    }

    pub(crate) fn texture_key(&self, scene: SceneId, id: u32) -> TextureKey {
        let embedded = TextureKey::Embedded(scene, id);
        if id >= crate::gltf::TEXTURE_ID_BASE && self.textures.contains_key(&embedded) {
            embedded
        } else {
            TextureKey::Script(id)
        }
    }

    pub fn get(&self, id: SceneId) -> Option<&Scene> {
        self.scenes.get(&id).map(|a| a.as_ref())
    }

    pub fn get_arc(&self, id: SceneId) -> Option<Arc<Scene>> {
        self.scenes.get(&id).cloned()
    }

    pub fn ids(&self) -> Vec<SceneId> {
        self.scenes.keys().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.scenes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.scenes.is_empty()
    }

    /// Stage an RGBA texture for a material texture slot.
    pub fn set_scene_texture(&mut self, id: u32, rgba: Vec<u8>, width: u32, height: u32) -> Result<(), String> {
        Self::validate_texture(&rgba, width, height)?;
        self.insert_texture(TextureKey::Script(id), rgba, width, height);
        Ok(())
    }

    fn validate_texture(rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(format!("texture size {width}x{height} out of range (1..4096)"));
        }
        if rgba.len() != width as usize * height as usize * 4 {
            return Err(format!("invalid texture payload length for {width}x{height}"));
        }
        Ok(())
    }

    fn insert_texture(&mut self, id: TextureKey, rgba: Vec<u8>, width: u32, height: u32) {
        self.texture_revision = revision();
        self.textures.insert(
            id,
            Texture { rgba: Arc::new(rgba), width, height, revision: self.texture_revision },
        );
    }

    pub fn has_scene_texture(&self, id: u32) -> bool {
        self.textures.contains_key(&TextureKey::Script(id))
    }

    pub fn remove_scene_texture(&mut self, id: u32) {
        if self.textures.remove(&TextureKey::Script(id)).is_some() {
            self.texture_revision = revision();
        }
    }

    pub fn scene_light_counts(&self, id: SceneId) -> (u32, u32) {
        let Some(scene) = self.get(id) else {
            return (0, 0);
        };
        let lighting = scene.lighting();
        (lighting.dir_count, lighting.point_count)
    }
}

// -------------------------------------------------------------------------------------------
// Display-list viewport handed to the renderer
// -------------------------------------------------------------------------------------------

/// One scene's on-screen viewport in **physical pixels** (already scaled + clipped).
#[derive(Debug, Clone, Copy)]
pub struct SceneDraw {
    pub scene_id: SceneId,
    /// x, y, w, h in physical pixels, top-left origin.
    pub rect_px: [f32; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: &str = r#"{
        "camera": { "fovY": 60, "near": 0.1, "far": 100, "position": [0, 1, 5], "lookAt": [0, 0, 0] },
        "meshes": [ { "geo": { "kind": "box" },
                      "material": { "color": [1, 0, 0, 1], "metal": 0.1, "rough": 0.5, "emissive": [0, 0, 0] },
                      "transform": { "pos": [0, 0, 0], "rotEulerDeg": [0, 30, 0], "scale": [2, 1, 1] } } ],
        "lights": [ { "kind": "dir", "dir": [0.4, -1, 0.6], "color": [1, 1, 1], "intensity": 1.2 },
                    { "kind": "ambient", "color": [0.5, 0.5, 0.6], "intensity": 0.5 } ]
    }"#;

    #[test]
    fn parses_the_full_contract() {
        let s = Scene::from_json(BOX).unwrap();
        assert_eq!(s.camera.fov_y_deg, 60.0);
        assert_eq!(s.meshes.len(), 1);
        assert!(matches!(s.meshes[0].geometry, Geometry::Box));
        assert_eq!(s.meshes[0].material.base_color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(s.lights.len(), 2);
        let (dir, col) = s.key_light();
        assert!((dir.length() - 1.0).abs() < 1e-6);
        assert_eq!(col, [1.2, 1.2, 1.2]);
        assert_eq!(s.ambient(), [0.25, 0.25, 0.3]);
    }

    #[test]
    fn material_cull_and_pbr_maps_parse() {
        for (cull, expected) in [("none", FaceCull::None), ("back", FaceCull::Back), ("front", FaceCull::Front)] {
            let json = format!(r#"{{"meshes":[{{"material":{{"cull":"{cull}"}}}}]}}"#);
            let s = Scene::from_json(&json).unwrap();
            assert_eq!(s.meshes[0].material.cull, expected);
        }
        assert!(Scene::from_json(r#"{"meshes":[{"material":{"cull":"both"}}]}"#).unwrap_err().contains("cull"));

        let s = Scene::from_json(r##"{
            "meshes": [{
                "geo": { "kind": "torus" },
                "material": {
                    "color": "#ff8800",
                    "metal": 0.9,
                    "rough": 0.15,
                    "clearcoat": 0.8,
                    "clearcoatRoughness": 0.05,
                    "normalMap": 2,
                    "normalScale": 1.2,
                    "metallicRoughnessMap": 3,
                    "aoMap": 4,
                    "emissiveMap": 5,
                    "emissive": [2.0, 1.0, 0.5],
                    "uvScale": [4, 4],
                    "alphaMode": "mask",
                    "alphaCutoff": 0.4
                }
            }],
            "environment": "sunset",
            "fog": { "mode": "exp2", "color": [0.9, 0.5, 0.3], "density": 0.03 },
            "post": { "toneMapping": "aces", "exposure": 1.2, "bloom": { "enabled": true, "threshold": 1.1, "intensity": 0.6 } }
        }"##).unwrap();
        let m = &s.meshes[0].material;
        assert!(matches!(s.meshes[0].geometry, Geometry::Torus));
        assert_eq!(m.normal_texture_id, Some(2));
        assert_eq!(m.metallic_roughness_texture_id, Some(3));
        assert_eq!(m.ao_texture_id, Some(4));
        assert_eq!(m.emissive_texture_id, Some(5));
        assert_eq!(m.clearcoat, 0.8);
        assert_eq!(m.alpha_mode, AlphaMode::Mask);
        assert_eq!(m.uv_scale, [4.0, 4.0]);
        assert!(s.environment.skybox);
        assert_eq!(s.fog.mode, FogMode::Exp2);
        assert_eq!(s.post.tone_mapping, ToneMapping::Aces);
        assert!(s.post.bloom_enabled);
    }

    #[test]
    fn multiple_directional_point_spot_and_hemisphere_lights_pack() {
        let json = r#"{
            "meshes": [{ "geo": { "kind": "box" } }],
            "lights": [
                { "kind": "dir", "dir": [1,0,0], "color": [1,0,0], "intensity": 1.0 },
                { "kind": "dir", "dir": [0,1,0], "color": [0,1,0], "intensity": 0.5 },
                { "kind": "point", "pos": [0,2,0], "color": [0,0,1], "intensity": 2.0, "range": 5.0 },
                { "kind": "spot", "pos": [0,5,0], "dir": [0,-1,0], "color": [1,1,0], "intensity": 3.0, "range": 15.0, "innerConeDeg": 15, "outerConeDeg": 30 },
                { "kind": "hemisphere", "skyColor": [0.4, 0.6, 1.0], "groundColor": [0.2, 0.15, 0.1], "intensity": 0.8 },
                { "kind": "ambient", "color": [0.2,0.2,0.2], "intensity": 1.0 }
            ]
        }"#;
        let s = Scene::from_json(json).unwrap();
        let l = s.lighting();
        assert_eq!(l.dir_count, 2);
        assert_eq!(l.point_count, 1);
        assert_eq!(l.spot_count, 1);
        assert!(l.has_hemi);
        assert!((l.dir[0][0] - 1.0).abs() < 1e-6);
        assert_eq!(l.point[0], [0.0, 2.0, 0.0, 5.0]);
        assert_eq!(l.spot_color[0], [1.0, 1.0, 0.0, 3.0]);
        assert_eq!(l.ambient, [0.2, 0.2, 0.2]);
        let many = format!(r#"{{"lights":[{}]}}"#, (0..9).map(|_| r#"{"kind":"dir","dir":[1,0,0]}"#).collect::<Vec<_>>().join(","));
        assert_eq!(Scene::from_json(&many).unwrap().lighting().dir_count, MAX_DIR_LIGHTS as u32);
    }

    #[test]
    fn defaults_and_invalid_values() {
        let s = Scene::from_json("{}").unwrap();
        assert!(s.meshes.is_empty());
        assert!(s.lights.is_empty());
        assert_eq!(s.key_light().1, [1.0, 1.0, 1.0]);
        assert_eq!(s.ambient(), [0.35, 0.35, 0.35]);
        for (json, field) in [
            (r#"{"camera":{"fovY":0}}"#, "fovY"),
            (r#"{"camera":{"fovY":180}}"#, "fovY"),
            (r#"{"camera":{"near":-1}}"#, "near"),
            (r#"{"camera":{"near":5,"far":5}}"#, "far"),
            (r#"{"meshes":[{"geo":{"kind":"teapot"}}]}"#, "geo.kind"),
            (r#"{"meshes":[{"geo":{"kind":"tris"}}]}"#, "verts"),
            (r#"{"meshes":[{"geo":{"kind":"tris","verts":[0,1]}}]}"#, "verts"),
            (r#"{"meshes":[{"material":{"color":[1,2]}}]}"#, "color"),
            (r#"{"meshes":[{"material":{"metal":2}}]}"#, "metal"),
            (r#"{"meshes":[{"transform":{"scale":[1,2]}}]}"#, "scale"),
            (r#"{"lights":[{"kind":"laser"}]}"#, "kind"),
            (r#"{"lights":[{"kind":"point","pos":[1,2]}]}"#, "pos"),
            (r#"{"meshes":[{"geo":{"kind":"tris","verts":[[0,0,0],[1,0,0]]}}]}"#, "verts"),
        ] {
            let err = Scene::from_json(json).unwrap_err();
            assert!(err.contains(field), "{json} -> {err} (want {field})");
        }
        assert!(Scene::from_json("{oops").is_err());
    }

    #[test]
    fn tris_parses_and_derives_normals() {
        let s = Scene::from_json(
            r#"{"meshes":[{"geo":{"kind":"tris",
                "verts":[[0,0,0],[1,0,0],[0,1,0],[0,0,1]],
                "indices":[0,1,2, 0,2,3]}}]}"#,
        )
        .unwrap();
        let Geometry::Tris { verts, indices, .. } = &s.meshes[0].geometry else { panic!("want tris") };
        assert_eq!((verts.len(), indices.len()), (4, 6));
        for v in verts {
            let l = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
            assert!((l - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn procedural_geometry_is_indexed_and_outward() {
        for (name, (verts, idx), outward) in [
            ("box", build_box(), None),
            ("plane", build_plane(), Some(Vec3::Z)),
            ("sphere", build_sphere(), None),
            ("cylinder", build_cylinder(0.5, 0.5, 1.0, 24), None),
            ("cone", build_cone(0.5, 1.0, 24), None),
            ("capsule", build_capsule(0.3, 0.6, 8, 16), None),
            ("icosphere", build_icosphere(1), None),
        ] {
            assert!(!verts.is_empty() && idx.len() % 3 == 0, "{name}: indexed triangles");
            let mut checked = 0;
            for tri in idx.chunks_exact(3) {
                let (a, b, c) = (verts[tri[0] as usize].pos, verts[tri[1] as usize].pos, verts[tri[2] as usize].pos);
                let (u, v) = (Vec3::from([b[0] - a[0], b[1] - a[1], b[2] - a[2]]), Vec3::from([c[0] - a[0], c[1] - a[1], c[2] - a[2]]));
                let n = u.cross(v);
                if n.length() < 1e-12 {
                    continue;
                }
                let expect = outward.unwrap_or_else(|| {
                    Vec3::new((a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0, (a[2] + b[2] + c[2]) / 3.0).normalize()
                });
                assert!(n.normalize().dot(expect) > 0.0, "{name}: triangle {tri:?} winds inward");
                checked += 1;
            }
            assert!(checked > 0, "{name}: no testable triangles");
        }
        // Torus: triangle winding matches vertex normal (outward from tube center).
        let (tv, ti) = build_torus(0.5, 0.18, 16, 24);
        for tri in ti.chunks_exact(3) {
            let (a, b, c) = (Vec3::from(tv[tri[0] as usize].pos), Vec3::from(tv[tri[1] as usize].pos), Vec3::from(tv[tri[2] as usize].pos));
            let fnrm = (b - a).cross(c - a);
            let vnrm = Vec3::from(tv[tri[0] as usize].normal) + Vec3::from(tv[tri[1] as usize].normal) + Vec3::from(tv[tri[2] as usize].normal);
            assert!(fnrm.dot(vnrm) > 0.0, "torus triangle winds inward");
        }
    }

    #[test]
    fn raycast_hits_closest_mesh_and_instance() {
        let s = Scene::from_json(r#"{
            "camera": { "position": [0, 0, 6], "lookAt": [0, 0, 0], "fovY": 45 },
            "meshes": [
                { "name": "back", "geo": { "kind": "box" }, "transform": { "pos": [0, 0, -2] } },
                { "name": "front", "geo": { "kind": "sphere" }, "transform": { "pos": [0, 0, 1] } }
            ]
        }"#).unwrap();
        let hits = s.raycast_screen(0.5, 0.5, 800.0, 600.0);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].mesh_index, 1);
        assert_eq!(hits[0].name.as_deref(), Some("front"));
        assert!((hits[0].distance - 4.5).abs() < 0.05, "got {}", hits[0].distance);
        assert_eq!(hits[1].mesh_index, 0);
    }

    #[test]
    fn incremental_mutations_preserve_geo_id() {
        let mut store = SceneStore::new();
        store.upsert_json(1, r#"{"meshes":[{"geo":{"kind":"tris","verts":[0,0,0, 1,0,0, 0,1,0]}}]}"#).unwrap();
        let Geometry::Tris { geo_id: id0, .. } = store.get(1).unwrap().meshes[0].geometry else { panic!() };
        store.set_camera(1, r#"{"position":[1,2,3]}"#).unwrap();
        store.set_mesh_transform(1, 0, r#"{"pos":[2,0,0]}"#).unwrap();
        let Geometry::Tris { geo_id: id1, .. } = store.get(1).unwrap().meshes[0].geometry else { panic!() };
        assert_eq!(id0, id1, "incremental updates must keep geo_id stable");
        assert_eq!(store.get(1).unwrap().camera.position, Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn the_directional_shadow_map_contains_the_scene() {
        let centre = Vec3::new(0.0, 1.0, 0.0);
        let vp = directional_shadow_vp(centre, 3.0, Vec3::new(0.3, -1.0, 0.2));
        let ndc = vp * centre.extend(1.0);
        assert!(ndc.x.abs() < 0.05 && ndc.y.abs() < 0.05);
        assert!(ndc.z > 0.0 && ndc.z < 1.0);
    }

    #[test]
    fn point_shadow_faces_cover_every_direction() {
        let pos = Vec3::new(1.0, 2.0, 3.0);
        for (i, vp) in point_shadow_vps(pos, 20.0).iter().enumerate() {
            let forward = [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z][i];
            let ndc = *vp * (pos + forward * 5.0).extend(1.0);
            assert!(ndc.w > 0.0);
            assert!(ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0);
        }
    }

    #[test]
    fn instances_are_parsed_and_culled_as_one_batch() {
        let scene = Scene::from_json(
            r#"{"meshes":[{"geo":{"kind":"box"},
                 "instances":[
                   {"pos":[0,0,0]},{"pos":[2,0,0]},{"pos":[-2,0,0],"scale":0.5}
                 ]}]}"#,
        )
        .unwrap();
        let mesh = &scene.meshes[0];
        assert_eq!(mesh.world_matrices().len(), 3);
        let (centre, radius) = mesh.world_sphere();
        assert!(radius >= 2.0 && radius <= 3.2);
        for m in mesh.world_matrices().iter() {
            let c = m.transform_point3(Vec3::from(mesh.bounds.0));
            let r = mesh.bounds.1 * m.x_axis.truncate().length().max(m.y_axis.truncate().length()).max(m.z_axis.truncate().length());
            assert!(c.distance(Vec3::from(centre)) + r <= radius + 1e-4);
        }
    }

    #[test]
    fn shadow_settings_parse_in_both_forms() {
        assert!(!Scene::from_json("{}").unwrap().shadows.enabled);
        assert!(Scene::from_json(r#"{"shadows":true}"#).unwrap().shadows.enabled);
        let s = Scene::from_json(r#"{"shadows":{"enabled":true,"mapSize":1000,"bias":0.01}}"#).unwrap();
        assert!(s.shadows.enabled);
        assert_eq!(s.shadows.map_size, 1024);
        assert_eq!(s.shadows.bias, 0.01);
        assert!(Scene::from_json(r#"{"shadows":{"mapSize":4}}"#).is_err());
    }

    #[test]
    fn store_contract_round_trips() {
        let mut store = SceneStore::new();
        assert!(store.is_empty());
        store.upsert_json(1, BOX).unwrap();
        store.upsert_json(2, "{}").unwrap();
        assert_eq!(store.len(), 2);
        let r1 = store.get(1).unwrap().revision;
        store.upsert_json(1, "{}").unwrap();
        assert!(store.get(1).unwrap().revision > r1);
        assert!(store.get(1).unwrap().meshes.is_empty());
        assert!(store.remove(2));
        assert!(!store.remove(2));
        assert!(store.upsert_json(3, r#"{"camera":{"fovY":0}}"#).is_err());
        assert!(store.get(3).is_none());
    }

    #[test]
    fn embedded_image_indices_are_local_to_each_import() {
        use crate::gltf::{Loaded, StagedTexture, TEXTURE_ID_BASE};
        let id = TEXTURE_ID_BASE;
        let mut store = SceneStore::new();
        store.set_scene_texture(id, vec![0; 4], 1, 1).unwrap();
        for owner in [1, 2] {
            let tex = StagedTexture { id, rgba: vec![owner as u8; 4], width: 1, height: 1 };
            let file = Loaded { scene_json: BOX.into(), textures: vec![tex], meshes: 1, triangles: 12 };
            store.upsert_gltf(owner, file).unwrap();
        }
        assert_eq!(store.textures[&store.texture_key(1, id)].rgba[0], 1);
        store.remove(1);
        assert_eq!(store.textures[&store.texture_key(2, id)].rgba[0], 2);
        store.upsert_json(2, BOX).unwrap();
        assert_eq!(store.textures.len(), 1);
        assert_eq!(store.textures[&store.texture_key(2, id)].rgba[0], 0);
    }

    #[test]
    fn frustum_culling_keeps_inside_and_drops_outside() {
        let mut store = SceneStore::new();
        store
            .upsert_json(
                7,
                r#"{"meshes":[
                    {"geo":{"kind":"box"},"transform":{"pos":[0,0,0]}},
                    {"geo":{"kind":"box"},"transform":{"pos":[0,0,50]}},
                    {"geo":{"kind":"box"},"transform":{"pos":[40,0,0]}}]}"#,
            )
            .unwrap();
        let s = store.get(7).unwrap();
        let vp = s.camera.view_proj(800.0, 600.0);
        let vis = s.visible_meshes(&vp);
        assert_eq!(vis, vec![0]);
    }
}
