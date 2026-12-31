//! Forward HDR 3D PBR shader:
//! - GPU skeletal skinning (up to 128 joints per mesh) in both forward and shadow passes
//! - Metallic/roughness GGX + multi-scattering energy compensation + clearcoat + glass transmission/refraction
//! - Full PBR maps (albedo, tangent-space normal, metallic-roughness, AO + specular AO, emissive)
//! - 4 directional (3-cascade CSM soft 16-tap rotated Poisson PCF), 8 point (cube shadow),
//!   4 spot (perspective PCF shadow), hemisphere, and ambient lights
//! - Real PMREM HDRI cubemap IBL + skybox (with procedural sky/studio fallback)
//! - Linear / exponential-squared atmospheric fog

const MAX_DIR: u32 = 4u;
const MAX_POINT: u32 = 8u;
const MAX_SPOT: u32 = 4u;
const MAX_JOINTS: u32 = 128u;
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
};

struct JointPalette {
    mats: array<mat4x4<f32>, 128>,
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
};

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
    let world = model * local_p;
    let view_pos = frame.view_mat * world;
    var out: VSOut;
    out.world = world.xyz;
    out.normal = normalize(normal_mat * skin_n);
    out.uv = uv;
    out.view_z = -view_pos.z;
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
    return frame.view_proj * model * skin * vec4<f32>(pos, 1.0);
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

// --- DEFAULT_FRAGMENT_START ---

@fragment
fn fs_main(in: VSOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let uv = in.uv * mesh.uv_xf.xy + mesh.uv_xf.zw;

    let t_albedo = textureSample(albedo_tex, mat_samp, uv);
    let t_normal = textureSample(normal_tex, mat_samp, uv);
    let t_mr = textureSample(mr_tex, mat_samp, uv);
    let t_ao = textureSample(ao_tex, mat_samp, uv);
    let t_emissive = textureSample(emissive_tex, mat_samp, uv);

    var albedo = decode_color(mesh.base.rgb);
    var alpha = mesh.base.a;
    if (mesh.maps.x > 0.5) {
        albedo = albedo * decode_color(t_albedo.rgb);
        alpha = alpha * t_albedo.a;
    }

    if (mesh.emissive.w > 0.0 && alpha < mesh.emissive.w) {
        discard;
    }

    var emis = decode_color(mesh.emissive.rgb);
    let has_emissive_map = mesh.maps.w >= 1.5;
    if (has_emissive_map) {
        emis = emis * decode_color(t_emissive.rgb);
    }

    if (mesh.extra.w > 0.5) {
        let col = apply_fog(albedo + emis, in.world);
        return vec4<f32>(col * alpha, alpha);
    }

    var n = normalize(in.normal);
    if (!front_facing) {
        n = -n;
    }
    let geom_n = n;
    if (mesh.maps.y > 0.5) {
        var mn = t_normal.xyz * 2.0 - vec3<f32>(1.0);
        mn.x = mn.x * mesh.pbr.z;
        mn.y = mn.y * mesh.pbr.z;
        n = perturb_normal(n, in.world, uv, normalize(mn));
    }

    var metal = clamp(mesh.pbr.x, 0.0, 1.0);
    var rough = clamp(mesh.pbr.y, 0.04, 1.0);
    if (mesh.maps.z > 0.5) {
        rough = clamp(rough * t_mr.g, 0.04, 1.0);
        metal = clamp(metal * t_mr.b, 0.0, 1.0);
    }

    var ao = 1.0;
    let has_ao_map = (mesh.maps.w == 1.0) || (mesh.maps.w >= 2.5);
    if (has_ao_map) {
        ao = mix(1.0, t_ao.r, clamp(mesh.pbr.w, 0.0, 1.0));
    }

    let clearcoat = clamp(mesh.extra.x, 0.0, 1.0);
    let cc_rough = clamp(mesh.extra.y, 0.03, 1.0);
    let transmission = clamp(mesh.trans.x, 0.0, 1.0);
    let ior = clamp(mesh.trans.y, 1.0, 2.5);
    let thickness = max(mesh.trans.z, 0.0);

    let v = normalize(frame.cam_pos.xyz - in.world);
    let n_dot_v = max(dot(n, v), 1e-4);
    let dielectric_f0 = pow((ior - 1.0) / (ior + 1.0), 2.0);
    let f0 = mix(vec3<f32>(dielectric_f0), albedo, metal);
    let diffuse_color = albedo * (1.0 - metal) * (1.0 - transmission);

    let ab = env_brdf_ab(rough, n_dot_v);
    let energy_comp = vec3<f32>(1.0) + f0 * (0.28 * rough * rough * (1.0 - 0.5 * n_dot_v));

    var lo = vec3<f32>(0.0);

    for (var i = 0u; i < MAX_DIR; i = i + 1u) {
        if (f32(i) >= frame.counts.x) { break; }
        let dl = frame.dir[i];
        let l = normalize(-dl.xyz);
        let n_dot_l = max(dot(n, l), 0.0);
        if (n_dot_l <= 0.0) { continue; }
        var shadow = 1.0;
        if (i == 0u) {
            shadow = directional_shadow(in.world, geom_n, max(dot(geom_n, l), 0.0), in.view_z, in.clip.xy);
        }
        let radiance = decode_color(frame.dir_color[i].rgb) * dl.w * PI * shadow;
        lo = lo + eval_direct_pbr(n, v, l, n_dot_v, diffuse_color, f0, rough, energy_comp, clearcoat, cc_rough, radiance);
    }

    for (var i = 0u; i < MAX_POINT; i = i + 1u) {
        if (f32(i) >= frame.counts.y) { break; }
        let pl = frame.point[i];
        let delta = pl.xyz - in.world;
        let dist = length(delta);
        let l = delta / max(dist, 1e-4);
        let n_dot_l = max(dot(n, l), 0.0);
        if (n_dot_l <= 0.0) { continue; }
        var atten = 1.0;
        if (pl.w > 0.0) {
            let ratio = clamp(1.0 - dist / pl.w, 0.0, 1.0);
            atten = ratio * ratio;
        }
        var shadow = 1.0;
        if (i == 0u) {
            shadow = point_shadow(in.world, geom_n);
        }
        let pc = frame.point_color[i];
        let radiance = decode_color(pc.rgb) * pc.a * atten * PI * shadow;
        lo = lo + eval_direct_pbr(n, v, l, n_dot_v, diffuse_color, f0, rough, energy_comp, clearcoat, cc_rough, radiance);
    }

    for (var i = 0u; i < MAX_SPOT; i = i + 1u) {
        if (f32(i) >= frame.counts.z) { break; }
        let sp = frame.spot_pos[i];
        let sd = frame.spot_dir[i];
        let delta = sp.xyz - in.world;
        let dist = length(delta);
        let l = delta / max(dist, 1e-4);
        let n_dot_l = max(dot(n, l), 0.0);
        if (n_dot_l <= 0.0) { continue; }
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
            shadow = spot_shadow(in.world, geom_n, max(dot(geom_n, l), 0.0), in.clip.xy);
        }
        let sc = frame.spot_color[i];
        let radiance = decode_color(sc.rgb) * sc.a * atten * PI * shadow;
        lo = lo + eval_direct_pbr(n, v, l, n_dot_v, diffuse_color, f0, rough, energy_comp, clearcoat, cc_rough, radiance);
    }

    let r_vec = reflect(-v, n);
    let env_strength = frame.hemi_sky.w;
    let f_env = f0 * ab.x + vec3<f32>(ab.y);
    let spec_ao = clamp(pow(n_dot_v + ao, exp2(-16.0 * rough - 1.0)) - 1.0 + ao, 0.0, 1.0);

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

    var ibl = diffuse_color * env_diff * ao + env_spec * f_env * energy_comp * spec_ao;

    // Physical Glass Transmission / Refraction sampling the resolved opaque HDR snapshot.
    if (transmission > 0.001) {
        let refr_dir = refract(-v, n, 1.0 / ior);
        let refr_world = in.world + refr_dir * thickness * 0.45;
        let refr_clip = frame.view_proj * vec4<f32>(refr_world, 1.0);
        let refr_uv_raw = (refr_clip.xy / max(refr_clip.w, 1e-4)) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
        let screen_uv = in.clip.xy * frame.viewport.zw;
        let refr_uv = clamp(mix(screen_uv, refr_uv_raw, clamp(thickness * 0.65 + 0.25, 0.0, 1.0)), vec2<f32>(0.002), vec2<f32>(0.998));

        // 5-tap frosted blur scaled by surface roughness.
        let blur = rough * rough * 14.0 * frame.viewport.zw;
        var bg_col = textureSampleLevel(opaque_copy, env_samp, refr_uv, 0.0).rgb * 0.4;
        bg_col = bg_col + textureSampleLevel(opaque_copy, env_samp, clamp(refr_uv + vec2<f32>( blur.x,  blur.y), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb * 0.15;
        bg_col = bg_col + textureSampleLevel(opaque_copy, env_samp, clamp(refr_uv + vec2<f32>(-blur.x,  blur.y), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb * 0.15;
        bg_col = bg_col + textureSampleLevel(opaque_copy, env_samp, clamp(refr_uv + vec2<f32>( blur.x, -blur.y), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb * 0.15;
        bg_col = bg_col + textureSampleLevel(opaque_copy, env_samp, clamp(refr_uv + vec2<f32>(-blur.x, -blur.y), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb * 0.15;

        let atten_col = decode_color(mesh.atten.rgb);
        let absorb = exp(-thickness * (vec3<f32>(1.0) - atten_col) * 1.4);
        let trans_tint = albedo * absorb;
        let fresnel_t = fresnel_schlick(n_dot_v, f0);
        ibl = ibl + bg_col * trans_tint * (vec3<f32>(1.0) - fresnel_t) * transmission * (1.0 - metal);
    }

    if (clearcoat > 0.001 && (env_strength > 0.001 || frame.counts.w > 0.5)) {
        let cc_ab = env_brdf_ab(cc_rough, n_dot_v);
        let cc_f = (vec3<f32>(0.04) * cc_ab.x + vec3<f32>(cc_ab.y)) * clearcoat;
        var cc_env = decode_color(frame.ambient.rgb);
        if (env_strength > 0.001) {
            cc_env = cc_env + sample_environment(r_vec, cc_rough) * env_strength;
        }
        ibl = ibl * (vec3<f32>(1.0) - cc_f) + cc_env * cc_f * spec_ao;
    }

    var rim = vec3<f32>(0.0);
    if (mesh.rim.w > 0.0) {
        rim = decode_color(mesh.rim.rgb) * pow(clamp(1.0 - n_dot_v, 0.0, 1.0), mesh.rim.w);
    }

    let col = apply_fog(lo + ibl + emis + rim, in.world);
    return vec4<f32>(col * alpha, alpha);
}
