//! Forward HDR 3D PBR shader:
//! - GPU skeletal skinning (up to 255 joints per mesh) in both forward and shadow passes
//! - Metallic/roughness GGX + multi-scattering energy compensation + clearcoat + glass transmission/refraction
//! - Full PBR maps (albedo, tangent-space normal, metallic-roughness, AO + specular AO, emissive)
//! - 4 directional (3-cascade CSM soft 16-tap rotated Poisson PCF), 8 point (cube shadow),
//!   4 spot (perspective PCF shadow), hemisphere, and ambient lights
//! - Real PMREM HDRI cubemap IBL + skybox (with procedural sky/studio fallback)
//! - Linear / exponential-squared atmospheric fog
//! - Screen-space reflections, Gerstner water, puddles and layered terrain
//! - Thin-film iridescence, prism dispersion, sheen, subsurface light and anisotropic highlights
//!
//! Everything up to DEFAULT_FRAGMENT_START is also the prefix of custom material shaders and of
//! `scene3d_fx.wgsl`. A custom shader can start from `standard_surface(in, front_facing)`, change
//! the result and return `shade_surface(in, surface)`.

const MAX_DIR: u32 = 4u;
const MAX_POINT: u32 = 8u;
const MAX_SPOT: u32 = 4u;
const MAX_JOINTS: u32 = 256u;
const PI: f32 = 3.14159265359;

struct Frame {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    view_mat: mat4x4<f32>,
    // xyz = camera world pos, w = scene elapsed time (seconds).
    cam_pos: vec4<f32>,
    dir: array<vec4<f32>, 4>,
    dir_color: array<vec4<f32>, 4>,
    point: array<vec4<f32>, 8>,
    point_color: array<vec4<f32>, 8>,
    spot_pos: array<vec4<f32>, 4>,
    spot_dir: array<vec4<f32>, 4>,
    spot_color: array<vec4<f32>, 4>,
    spot_params: array<vec4<f32>, 4>,
    // x = dir_count, y = point_count, z = spot_count, w = has_hemi.
    counts: vec4<f32>,
    // rgb = ambient, w = srgb_decode.
    ambient: vec4<f32>,
    // rgb = hemi_sky, w = env_intensity.
    hemi_sky: vec4<f32>,
    // rgb = hemi_ground, w = env_skybox.
    hemi_ground: vec4<f32>,
    // rgb = env_sky_color, w = env_sun_intensity.
    env_sky: vec4<f32>,
    // rgb = env_horizon_color, w = hdri_max_mip (0 = procedural, >0 = cubemap HDRI).
    env_horizon: vec4<f32>,
    // rgb = env_ground_color, w = env_rotation_rad.
    env_ground: vec4<f32>,
    // xyz = sun direction, w = csm_cascade_count (1..=3).
    env_sun_dir: vec4<f32>,
    // rgb = sun color, w = has_spot_shadow (0/1).
    env_sun_color: vec4<f32>,
    // rgb = fog color, w = fog mode (0=none, 1=linear, 2=exp2).
    fog_color: vec4<f32>,
    // x = fog_near, y = fog_far, z = fog_density, w = shadow_radius.
    fog_params: vec4<f32>,
    // 3 Cascaded Shadow Map light view-projections.
    light_vp: array<mat4x4<f32>, 3>,
    // x,y,z = view-space split depths for cascades 0,1,2.
    csm_splits: vec4<f32>,
    // Perspective shadow VP for the 1st spot light.
    spot_vp: mat4x4<f32>,
    // x = shadows_on, y = map_size, z = 1/map_size, w = depth bias.
    shadow: vec4<f32>,
    // xyz = first point light pos, w = cube far plane (0 = no point shadow).
    point_shadow: vec4<f32>,
    // xy = viewport size px, zw = 1 / viewport size px.
    viewport: vec4<f32>,
    // x = atmosphere on, y = cloud coverage, z = star brightness, w = aurora strength.
    sky0: vec4<f32>,
    // x = cloud drift speed, y = highest usable mip of `opaque_copy` (-1 = not taken yet), z = camera near, w = camera far.
    sky1: vec4<f32>,
    // x = density, y = scattering anisotropy, z = height falloff, w = base height.
    vol0: vec4<f32>,
    // x = noise, y = ambient, z = reach, w = steps (0 = no volumetrics).
    vol1: vec4<f32>,
    // rgb = scattering colour, w = light intensity.
    vol2: vec4<f32>,
};

struct MeshU {
    base: vec4<f32>,
    // rgb = emissive * emissive_intensity, w = alpha_cutoff (0 = off).
    emissive: vec4<f32>,
    // x = metal, y = roughness, z = normal_scale, w = ao_intensity.
    pbr: vec4<f32>,
    // x = clearcoat, y = clearcoat_roughness, z = receive_shadow, w = unlit.
    extra: vec4<f32>,
    // xy = uv_scale, zw = uv_offset.
    uv_xf: vec4<f32>,
    // x = has_albedo, y = has_normal, z = has_mr, w = has_ao + 2*has_emissive.
    maps: vec4<f32>,
    // x = transmission, y = ior, z = thickness, w = joint_offset (0 = unskinned, >0 = base index in palette).
    trans: vec4<f32>,
    // rgb = attenuation color, w = unused.
    atten: vec4<f32>,
    // 4 custom user uniform vec4s for custom WGSL shaders.
    user_u: array<vec4<f32>, 4>,
    // rgb = rim glow colour, w = Fresnel power (0 = off).
    rim: vec4<f32>,
    // x = iridescence, y = film index of refraction, z = film thickness (nm), w = dispersion.
    film: vec4<f32>,
    // rgb = sheen colour, w = sheen roughness.
    sheen: vec4<f32>,
    // rgb = subsurface colour, w = focus of light shining through.
    subsurface: vec4<f32>,
    // x = anisotropy, y = reflectivity, z = surface kind (0 plain, 1 water, 2 wet, 3 terrain).
    surf: vec4<f32>,
    // Water: amplitude, wavelength, speed, choppiness. Wet: scale, amount. Terrain: snow line, blend.
    wave0: vec4<f32>,
    // Water: foam, wind angle, clarity (distance light travels), ripple strength.
    wave1: vec4<f32>,
};

struct JointPalette {
    mats: array<mat4x4<f32>, MAX_JOINTS>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> mesh: MeshU;
@group(0) @binding(2) var shadow_map: texture_depth_2d_array;
@group(0) @binding(3) var shadow_samp: sampler_comparison;
@group(0) @binding(4) var point_shadow_map: texture_depth_cube;
@group(0) @binding(5) var point_shadow_samp: sampler_comparison;
@group(0) @binding(6) var spot_shadow_map: texture_depth_2d;
@group(0) @binding(7) var env_cube: texture_cube<f32>;
@group(0) @binding(8) var env_samp: sampler;
@group(0) @binding(9) var opaque_copy: texture_2d<f32>;
@group(0) @binding(10) var<uniform> joint_palette: JointPalette;
// Depth of the opaque meshes, one sample per pixel.
@group(0) @binding(11) var scene_depth: texture_depth_2d;

@group(1) @binding(0) var albedo_tex: texture_2d<f32>;
@group(1) @binding(1) var normal_tex: texture_2d<f32>;
@group(1) @binding(2) var mr_tex: texture_2d<f32>;
@group(1) @binding(3) var ao_tex: texture_2d<f32>;
@group(1) @binding(4) var emissive_tex: texture_2d<f32>;
@group(1) @binding(5) var mat_samp: sampler;

struct VSOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) view_z: f32,
    // World position before waves moved it.
    @location(4) rest: vec3<f32>,
};

// ---- Noise and waves (names start with rx_ so custom shaders can define their own) ------------

fn rx_hash2(p: vec2<f32>) -> f32 {
    var q = fract(vec3<f32>(p.xyx) * 0.1031);
    q = q + dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn rx_hash3(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q = q + dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

/// Value noise in xy, its derivatives in zw.
fn rx_noise2(p: vec2<f32>) -> vec3<f32> {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let du = 30.0 * f * f * (f * (f - 2.0) + 1.0);
    let a = rx_hash2(i);
    let b = rx_hash2(i + vec2<f32>(1.0, 0.0));
    let c = rx_hash2(i + vec2<f32>(0.0, 1.0));
    let d = rx_hash2(i + vec2<f32>(1.0, 1.0));
    let k = a - b - c + d;
    return vec3<f32>(a + (b - a) * u.x + (c - a) * u.y + k * u.x * u.y, du * (vec2<f32>(b - a, c - a) + k * u.yx));
}

fn rx_noise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let o = vec2<f32>(0.0, 1.0);
    let x0 = mix(mix(rx_hash3(i), rx_hash3(i + o.yxx), u.x), mix(rx_hash3(i + o.xyx), rx_hash3(i + o.yyx), u.x), u.y);
    let x1 = mix(mix(rx_hash3(i + o.xxy), rx_hash3(i + o.yxy), u.x), mix(rx_hash3(i + o.xyy), rx_hash3(i + o.yyy), u.x), u.y);
    return mix(x0, x1, u.z);
}

/// Fractal noise (x) and its slope (yz).
fn rx_fbm2(p_in: vec2<f32>, octaves: i32) -> vec3<f32> {
    var p = p_in;
    var amp = 0.5;
    var freq = 1.0;
    var sum = vec3<f32>(0.0);
    for (var i = 0; i < octaves; i = i + 1) {
        let n = rx_noise2(p);
        sum = sum + vec3<f32>(n.x * amp, n.yz * amp * freq);
        p = p * 2.03 + vec2<f32>(17.1, -9.7);
        freq = freq * 2.03;
        amp = amp * 0.5;
    }
    return sum;
}

struct Wave {
    offset: vec3<f32>,
    normal: vec3<f32>,
    // Below 1 where the surface folds together: that is where crests break.
    fold: f32,
};

/// Sum of eight Gerstner waves around the wind direction.
fn rx_waves(p: vec2<f32>, time: f32) -> Wave {
    var amp = mesh.wave0.x;
    var len = max(mesh.wave0.y, 0.05);
    let chop = mesh.wave0.w;
    var out: Wave;
    var slope = vec2<f32>(0.0);
    var squeeze = vec3<f32>(0.0);
    for (var i = 0; i < 8; i = i + 1) {
        let fi = f32(i);
        let angle = mesh.wave1.y + sin(fi * 2.399 + 0.6) * (0.35 + fi * 0.11);
        let dir = vec2<f32>(cos(angle), sin(angle));
        let k = 2.0 * PI / len;
        let phase = k * dot(dir, p) - sqrt(9.81 * k) * time * mesh.wave0.z + fi * 1.7;
        let s = sin(phase);
        let c = cos(phase);
        out.offset = out.offset + vec3<f32>(dir.x * c * amp * chop, s * amp, dir.y * c * amp * chop);
        slope = slope + dir * (k * amp * c);
        squeeze = squeeze + vec3<f32>(dir.x * dir.x, dir.y * dir.y, dir.x * dir.y) * (k * amp * chop * s);
        len = len * 0.64;
        amp = amp * 0.66;
    }
    out.normal = normalize(vec3<f32>(-slope.x, 1.0, -slope.y));
    out.fold = (1.0 - squeeze.x) * (1.0 - squeeze.y) - squeeze.z * squeeze.z;
    return out;
}

/// Waves flatten with distance, before they get smaller than the grid that carries them.
fn rx_wave_fade(p: vec3<f32>) -> f32 {
    let reach = max(mesh.wave0.y, 0.05) * 14.0;
    return 1.0 / (1.0 + pow(distance(p.xz, frame.cam_pos.xz) / reach, 2.0));
}

fn rx_displace(world: vec3<f32>) -> vec3<f32> {
    if (mesh.surf.z < 0.5 || mesh.surf.z > 1.5) {
        return world;
    }
    return world + rx_waves(world.xz, frame.cam_pos.w).offset * rx_wave_fade(world);
}

/// Distance along the view axis of a depth-buffer value.
fn rx_linear_depth(d: f32) -> f32 {
    let near = frame.sky1.z;
    let far = frame.sky1.w;
    return near * far / max(far - d * (far - near), 1e-6);
}

fn rx_scene_depth(uv: vec2<f32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(scene_depth));
    let at = clamp(vec2<i32>(uv * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
    return textureLoad(scene_depth, at, 0);
}

/// Linear depth at a position, interpolated where the four texels around it lie on one surface.
fn rx_surface_depth(uv: vec2<f32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(scene_depth));
    let p = uv * vec2<f32>(dims) - vec2<f32>(0.5);
    let base = vec2<i32>(floor(p));
    let f = p - floor(p);
    let top = dims - vec2<i32>(1);
    let a = rx_linear_depth(textureLoad(scene_depth, clamp(base, vec2<i32>(0), top), 0));
    let b = rx_linear_depth(textureLoad(scene_depth, clamp(base + vec2<i32>(1, 0), vec2<i32>(0), top), 0));
    let c = rx_linear_depth(textureLoad(scene_depth, clamp(base + vec2<i32>(0, 1), vec2<i32>(0), top), 0));
    let d = rx_linear_depth(textureLoad(scene_depth, clamp(base + vec2<i32>(1, 1), vec2<i32>(0), top), 0));
    let near = min(min(a, b), min(c, d));
    let far = max(max(a, b), max(c, d));
    if (far - near > near * 0.05) {
        // Across an edge the average would be a surface that does not exist.
        return select(select(a, b, f.x > 0.5), select(c, d, f.x > 0.5), f.y > 0.5);
    }
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

fn compute_skin_matrix(j: vec4<u32>, w: vec4<f32>) -> mat4x4<f32> {
    let base = u32(mesh.trans.w);
    let wsum = w.x + w.y + w.z + w.w;
    if (base == 0u || wsum < 1e-4) {
        return mat4x4<f32>(
            vec4<f32>(1.0, 0.0, 0.0, 0.0),
            vec4<f32>(0.0, 1.0, 0.0, 0.0),
            vec4<f32>(0.0, 0.0, 1.0, 0.0),
            vec4<f32>(0.0, 0.0, 0.0, 1.0),
        );
    }
    let i0 = min(base + j.x, MAX_JOINTS - 1u);
    let i1 = min(base + j.y, MAX_JOINTS - 1u);
    let i2 = min(base + j.z, MAX_JOINTS - 1u);
    let i3 = min(base + j.w, MAX_JOINTS - 1u);
    return joint_palette.mats[i0] * w.x
         + joint_palette.mats[i1] * w.y
         + joint_palette.mats[i2] * w.z
         + joint_palette.mats[i3] * w.w;
}

@vertex
fn vs_main(
    @location(0) pos: vec3<f32>,
    @location(1) nrm: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
    @location(5) m0: vec4<f32>,
    @location(6) m1: vec4<f32>,
    @location(7) m2: vec4<f32>,
    @location(8) m3: vec4<f32>,
    @location(9) n0: vec4<f32>,
    @location(10) n1: vec4<f32>,
    @location(11) n2: vec4<f32>,
) -> VSOut {
    let model = mat4x4<f32>(m0, m1, m2, m3);
    let normal_mat = mat3x3<f32>(n0.xyz, n1.xyz, n2.xyz);
    let skin = compute_skin_matrix(joints, weights);
    let local_p = skin * vec4<f32>(pos, 1.0);
    let skin_n = mat3x3<f32>(skin[0].xyz, skin[1].xyz, skin[2].xyz) * nrm;
    let rest = model * local_p;
    let world = vec4<f32>(rx_displace(rest.xyz), 1.0);
    let view_pos = frame.view_mat * world;
    var out: VSOut;
    out.world = world.xyz;
    out.normal = normalize(normal_mat * skin_n);
    out.uv = uv;
    out.view_z = -view_pos.z;
    out.rest = rest.xyz;
    out.clip = frame.view_proj * world;
    return out;
}

// Depth-only pass for shadow maps & SSAO depth prepass (supports skinning!).
@vertex
fn vs_shadow(
    @location(0) pos: vec3<f32>,
    @location(1) nrm: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
    @location(5) m0: vec4<f32>,
    @location(6) m1: vec4<f32>,
    @location(7) m2: vec4<f32>,
    @location(8) m3: vec4<f32>,
    @location(9) n0: vec4<f32>,
    @location(10) n1: vec4<f32>,
    @location(11) n2: vec4<f32>,
) -> @builtin(position) vec4<f32> {
    _ = nrm;
    _ = uv;
    _ = n0;
    _ = n1;
    _ = n2;
    let model = mat4x4<f32>(m0, m1, m2, m3);
    let skin = compute_skin_matrix(joints, weights);
    let world = model * skin * vec4<f32>(pos, 1.0);
    return frame.view_proj * vec4<f32>(rx_displace(world.xyz), 1.0);
}

// ---- Environment (PMREM HDRI Cubemap + Procedural Sky fallback) ---------------------

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) vid: u32) -> SkyOut {
    var p = vec2<f32>(-1.0, -1.0);
    if (vid == 1u) { p = vec2<f32>(3.0, -1.0); }
    if (vid == 2u) { p = vec2<f32>(-1.0, 3.0); }
    var out: SkyOut;
    out.clip = vec4<f32>(p, 1.0, 1.0);
    out.ndc = p;
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow(max((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(0.0)), vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn decode_color(c: vec3<f32>) -> vec3<f32> {
    if (frame.ambient.w > 0.5) {
        return srgb_to_linear(c);
    }
    return c;
}

fn rotate_y(v: vec3<f32>, rad: f32) -> vec3<f32> {
    let c = cos(rad);
    let s = sin(rad);
    return vec3<f32>(v.x * c + v.z * s, v.y, -v.x * s + v.z * c);
}

/// Evaluate real PMREM HDRI cubemap when loaded, else analytic roughness-prefiltered sky/studio IBL.
fn sample_environment(dir_in: vec3<f32>, rough: f32) -> vec3<f32> {
    let dir = rotate_y(normalize(dir_in), frame.env_ground.w);
    let max_mip = frame.env_horizon.w;
    if (max_mip > 0.5) {
        let lod = clamp(rough, 0.0, 1.0) * max_mip;
        return textureSampleLevel(env_cube, env_samp, dir, lod).rgb;
    }

    let sky = decode_color(frame.env_sky.rgb);
    let horizon = decode_color(frame.env_horizon.rgb);
    let ground = decode_color(frame.env_ground.rgb);
    let sun_dir = normalize(frame.env_sun_dir.xyz);
    let sun_col = decode_color(frame.env_sun_color.rgb) * frame.env_sky.w;

    let y = dir.y;
    let sky_pow = mix(0.45, 1.4, rough);
    let sky_t = pow(clamp(y, 0.0, 1.0), sky_pow);
    let upper = mix(horizon, sky, sky_t);

    let gnd_pow = mix(0.35, 1.2, rough);
    let gnd_t = pow(clamp(-y, 0.0, 1.0), gnd_pow);
    let lower = mix(horizon * 0.72, ground, gnd_t);

    let blur_band = mix(0.025, 0.45, rough * rough);
    let blend = smoothstep(-blur_band, blur_band, y);
    var env = mix(lower, upper, blend);

    let eq = exp(-abs(y) * mix(9.0, 1.5, rough));
    env = env + horizon * eq * mix(0.18, 0.04, rough);

    let s_dot = max(dot(dir, sun_dir), 0.0);
    let sun_exp = mix(420.0, 4.0, pow(rough, 0.55));
    let sun_norm = mix(1.0, 0.14, rough);
    let sun_lobe = pow(s_dot, sun_exp) * sun_norm;
    let mie_halo = pow(s_dot, 8.0) * 0.12 * smoothstep(-0.15, 0.2, y);
    env = env + sun_col * (sun_lobe + mie_halo);
    return env;
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    let far_h = frame.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let near_h = frame.inv_view_proj * vec4<f32>(in.ndc, 0.0, 1.0);
    let ray = normalize(far_h.xyz / far_h.w - near_h.xyz / near_h.w);

    var col: vec3<f32>;
    if (frame.env_horizon.w > 0.5) {
        let rdir = rotate_y(ray, frame.env_ground.w);
        col = textureSampleLevel(env_cube, env_samp, rdir, 0.0).rgb * max(frame.hemi_sky.w, 0.01);
    } else {
        let sky = decode_color(frame.env_sky.rgb);
        let horizon = decode_color(frame.env_horizon.rgb);
        let ground = decode_color(frame.env_ground.rgb);
        let sun_dir = normalize(frame.env_sun_dir.xyz);
        let sun_col = decode_color(frame.env_sun_color.rgb) * frame.env_sky.w;

        let y = ray.y;
        let upper = mix(horizon, sky, pow(clamp(y, 0.0, 1.0), 0.38));
        let lower = mix(horizon * 0.72, ground, pow(clamp(-y, 0.0, 1.0), 0.45));
        col = mix(lower, upper, smoothstep(-0.02, 0.04, y));

        let s_dot = max(dot(ray, sun_dir), 0.0);
        let sun_disk = smoothstep(0.9982, 0.9994, s_dot) * 3.5;
        let sun_glow = pow(s_dot, 36.0) * 0.45 + pow(s_dot, 6.0) * 0.12;
        col = col + sun_col * (sun_disk + sun_glow) * smoothstep(-0.08, 0.06, y);
    }

    if (frame.fog_color.w > 0.5) {
        let fog_col = decode_color(frame.fog_color.rgb);
        let fog_horizon = exp(-abs(ray.y) * 14.0);
        col = mix(col, fog_col, fog_horizon * 0.65);
    }
    return vec4<f32>(col, 1.0);
}

// ---- PBR BRDF & Shadows (CSM + Spot + Point) ----------------------------------------

fn distribution_ggx(n_dot_h: f32, rough: f32) -> f32 {
    let a = rough * rough;
    let a2 = a * a;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1e-6);
}

fn visibility_smith(n_dot_v: f32, n_dot_l: f32, rough: f32) -> f32 {
    let a = rough * rough;
    let a2 = a * a;
    let ggx_v = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    let ggx_l = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    return 0.5 / max(ggx_v + ggx_l, 1e-5);
}

fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

fn env_brdf_ab(rough: f32, n_dot_v: f32) -> vec2<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = rough * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    return vec2<f32>(-1.04, 1.04) * a004 + r.zw;
}

fn perturb_normal(n: vec3<f32>, world: vec3<f32>, uv: vec2<f32>, map_n: vec3<f32>) -> vec3<f32> {
    let dp1 = dpdx(world);
    let dp2 = dpdy(world);
    let duv1 = dpdx(uv);
    let duv2 = dpdy(uv);
    let det = duv1.x * duv2.y - duv1.y * duv2.x;
    if (abs(det) < 1e-10) {
        return n;
    }
    let inv_det = 1.0 / det;
    let t_raw = (dp1 * duv2.y - dp2 * duv1.y) * inv_det;
    let b_raw = (dp2 * duv1.x - dp1 * duv2.x) * inv_det;
    let t = normalize(t_raw - n * dot(n, t_raw));
    let b = normalize(b_raw - n * dot(n, b_raw));
    let tbn = mat3x3<f32>(t, b, n);
    return normalize(tbn * map_n);
}

const POISSON_16: array<vec2<f32>, 16> = array<vec2<f32>, 16>(
    vec2<f32>(-0.94201624, -0.39906216), vec2<f32>( 0.94558609, -0.76890725),
    vec2<f32>(-0.09418410, -0.92938870), vec2<f32>( 0.34495938,  0.29387760),
    vec2<f32>(-0.91588581,  0.45771432), vec2<f32>(-0.81544232, -0.87912464),
    vec2<f32>(-0.38277543,  0.27676845), vec2<f32>( 0.97484398,  0.75648379),
    vec2<f32>( 0.44323325, -0.97511554), vec2<f32>( 0.53742981, -0.47373420),
    vec2<f32>(-0.26496911, -0.41893023), vec2<f32>( 0.79197514,  0.19090188),
    vec2<f32>(-0.24188840,  0.99706507), vec2<f32>(-0.81409955,  0.91437590),
    vec2<f32>( 0.19984126,  0.78641367), vec2<f32>( 0.14383161, -0.14100790),
);

fn interleaved_gradient_noise(px: vec2<f32>) -> f32 {
    let m = vec3<f32>(0.06711056, 0.00583715, 52.9829189);
    return fract(m.z * fract(dot(px, m.xy)));
}

fn sample_csm_layer(layer: i32, world: vec3<f32>, n: vec3<f32>, n_dot_l: f32, frag_xy: vec2<f32>) -> f32 {
    let texel = frame.shadow.z;
    let cascade_scale = 1.0 + f32(layer) * 0.85;
    let bias = max(frame.shadow.w, 0.0008) * cascade_scale * (1.2 + 1.8 * (1.0 - n_dot_l));
    let normal_offset = n * (0.015 + texel * 6.0) * cascade_scale * (1.0 + 1.5 * (1.0 - n_dot_l));
    let lp = frame.light_vp[layer] * vec4<f32>(world + normal_offset, 1.0);
    let uv = lp.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || lp.z > 1.0 || lp.z < 0.0) {
        return 1.0;
    }
    let compare = lp.z - bias;
    let angle = interleaved_gradient_noise(frag_xy) * 6.2831853;
    let ca = cos(angle);
    let sa = sin(angle);
    let rot = mat2x2<f32>(ca, sa, -sa, ca);
    let radius = frame.fog_params.w * texel;
    var lit = 0.0;
    for (var i = 0u; i < 16u; i = i + 1u) {
        let offset = (rot * POISSON_16[i]) * radius;
        lit = lit + textureSampleCompareLevel(shadow_map, shadow_samp, uv + offset, layer, compare);
    }
    return lit / 16.0;
}

fn directional_shadow(world: vec3<f32>, n: vec3<f32>, n_dot_l: f32, view_z: f32, frag_xy: vec2<f32>) -> f32 {
    if (frame.shadow.x < 0.5 || mesh.extra.z < 0.5) {
        return 1.0;
    }
    let count = i32(frame.env_sun_dir.w);
    var layer = 0;
    if (count > 1 && view_z > frame.csm_splits.x) {
        layer = 1;
    }
    if (count > 2 && view_z > frame.csm_splits.y) {
        layer = 2;
    }
    return sample_csm_layer(layer, world, n, n_dot_l, frag_xy);
}

fn spot_shadow(world: vec3<f32>, n: vec3<f32>, n_dot_l: f32, frag_xy: vec2<f32>) -> f32 {
    if (frame.env_sun_color.w < 0.5 || mesh.extra.z < 0.5) {
        return 1.0;
    }
    let texel = frame.shadow.z * 2.0;
    let bias = frame.shadow.w * 1.5 * (1.0 + 1.5 * (1.0 - n_dot_l));
    let lp_h = frame.spot_vp * vec4<f32>(world + n * texel * 2.0, 1.0);
    if (lp_h.w <= 1e-5) {
        return 1.0;
    }
    let lp = lp_h.xyz / lp_h.w;
    let uv = lp.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || lp.z > 1.0 || lp.z < 0.0) {
        return 1.0;
    }
    let compare = lp.z - bias;
    let angle = interleaved_gradient_noise(frag_xy) * 6.2831853;
    let ca = cos(angle);
    let sa = sin(angle);
    let rot = mat2x2<f32>(ca, sa, -sa, ca);
    var lit = 0.0;
    for (var i = 0u; i < 8u; i = i + 1u) {
        let offset = (rot * POISSON_16[i * 2u]) * (texel * 1.5);
        lit = lit + textureSampleCompareLevel(spot_shadow_map, shadow_samp, uv + offset, compare);
    }
    return lit / 8.0;
}

fn point_shadow(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let far = frame.point_shadow.w;
    if (far <= 0.0 || mesh.extra.z < 0.5) {
        return 1.0;
    }
    let delta = world - frame.point_shadow.xyz;
    let ad = abs(delta);
    // Perspective cube-map depth depends on the face-normal axis distance, not Euclidean length.
    let z_face = max(ad.x, max(ad.y, ad.z));
    if (z_face >= far) {
        return 1.0;
    }
    let bias = frame.shadow.w * 4.0;
    let dir = delta + n * (bias * z_face * 2.0);
    let near = far * 0.01;
    let compare = far * (z_face - near) / (max(z_face, near) * (far - near)) - bias;
    return textureSampleCompareLevel(point_shadow_map, point_shadow_samp, dir, clamp(compare, 0.0, 1.0));
}

fn eval_direct_pbr(
    n: vec3<f32>,
    v: vec3<f32>,
    l: vec3<f32>,
    n_dot_v: f32,
    diffuse_color: vec3<f32>,
    f0: vec3<f32>,
    rough: f32,
    energy_comp: vec3<f32>,
    clearcoat: f32,
    cc_rough: f32,
    radiance: vec3<f32>,
) -> vec3<f32> {
    let n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0) {
        return vec3<f32>(0.0);
    }
    let h = normalize(l + v);
    let n_dot_h = max(dot(n, h), 0.0);
    let h_dot_v = max(dot(h, v), 0.0);

    let f = fresnel_schlick(h_dot_v, f0);
    let d = distribution_ggx(n_dot_h, rough);
    let vis = visibility_smith(n_dot_v, n_dot_l, rough);
    let spec = (d * vis) * f * energy_comp;
    let diff = (vec3<f32>(1.0) - f) * diffuse_color / PI;
    var brdf = diff + spec;

    if (clearcoat > 0.001) {
        let f_cc = fresnel_schlick(h_dot_v, vec3<f32>(0.04)) * clearcoat;
        let d_cc = distribution_ggx(n_dot_h, cc_rough);
        let v_cc = visibility_smith(n_dot_v, n_dot_l, cc_rough);
        brdf = brdf * (vec3<f32>(1.0) - f_cc) + (d_cc * v_cc) * f_cc;
    }
    return brdf * radiance * n_dot_l;
}

fn apply_fog(col: vec3<f32>, world: vec3<f32>) -> vec3<f32> {
    if (frame.fog_color.w <= 0.5) {
        return col;
    }
    let dist = length(frame.cam_pos.xyz - world);
    let fog_col = decode_color(frame.fog_color.rgb);
    var ff = 0.0;
    if (frame.fog_color.w < 1.5) {
        ff = clamp((dist - frame.fog_params.x) / max(frame.fog_params.y - frame.fog_params.x, 1e-4), 0.0, 1.0);
    } else {
        let d = dist * frame.fog_params.z;
        ff = 1.0 - exp(-(d * d));
    }
    return mix(col, fog_col, clamp(ff, 0.0, 1.0));
}

// ---- Surfaces -----------------------------------------------------------------------------------

struct Surface {
    albedo: vec3<f32>,
    alpha: f32,
    emissive: vec3<f32>,
    // Shading normal, and the smooth normal shadows are offset along.
    normal: vec3<f32>,
    geom_normal: vec3<f32>,
    metallic: f32,
    roughness: f32,
    ao: f32,
    clearcoat: f32,
    clearcoat_roughness: f32,
    transmission: f32,
    ior: f32,
    thickness: f32,
    attenuation: vec3<f32>,
    iridescence: f32,
    film_ior: f32,
    film_nm: f32,
    dispersion: f32,
    sheen: vec3<f32>,
    sheen_roughness: f32,
    subsurface: vec3<f32>,
    subsurface_focus: f32,
    anisotropy: f32,
    tangent: vec3<f32>,
    reflectivity: f32,
    rim: vec3<f32>,
    rim_power: f32,
    // White water, 0..1.
    foam: f32,
    unlit: bool,
};

/// The mesh's material at this pixel: uniforms, texture maps and the built-in procedural kinds.
fn standard_surface(in: VSOut, front_facing: bool) -> Surface {
    let uv = in.uv * mesh.uv_xf.xy + mesh.uv_xf.zw;

    let t_albedo = textureSample(albedo_tex, mat_samp, uv);
    let t_normal = textureSample(normal_tex, mat_samp, uv);
    let t_mr = textureSample(mr_tex, mat_samp, uv);
    let t_ao = textureSample(ao_tex, mat_samp, uv);
    let t_emissive = textureSample(emissive_tex, mat_samp, uv);
    let du = dpdx(in.uv);
    let dv = dpdy(in.uv);
    let px = dpdx(in.world);
    let py = dpdy(in.world);

    var s: Surface;
    s.albedo = decode_color(mesh.base.rgb);
    s.alpha = mesh.base.a;
    if (mesh.maps.x > 0.5) {
        s.albedo = s.albedo * decode_color(t_albedo.rgb);
        s.alpha = s.alpha * t_albedo.a;
    }

    s.emissive = decode_color(mesh.emissive.rgb);
    if (mesh.maps.w >= 1.5) {
        s.emissive = s.emissive * decode_color(t_emissive.rgb);
    }
    s.unlit = mesh.extra.w > 0.5;

    var n = normalize(in.normal);
    if (!front_facing) {
        n = -n;
    }
    s.geom_normal = n;
    if (mesh.maps.y > 0.5) {
        var mn = t_normal.xyz * 2.0 - vec3<f32>(1.0);
        mn.x = mn.x * mesh.pbr.z;
        mn.y = mn.y * mesh.pbr.z;
        n = perturb_normal(n, in.world, uv, normalize(mn));
    }
    s.normal = n;

    s.metallic = clamp(mesh.pbr.x, 0.0, 1.0);
    s.roughness = clamp(mesh.pbr.y, 0.04, 1.0);
    if (mesh.maps.z > 0.5) {
        s.roughness = clamp(s.roughness * t_mr.g, 0.04, 1.0);
        s.metallic = clamp(s.metallic * t_mr.b, 0.0, 1.0);
    }

    s.ao = 1.0;
    let has_ao_map = (mesh.maps.w == 1.0) || (mesh.maps.w >= 2.5);
    if (has_ao_map) {
        s.ao = mix(1.0, t_ao.r, clamp(mesh.pbr.w, 0.0, 1.0));
    }

    s.clearcoat = clamp(mesh.extra.x, 0.0, 1.0);
    s.clearcoat_roughness = clamp(mesh.extra.y, 0.03, 1.0);
    s.transmission = clamp(mesh.trans.x, 0.0, 1.0);
    s.ior = clamp(mesh.trans.y, 1.0, 2.5);
    s.thickness = max(mesh.trans.z, 0.0);
    s.attenuation = decode_color(mesh.atten.rgb);
    s.iridescence = mesh.film.x;
    s.film_ior = mesh.film.y;
    s.film_nm = mesh.film.z;
    s.dispersion = mesh.film.w;
    s.sheen = decode_color(mesh.sheen.rgb);
    s.sheen_roughness = mesh.sheen.w;
    s.subsurface = decode_color(mesh.subsurface.rgb);
    s.subsurface_focus = mesh.subsurface.w;
    s.anisotropy = mesh.surf.x;
    s.reflectivity = mesh.surf.y;
    s.rim = decode_color(mesh.rim.rgb);
    s.rim_power = mesh.rim.w;

    if (s.anisotropy != 0.0) {
        // Direction of increasing u, in the plane of the surface.
        let det = du.x * dv.y - du.y * dv.x;
        let raw = (px * dv.y - py * du.y) * sign(det);
        let t = raw - n * dot(n, raw);
        s.tangent = select(normalize(cross(n, vec3<f32>(0.0, 1.0, 0.01))), t / max(length(t), 1e-12), dot(t, t) > 1e-16);
    }

    let kind = i32(mesh.surf.z + 0.5);
    if (kind == 1) {
        rx_water_surface(&s, in);
    } else if (kind == 2) {
        rx_wet_surface(&s, in);
    } else if (kind == 3) {
        rx_terrain_surface(&s, in);
    }
    return s;
}

fn rx_water_surface(s: ptr<function, Surface>, in: VSOut) {
    let time = frame.cam_pos.w * mesh.wave0.z;
    let fade = rx_wave_fade(in.rest);
    let wave = rx_waves(in.rest.xz, frame.cam_pos.w);
    // Ripples too small for the grid: three drifting noise layers, calmer towards the horizon.
    var slope = vec2<f32>(0.0);
    let p = in.rest.xz / max(mesh.wave0.y, 0.05);
    // Ripples finer than a pixel would only shimmer.
    let pixel = length(fwidth(p));
    slope = slope + rx_fbm2(p * 3.1 + vec2<f32>(time * 0.21, time * 0.13), 3).yz * 0.24 * (1.0 - smoothstep(0.04, 0.2, pixel));
    slope = slope + rx_fbm2(p * 7.7 - vec2<f32>(time * 0.33, -time * 0.27), 3).yz * 0.11 * (1.0 - smoothstep(0.016, 0.08, pixel));
    let calm = 1.0 / (1.0 + in.view_z / (mesh.wave0.y * 9.0));
    slope = slope * mesh.wave1.w * calm;
    let big = mix(vec3<f32>(0.0, 1.0, 0.0), wave.normal, fade);
    var n = normalize(vec3<f32>(big.x / big.y - slope.x, 1.0, big.z / big.y - slope.y));
    (*s).geom_normal = vec3<f32>(0.0, 1.0, 0.0);
    // A wave cannot show its far side: lean grazing normals back towards the viewer.
    let v = normalize(frame.cam_pos.xyz - in.world);
    let away = min(dot(n, v) - 0.03, 0.0);
    n = normalize(n - v * away);
    (*s).normal = n;

    let crest = smoothstep(0.62, 0.18, wave.fold) * fade;
    let behind = rx_linear_depth(rx_scene_depth(in.clip.xy * frame.viewport.zw)) - in.view_z;
    let shore = (1.0 - smoothstep(0.0, mesh.wave0.x * 1.6 + 0.12, behind)) * step(0.0, behind);
    if (max(crest, shore) > 0.0) {
        let froth = rx_fbm2(in.rest.xz * 2.3 / max(mesh.wave0.y, 0.05) * 1.7 + vec2<f32>(time * 0.15, 0.0), 5).x;
        (*s).foam = clamp(smoothstep(0.38, 0.72, froth + crest * 0.45 + shore * 0.5 - 0.12) * max(crest, shore) * mesh.wave1.x, 0.0, 1.0);
    }
    (*s).metallic = 0.0;
    (*s).ior = 1.333;
    (*s).roughness = mix(max((*s).roughness, 0.04), 0.85, (*s).foam);
    // Distant ripples blur into a broader highlight.
    (*s).roughness = max((*s).roughness, mix(0.22, 0.04, calm));
}

/// Pavement after rain: dark soaked ground with mirror-flat puddles.
fn rx_wet_surface(s: ptr<function, Surface>, in: VSOut) {
    let p = in.world.xz * mesh.wave0.x;
    let pool = rx_fbm2(p * 0.55 + vec2<f32>(3.1, 7.9), 5).x;
    let level = mix(0.68, 0.24, clamp(mesh.wave0.y, 0.0, 1.0));
    let puddle = smoothstep(level, level + 0.07, pool);
    let damp = smoothstep(level - 0.22, level + 0.02, pool);
    let grit = rx_fbm2(p * 21.0, 4);
    let bump = grit.yz * 0.014 * (1.0 - puddle);
    (*s).normal = normalize((*s).normal + vec3<f32>(-bump.x, 0.0, -bump.y));
    (*s).albedo = (*s).albedo * (0.62 + 0.75 * grit.x) * mix(1.0, 0.4, damp);
    (*s).roughness = mix(mix((*s).roughness, 0.34, damp), 0.04, puddle);
    (*s).reflectivity = (*s).reflectivity * mix(0.45, 1.0, puddle);
}

/// Rock that carries snow where it is high and flat enough.
fn rx_terrain_surface(s: ptr<function, Surface>, in: VSOut) {
    // Height is part of the lookup, or cliffs would show the pattern stretched downwards.
    let detail = rx_fbm2(in.world.xz * 0.9 + in.world.y * vec2<f32>(0.55, -0.48), 5);
    let broad = rx_fbm2(in.world.xz * 0.07, 3).x;
    let close = 1.0 / (1.0 + in.view_z * 0.02);
    let n = normalize((*s).normal + vec3<f32>(-detail.y, 0.0, -detail.z) * 0.22 * close);
    let strata = rx_noise2(vec2<f32>(in.world.y * 0.9 + broad * 9.0 + detail.x * 1.4, broad * 5.0)).x;
    let rock = (*s).albedo * (0.55 + 0.5 * detail.x + 0.25 * strata);
    let line = mesh.wave0.x + (broad - 0.5) * mesh.wave0.y * 2.0;
    let high = smoothstep(line - mesh.wave0.y, line + mesh.wave0.y, in.world.y + (detail.x - 0.5) * mesh.wave0.y);
    let snow = high * smoothstep(0.52, 0.74, n.y);
    (*s).albedo = mix(rock, (*s).attenuation, snow);
    (*s).normal = normalize(mix(n, (*s).normal, snow * 0.7));
    (*s).roughness = mix((*s).roughness, 0.62, snow);
}

/// Reflectance of a thin film (oil, soap, anodised metal): light from its two faces interferes.
fn rx_film(cos_v: f32, film_ior: f32, nm: f32) -> vec3<f32> {
    let sin2 = (1.0 - cos_v * cos_v) / (film_ior * film_ior);
    let path = 2.0 * film_ior * nm * sqrt(max(1.0 - sin2, 0.0));
    let phase = 2.0 * PI * path / vec3<f32>(650.0, 532.0, 450.0);
    // The second harmonic keeps thicker films pastel instead of pure RGB.
    return clamp(vec3<f32>(0.5) + 0.42 * cos(phase + PI) + 0.1 * cos(2.0 * phase), vec3<f32>(0.0), vec3<f32>(1.0));
}

/// March a reflected ray against the depth buffer. rgb = what it hits, a = confidence.
///
/// The steps are even on the screen rather than in the world, so that nothing wider than a step
/// is jumped over however far away it is. `along` runs from 0 to 1 across the ray's image.
fn rx_reflect_screen(origin: vec3<f32>, dir: vec3<f32>, rough: f32) -> vec4<f32> {
    let eye = length(frame.cam_pos.xyz - origin);
    let slack = eye * 0.002 + 0.002;
    let start = frame.view_proj * vec4<f32>(origin, 1.0);
    let toward = frame.view_proj * vec4<f32>(dir, 0.0);
    // Stop in front of the near plane when the ray comes back at the camera.
    var reach = eye * 20.0 + 50.0;
    if (toward.w < 0.0) { reach = min(reach, (start.w - frame.sky1.z * 1.05) / -toward.w); }
    if (reach <= 0.0) { return vec4<f32>(0.0); }
    let stop = start + toward * reach;
    let from_uv = start.xy / start.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let to_uv = stop.xy / stop.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let pixels = max(length((to_uv - from_uv) * frame.viewport.xy), 1.0);

    // Clear the surface the ray leaves.
    let clear = eye * 0.006 / reach;
    var along = clear * stop.w / (start.w + clear * (stop.w - start.w));
    var size = min(max(frame.viewport.y * 0.002, 1.5) / pixels, 0.025);
    along = along + size;
    var last = 0.0;
    var came_from = start.w;
    var behind = false;
    for (var i = 0; i < 100; i = i + 1) {
        if (along >= 1.0) { break; }
        let uv = mix(from_uv, to_uv, along);
        if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) { break; }
        // The distance from the camera's plane is linear in its inverse across the screen.
        let depth = start.w * stop.w / mix(stop.w, start.w, along);
        // One texel is enough to notice a crossing; finding it takes the interpolated surface.
        let surface = rx_linear_depth(rx_scene_depth(uv));
        let under = depth > surface + slack;
        // The ray went out of sight, or through a second surface while it was. Find where, then
        // see whether it hit something there or only passed behind the edge of something nearer.
        if (under && (!behind || came_from < surface)) {
            var lo = last;
            var hi = along;
            var at = uv;
            var gap = depth - surface;
            for (var k = 0; k < 6; k = k + 1) {
                let mid = (lo + hi) * 0.5;
                let p = mix(from_uv, to_uv, mid);
                let g = start.w * stop.w / mix(stop.w, start.w, mid) - rx_surface_depth(p);
                if (g > slack) { hi = mid; gap = g; at = p; } else { lo = mid; }
            }
            let far = reach * hi * start.w / mix(stop.w, start.w, hi);
            // On a surface the gap has closed by now. At an edge it stays open: a little way behind
            // one is taken for the side of the same thing, which the camera cannot see.
            let sure = 1.0 - smoothstep(0.3, 1.0, (gap - slack) / (slack + far * 0.06));
            if (sure > 0.0) {
                let edge = smoothstep(vec2<f32>(0.0), vec2<f32>(0.09), at) * smoothstep(vec2<f32>(0.0), vec2<f32>(0.09), vec2<f32>(1.0) - at);
                // The cone of a rough reflection widens with the distance travelled.
                let lod = clamp(log2(1.0 + rough * far / max(eye, 0.1) * frame.viewport.y * 0.35), 0.0, frame.sky1.y);
                let hit = textureSampleLevel(opaque_copy, env_samp, at, lod).rgb;
                return vec4<f32>(min(hit, vec3<f32>(40.0)), sure * edge.x * edge.y * (1.0 - smoothstep(0.35, 0.7, rough)));
            }
        }
        behind = under;
        came_from = depth;
        last = along;
        size = size * 1.022;
        along = along + size;
    }
    return vec4<f32>(0.0);
}

/// The scene behind a point, blurred by roughness.
fn rx_behind(world: vec3<f32>, frag: vec2<f32>, blend: f32, rough: f32) -> vec3<f32> {
    let clip = frame.view_proj * vec4<f32>(world, 1.0);
    let raw = (clip.xy / max(clip.w, 1e-4)) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let lo = vec2<f32>(0.002);
    let hi = vec2<f32>(0.998);
    let uv = clamp(mix(frag * frame.viewport.zw, raw, blend), lo, hi);
    if (frame.sky1.y > 0.5) {
        // Four rotated taps hide the texels of the smaller mips.
        let lod = clamp(rough * (frame.sky1.y + 1.0), 0.0, frame.sky1.y);
        let angle = interleaved_gradient_noise(frag) * 6.2831853;
        let r = vec2<f32>(cos(angle), sin(angle)) * (exp2(lod) - 1.0) * 0.75 * frame.viewport.zw;
        var sum = textureSampleLevel(opaque_copy, env_samp, clamp(uv + r, lo, hi), lod).rgb;
        sum = sum + textureSampleLevel(opaque_copy, env_samp, clamp(uv - r, lo, hi), lod).rgb;
        sum = sum + textureSampleLevel(opaque_copy, env_samp, clamp(uv + vec2<f32>(-r.y, r.x), lo, hi), lod).rgb;
        sum = sum + textureSampleLevel(opaque_copy, env_samp, clamp(uv + vec2<f32>(r.y, -r.x), lo, hi), lod).rgb;
        return sum * 0.25;
    }
    let blur = rough * rough * 14.0 * frame.viewport.zw;
    var sum = textureSampleLevel(opaque_copy, env_samp, uv, 0.0).rgb * 0.4;
    sum = sum + textureSampleLevel(opaque_copy, env_samp, clamp(uv + blur, lo, hi), 0.0).rgb * 0.15;
    sum = sum + textureSampleLevel(opaque_copy, env_samp, clamp(uv - blur, lo, hi), 0.0).rgb * 0.15;
    sum = sum + textureSampleLevel(opaque_copy, env_samp, clamp(uv + vec2<f32>(blur.x, -blur.y), lo, hi), 0.0).rgb * 0.15;
    sum = sum + textureSampleLevel(opaque_copy, env_samp, clamp(uv + vec2<f32>(-blur.x, blur.y), lo, hi), 0.0).rgb * 0.15;
    return sum;
}

/// Light that leaves the water from below its surface, before Fresnel.
fn rx_water_body(s: Surface, in: VSOut, v: vec3<f32>, light: vec3<f32>, sun: vec3<f32>, sun_dir: vec3<f32>) -> vec3<f32> {
    let screen = in.clip.xy * frame.viewport.zw;
    let here = rx_linear_depth(rx_scene_depth(screen));
    let deep = max(here - in.view_z, 0.0);
    let bend = s.normal.xz * clamp(deep * 0.35, 0.0, 1.0) * 0.11;
    var uv = clamp(screen + vec2<f32>(bend.x, bend.y), vec2<f32>(0.002), vec2<f32>(0.998));
    var under = rx_linear_depth(rx_scene_depth(uv)) - in.view_z;
    if (under < 0.0) {
        // The bent ray landed on something above the water.
        uv = screen;
        under = deep;
    }
    let clarity = max(mesh.wave1.z, 0.01);
    // Water swallows red first; the base colour says what is left.
    let keep = exp(-(vec3<f32>(1.12) - min(s.albedo * 1.6, vec3<f32>(1.0))) * under / clarity);
    let bottom = textureSampleLevel(opaque_copy, env_samp, uv, 0.0).rgb;
    let crest = clamp(in.world.y - in.rest.y, 0.0, 10.0) / max(mesh.wave0.x * 2.2, 0.01);
    let through = pow(clamp(dot(v, -sun_dir), 0.0, 1.0), 4.0) * crest * crest;
    let tip = s.attenuation * sun * (through * 0.55 + 0.05 * crest * max(sun_dir.y, 0.0));
    return bottom * keep + s.albedo * light * (vec3<f32>(1.0) - keep) * 0.5 + tip;
}

/// One light on a surface: diffuse, highlight, clearcoat, sheen and light through thin parts.
fn rx_light(s: Surface, v: vec3<f32>, l: vec3<f32>, n_dot_v: f32, diffuse: vec3<f32>, f0: vec3<f32>, energy: vec3<f32>, radiance: vec3<f32>, unshadowed: vec3<f32>) -> vec3<f32> {
    var out = vec3<f32>(0.0);
    if (s.subsurface_focus > 0.0) {
        let wrap = clamp((dot(s.normal, l) + 0.55) / 1.55, 0.0, 1.0);
        let through = pow(clamp(dot(v, -normalize(l + s.normal * 0.45)), 0.0, 1.0), s.subsurface_focus);
        out = s.subsurface * unshadowed / PI * (wrap * wrap * 0.35 + through * 1.4);
    }
    let n_dot_l = dot(s.normal, l);
    if (n_dot_l <= 0.0) {
        return out;
    }
    if (s.anisotropy == 0.0) {
        out = out + eval_direct_pbr(s.normal, v, l, n_dot_v, diffuse, f0, s.roughness, energy, s.clearcoat, s.clearcoat_roughness, radiance);
    } else {
        let h = normalize(l + v);
        let b = cross(s.normal, s.tangent);
        let a = s.roughness * s.roughness;
        let at = max(a * (1.0 + s.anisotropy), 0.002);
        let ab = max(a * (1.0 - s.anisotropy), 0.002);
        let e = vec3<f32>(dot(h, s.tangent) / at, dot(h, b) / ab, dot(h, s.normal));
        let d = dot(e, e);
        let f = fresnel_schlick(max(dot(h, v), 0.0), f0);
        let spec = f * energy * visibility_smith(n_dot_v, n_dot_l, s.roughness) / (PI * at * ab * d * d);
        out = out + ((vec3<f32>(1.0) - f) * diffuse / PI + min(spec, vec3<f32>(60.0))) * radiance * n_dot_l;
    }
    if (dot(s.sheen, s.sheen) > 0.0) {
        // Charlie sheen: fibres that catch light at grazing angles.
        let n_dot_h = clamp(dot(s.normal, normalize(l + v)), 0.0, 1.0);
        let inv = 1.0 / max(s.sheen_roughness * s.sheen_roughness, 0.005);
        let d = (2.0 + inv) * pow(max(1.0 - n_dot_h * n_dot_h, 0.0), inv * 0.5) / (2.0 * PI);
        out = out + s.sheen * d / (4.0 * (n_dot_l + n_dot_v - n_dot_l * n_dot_v)) * radiance * n_dot_l;
    }
    return out;
}

/// Light a surface with everything in the scene. The result is premultiplied.
fn shade_surface(in: VSOut, s_in: Surface) -> vec4<f32> {
    var s = s_in;
    if (s.unlit) {
        let col = apply_fog(s.albedo + s.emissive, in.world);
        return vec4<f32>(col * s.alpha, s.alpha);
    }
    let water = mesh.surf.z > 0.5 && mesh.surf.z < 1.5;
    let n = s.normal;
    let rough = s.roughness;
    let v = normalize(frame.cam_pos.xyz - in.world);
    let n_dot_v = max(dot(n, v), 1e-4);
    let dielectric_f0 = pow((s.ior - 1.0) / (s.ior + 1.0), 2.0);
    var f0 = mix(vec3<f32>(dielectric_f0), s.albedo, s.metallic);
    if (s.iridescence > 0.0) {
        // No real film is even: let it run thicker and thinner across the surface.
        let flow = rx_noise3(in.world * 1.1 + vec3<f32>(0.0, frame.cam_pos.w * 0.05, 0.0)) + 0.5 * rx_noise3(in.world * 2.7);
        let film = rx_film(n_dot_v, s.film_ior, s.film_nm * (0.72 + 0.4 * flow));
        f0 = mix(f0, film * mix(vec3<f32>(0.55), s.albedo, s.metallic), s.iridescence);
    }
    var diffuse_color = s.albedo * (1.0 - s.metallic) * (1.0 - s.transmission);
    if (water) {
        diffuse_color = vec3<f32>(0.9) * s.foam;
    }

    let ab = env_brdf_ab(rough, n_dot_v);
    let energy_comp = vec3<f32>(1.0) + f0 * (0.28 * rough * rough * (1.0 - 0.5 * n_dot_v));

    var lo = vec3<f32>(0.0);
    var sun = vec3<f32>(0.0);
    var sun_dir = vec3<f32>(0.0, 1.0, 0.0);

    for (var i = 0u; i < MAX_DIR; i = i + 1u) {
        if (f32(i) >= frame.counts.x) { break; }
        let dl = frame.dir[i];
        let l = normalize(-dl.xyz);
        let full = decode_color(frame.dir_color[i].rgb) * dl.w * PI;
        if (i == 0u) {
            sun = full;
            sun_dir = l;
        }
        if (dot(n, l) <= 0.0 && s.subsurface_focus <= 0.0) { continue; }
        var shadow = 1.0;
        if (i == 0u) {
            shadow = directional_shadow(in.world, s.geom_normal, max(dot(s.geom_normal, l), 0.0), in.view_z, in.clip.xy);
        }
        lo = lo + rx_light(s, v, l, n_dot_v, diffuse_color, f0, energy_comp, full * shadow, full);
    }

    for (var i = 0u; i < MAX_POINT; i = i + 1u) {
        if (f32(i) >= frame.counts.y) { break; }
        let pl = frame.point[i];
        let delta = pl.xyz - in.world;
        let dist = length(delta);
        let l = delta / max(dist, 1e-4);
        if (dot(n, l) <= 0.0 && s.subsurface_focus <= 0.0) { continue; }
        var atten = 1.0;
        if (pl.w > 0.0) {
            let ratio = clamp(1.0 - dist / pl.w, 0.0, 1.0);
            atten = ratio * ratio;
        }
        var shadow = 1.0;
        if (i == 0u) {
            shadow = point_shadow(in.world, s.geom_normal);
        }
        let pc = frame.point_color[i];
        let full = decode_color(pc.rgb) * pc.a * atten * PI;
        lo = lo + rx_light(s, v, l, n_dot_v, diffuse_color, f0, energy_comp, full * shadow, full);
    }

    for (var i = 0u; i < MAX_SPOT; i = i + 1u) {
        if (f32(i) >= frame.counts.z) { break; }
        let sp = frame.spot_pos[i];
        let sd = frame.spot_dir[i];
        let delta = sp.xyz - in.world;
        let dist = length(delta);
        let l = delta / max(dist, 1e-4);
        if (dot(n, l) <= 0.0 && s.subsurface_focus <= 0.0) { continue; }
        let cos_angle = dot(-l, normalize(sd.xyz));
        let cos_outer = frame.spot_params[i].x;
        let cos_inner = sd.w;
        let cone = smoothstep(cos_outer, max(cos_inner, cos_outer + 0.001), cos_angle);
        if (cone <= 0.0) { continue; }
        var atten = cone;
        if (sp.w > 0.0) {
            let ratio = clamp(1.0 - dist / sp.w, 0.0, 1.0);
            atten = atten * ratio * ratio;
        }
        var shadow = 1.0;
        if (i == 0u) {
            shadow = spot_shadow(in.world, s.geom_normal, max(dot(s.geom_normal, l), 0.0), in.clip.xy);
        }
        let sc = frame.spot_color[i];
        let full = decode_color(sc.rgb) * sc.a * atten * PI;
        lo = lo + rx_light(s, v, l, n_dot_v, diffuse_color, f0, energy_comp, full * shadow, full);
    }

    var bent = n;
    if (s.anisotropy != 0.0) {
        // Brushed metal smears its reflection across the grooves.
        let across = select(cross(n, s.tangent), s.tangent, s.anisotropy < 0.0);
        let grain = normalize(cross(cross(across, v), across));
        bent = normalize(mix(n, grain, abs(s.anisotropy) * 0.55));
    }
    var r_vec = reflect(-v, bent);
    if (water) {
        // A ray that leaves downwards meets the next wave: bend it back into the sky, smoothly.
        r_vec = normalize(vec3<f32>(r_vec.x, 0.5 * (r_vec.y + sqrt(r_vec.y * r_vec.y + 0.03)), r_vec.z));
    }
    let env_strength = frame.hemi_sky.w;
    let f_env = f0 * ab.x + vec3<f32>(ab.y);
    let spec_ao = clamp(pow(n_dot_v + s.ao, exp2(-16.0 * rough - 1.0)) - 1.0 + s.ao, 0.0, 1.0);

    var env_diff = decode_color(frame.ambient.rgb);
    var env_spec = env_diff;

    if (frame.counts.w > 0.5) {
        let hemi_w = n.y * 0.5 + 0.5;
        let hemi_d = mix(decode_color(frame.hemi_ground.rgb), decode_color(frame.hemi_sky.rgb), hemi_w);
        let hemi_r = mix(decode_color(frame.hemi_ground.rgb), decode_color(frame.hemi_sky.rgb), r_vec.y * 0.5 + 0.5);
        env_diff = env_diff + hemi_d;
        env_spec = env_spec + hemi_r;
    }

    if (env_strength > 0.001) {
        let ibl_diff = sample_environment(n, 0.95) * env_strength;
        let ibl_spec = sample_environment(r_vec, rough) * env_strength;
        env_diff = env_diff + ibl_diff;
        env_spec = env_spec + ibl_spec;
    }

    // Only meshes drawn after the opaque snapshot can look at it.
    if (frame.sky1.y >= 0.0 && mesh.surf.y > 0.0 && s.reflectivity > 0.0 && rough < 0.7) {
        let hit = rx_reflect_screen(in.world + s.geom_normal * (0.004 + in.view_z * 0.002), r_vec, rough);
        env_spec = mix(env_spec, hit.rgb, hit.a * clamp(s.reflectivity, 0.0, 1.0));
    }

    var ibl = diffuse_color * env_diff * s.ao + env_spec * f_env * energy_comp * spec_ao;
    ibl = ibl + s.sheen * env_diff * pow(1.0 - n_dot_v, 3.0) * s.ao;
    if (s.subsurface_focus > 0.0) {
        ibl = ibl + s.subsurface * sample_environment(-v, 0.9) * env_strength * 0.25;
    }

    if (water) {
        let body = rx_water_body(s, in, v, env_diff + sun * max(sun_dir.y, 0.0) / PI, sun / PI, sun_dir);
        ibl = ibl + body * (vec3<f32>(1.0) - fresnel_schlick(n_dot_v, f0)) * (1.0 - s.foam);
    }

    // Glass transmission: the opaque scene seen through a slab of this thickness.
    if (s.transmission > 0.001) {
        let blend = clamp(s.thickness * 0.65 + 0.25, 0.0, 1.0);
        var bg_col: vec3<f32>;
        if (s.dispersion > 0.0) {
            // Shorter wavelengths bend more, so each colour looks along its own ray.
            let spread = s.dispersion * 0.09 * (s.ior - 1.0) + s.dispersion * 0.02;
            // Behind each facet of a cut stone lie many more, and light bounces between them.
            // Stand-ins for those: flat-sided cells, each with a tilt of its own.
            let inner = refract(-v, n, 1.0 / max(s.ior, 1.001));
            let q = (in.world + inner * s.thickness * 0.5) * (3.6 / max(s.thickness, 0.05)) + n * 2.0;
            // Three slanted families of planes cut irregular shards instead of cubes.
            let cell = floor(vec3<f32>(dot(q, vec3<f32>(0.82, 0.66, 0.21)), dot(q, vec3<f32>(-0.71, 0.74, 0.38)), dot(q, vec3<f32>(0.18, -0.52, 0.93))));
            let tilt = vec3<f32>(rx_hash3(cell), rx_hash3(cell + 19.7), rx_hash3(cell + 43.3)) * 2.0 - 1.0;
            let cut = clamp((s.ior - 1.65) * 2.6, 0.0, 1.0);
            let facet = normalize(mix(mix(-n, inner, 0.35), tilt - n * 0.6, cut * 0.75));
            for (var c = 0; c < 3; c = c + 1) {
                let ior = max(s.ior + spread * f32(c - 1), 1.001);
                let dir = refract(-v, n, 1.0 / ior);
                var through = rx_behind(in.world + dir * s.thickness * 0.45, in.clip.xy, blend, rough)[c];
                if (env_strength > 0.001) {
                    // A second bounce off the far side brings in the fire of a cut stone.
                    let back = normalize(reflect(dir, facet) + vec3<f32>(0.0, 0.25 * cut, 0.0));
                    var fire = sample_environment(back, rough)[c] * env_strength * (1.0 + cut * 0.5);
                    fire = fire + sun[c] * cut * pow(max(dot(back, sun_dir), 0.0), 220.0) * 5.0;
                    through = mix(through, fire, clamp(s.dispersion * (s.ior - 1.0) * 0.75, 0.0, 0.8));
                }
                bg_col[c] = through;
            }
        } else {
            let refr_dir = refract(-v, n, 1.0 / s.ior);
            bg_col = rx_behind(in.world + refr_dir * s.thickness * 0.45, in.clip.xy, blend, rough);
        }
        let absorb = exp(-s.thickness * (vec3<f32>(1.0) - s.attenuation) * 1.4);
        let trans_tint = s.albedo * absorb;
        let fresnel_t = fresnel_schlick(n_dot_v, f0);
        ibl = ibl + bg_col * trans_tint * (vec3<f32>(1.0) - fresnel_t) * s.transmission * (1.0 - s.metallic);
    }

    if (s.clearcoat > 0.001 && (env_strength > 0.001 || frame.counts.w > 0.5)) {
        let cc_ab = env_brdf_ab(s.clearcoat_roughness, n_dot_v);
        let cc_f = (vec3<f32>(0.04) * cc_ab.x + vec3<f32>(cc_ab.y)) * s.clearcoat;
        var cc_env = decode_color(frame.ambient.rgb);
        if (env_strength > 0.001) {
            cc_env = cc_env + sample_environment(r_vec, s.clearcoat_roughness) * env_strength;
        }
        ibl = ibl * (vec3<f32>(1.0) - cc_f) + cc_env * cc_f * spec_ao;
    }

    var rim = vec3<f32>(0.0);
    if (s.rim_power > 0.0) {
        rim = s.rim * pow(clamp(1.0 - n_dot_v, 0.0, 1.0), s.rim_power);
    }

    let col = apply_fog(lo + ibl + s.emissive + rim, in.world);
    return vec4<f32>(col * s.alpha, s.alpha);
}

// --- DEFAULT_FRAGMENT_START ---

@fragment
fn fs_main(in: VSOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let s = standard_surface(in, front_facing);
    if (mesh.emissive.w > 0.0 && s.alpha < mesh.emissive.w) {
        discard;
    }
    return shade_surface(in, s);
}
