//! Forward 3D pass: metallic/roughness PBR (GGX) with clearcoat, rim glow, up to 4 directional
//! + 4 point lights, procedural studio/sky IBL reflections, ACES Filmic tonemapping, and shadow maps.

const MAX_DIR: u32 = 4u;
const MAX_POINT: u32 = 4u;
const PI: f32 = 3.14159265;

struct Frame {
    view_proj: mat4x4<f32>,
    cam_pos: vec4<f32>,
    // xyz = travel direction, w = intensity.
    dir: array<vec4<f32>, 4>,
    dir_color: array<vec4<f32>, 4>,
    // xyz = position, w = range (<= 0 = infinite).
    point: array<vec4<f32>, 4>,
    point_color: array<vec4<f32>, 4>,
    // x = directional count, y = point count, z = env mode (0 legacy, 1 studio, 2 sunset, 3 cyber, 4 night), w = tonemap (1 = ACES).
    counts: vec4<f32>,
    // rgb = ambient, w = env intensity.
    ambient: vec4<f32>,
    light_vp: mat4x4<f32>,
    // x = shadows on, y = directional map size, z = 1/size, w = depth bias.
    shadow: vec4<f32>,
    // xyz = first point light's position, w = cube far plane (0 = no point shadow).
    point_shadow: vec4<f32>,
};

struct MeshU {
    base: vec4<f32>,
    // rgb = emissive, w = clearcoat roughness.
    emissive: vec4<f32>,
    // metal, roughness, clearcoat, has_texture.
    params: vec4<f32>,
    // rgb = rim Fresnel color, w = rim power.
    rim: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> mesh: MeshU;
@group(0) @binding(2) var shadow_map: texture_depth_2d;
@group(0) @binding(3) var shadow_samp: sampler_comparison;
@group(0) @binding(4) var point_shadow_map: texture_depth_cube;
@group(0) @binding(5) var point_shadow_samp: sampler_comparison;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VSOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_main(
    @location(0) pos: vec3<f32>,
    @location(1) nrm: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) m0: vec4<f32>,
    @location(4) m1: vec4<f32>,
    @location(5) m2: vec4<f32>,
    @location(6) m3: vec4<f32>,
    @location(7) n0: vec4<f32>,
    @location(8) n1: vec4<f32>,
    @location(9) n2: vec4<f32>,
) -> VSOut {
    let model = mat4x4<f32>(m0, m1, m2, m3);
    let normal_mat = mat3x3<f32>(n0.xyz, n1.xyz, n2.xyz);
    let world = model * vec4<f32>(pos, 1.0);
    var out: VSOut;
    out.world = world.xyz;
    out.normal = normalize(normal_mat * nrm);
    out.uv = uv;
    out.clip = frame.view_proj * world;
    return out;
}

@vertex
fn vs_shadow(
    @location(0) pos: vec3<f32>,
    @location(1) nrm: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) m0: vec4<f32>,
    @location(4) m1: vec4<f32>,
    @location(5) m2: vec4<f32>,
    @location(6) m3: vec4<f32>,
    @location(7) n0: vec4<f32>,
    @location(8) n1: vec4<f32>,
    @location(9) n2: vec4<f32>,
) -> @builtin(position) vec4<f32> {
    _ = nrm;
    _ = uv;
    _ = n0;
    _ = n1;
    _ = n2;
    let model = mat4x4<f32>(m0, m1, m2, m3);
    return frame.view_proj * model * vec4<f32>(pos, 1.0);
}

fn distribution_ggx(n_dot_h: f32, rough: f32) -> f32 {
    let a = rough * rough;
    let a2 = a * a;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1e-6);
}

fn visibility_smith(n_dot_v: f32, n_dot_l: f32, rough: f32) -> f32 {
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let gv = n_dot_v / (n_dot_v * (1.0 - k) + k);
    let gl = n_dot_l / (n_dot_l * (1.0 - k) + k);
    return gv * gl / max(4.0 * n_dot_v * n_dot_l, 1e-5);
}

fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

fn env_brdf_approx(f0: vec3<f32>, rough: f32, n_dot_v: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = rough * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + vec3<f32>(ab.y);
}

// Procedural pre-filtered studio / sky IBL environment, roughness-broadened so smooth metals
// catch crisp studio softbox panels and rough surfaces receive soft hemisphere fill.
fn sample_env(dir: vec3<f32>, rough: f32, mode: u32) -> vec3<f32> {
    let d = normalize(dir);
    let y = d.y;
    let sharp = mix(18.0, 1.4, rough);
    let panel_exp = mix(42.0, 2.5, rough);
    if (mode == 1u) {
        // Studio softbox cyclorama
        let sky = mix(vec3<f32>(0.22, 0.25, 0.34), vec3<f32>(0.55, 0.62, 0.78), smoothstep(-0.1, 0.85, y));
        let ground = mix(vec3<f32>(0.08, 0.09, 0.12), vec3<f32>(0.18, 0.19, 0.23), smoothstep(-0.9, 0.0, y));
        var col = mix(ground, sky, smoothstep(-0.12 - rough * 0.25, 0.12 + rough * 0.25, y));
        // Overhead key softbox + warm right rim + cool left rim
        let key_box = pow(max(dot(d, normalize(vec3<f32>(0.25, 0.88, 0.40))), 0.0), panel_exp) * 2.6;
        let warm_rim = pow(max(dot(d, normalize(vec3<f32>(0.85, 0.32, -0.42))), 0.0), sharp) * 1.45;
        let cool_rim = pow(max(dot(d, normalize(vec3<f32>(-0.88, 0.26, 0.38))), 0.0), sharp) * 1.35;
        let horizon_band = exp(-abs(y) * mix(10.0, 2.5, rough)) * 0.42;
        col = col + vec3<f32>(1.0, 0.98, 0.96) * key_box
                  + vec3<f32>(1.0, 0.82, 0.64) * warm_rim
                  + vec3<f32>(0.56, 0.78, 1.0) * cool_rim
                  + vec3<f32>(0.45, 0.52, 0.68) * horizon_band;
        return col;
    } else if (mode == 2u) {
        // Golden sunset sky
        let sky = mix(vec3<f32>(1.05, 0.46, 0.22), vec3<f32>(0.14, 0.16, 0.42), smoothstep(0.0, 0.75, max(y, 0.0)));
        let ground = vec3<f32>(0.12, 0.08, 0.10);
        var col = mix(ground, sky, smoothstep(-0.15, 0.18, y));
        let sun = pow(max(dot(d, normalize(vec3<f32>(-0.55, 0.22, -0.80))), 0.0), panel_exp * 1.5) * 4.2;
        col = col + vec3<f32>(1.0, 0.78, 0.42) * sun;
        return col;
    } else if (mode == 3u) {
        // Cyber neon studio (cyan + magenta + violet)
        let sky = mix(vec3<f32>(0.12, 0.06, 0.24), vec3<f32>(0.04, 0.05, 0.14), smoothstep(0.0, 0.8, max(y, 0.0)));
        let ground = vec3<f32>(0.04, 0.03, 0.08);
        var col = mix(ground, sky, smoothstep(-0.15, 0.2, y));
        let cyan_strip = pow(max(dot(d, normalize(vec3<f32>(-0.82, 0.38, 0.42))), 0.0), sharp) * 2.8;
        let magenta_strip = pow(max(dot(d, normalize(vec3<f32>(0.84, 0.30, -0.45))), 0.0), sharp) * 2.6;
        let top_bar = pow(max(dot(d, normalize(vec3<f32>(0.0, 0.96, 0.28))), 0.0), panel_exp) * 2.2;
        let hor = exp(-abs(y) * mix(9.0, 2.2, rough)) * 0.55;
        col = col + vec3<f32>(0.15, 0.88, 1.0) * cyan_strip
                  + vec3<f32>(1.0, 0.22, 0.78) * magenta_strip
                  + vec3<f32>(0.85, 0.92, 1.0) * top_bar
                  + vec3<f32>(0.36, 0.24, 0.75) * hor;
        return col;
    } else {
        // Deep night moonlight
        let sky = mix(vec3<f32>(0.07, 0.11, 0.22), vec3<f32>(0.02, 0.03, 0.08), smoothstep(0.0, 0.85, max(y, 0.0)));
        var col = mix(vec3<f32>(0.02, 0.02, 0.04), sky, smoothstep(-0.1, 0.15, y));
        let moon = pow(max(dot(d, normalize(vec3<f32>(0.45, 0.72, 0.52))), 0.0), panel_exp) * 2.5;
        col = col + vec3<f32>(0.72, 0.84, 1.0) * moon;
        return col;
    }
}

fn aces_tonemap(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn directional_shadow(world: vec3<f32>, n: vec3<f32>) -> f32 {
    if (frame.shadow.x < 0.5) {
        return 1.0;
    }
    let texel = frame.shadow.z;
    let bias = frame.shadow.w;
    let lp = frame.light_vp * vec4<f32>(world + n * texel * 2.0, 1.0);
    let uv = lp.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || lp.z > 1.0) {
        return 1.0;
    }
    let compare = lp.z - bias;
    var lit = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let offset = vec2<f32>(f32(x), f32(y)) * texel;
            lit = lit + textureSampleCompareLevel(shadow_map, shadow_samp, uv + offset, compare);
        }
    }
    return lit / 9.0;
}

fn point_shadow(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let far = frame.point_shadow.w;
    if (far <= 0.0) {
        return 1.0;
    }
    let delta = world - frame.point_shadow.xyz;
    let dist = length(delta);
    let bias = frame.shadow.w * 6.0;
    let dir = delta / max(dist, 1e-5) + n * (bias * 2.0);
    let near = far * 0.01;
    let compare = far * (dist - near) / (dist * (far - near)) - bias;
    return textureSampleCompareLevel(point_shadow_map, point_shadow_samp, dir, compare);
}

@fragment
fn fs_main(in: VSOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let v = normalize(frame.cam_pos.xyz - in.world);
    let n_dot_v = max(dot(n, v), 1e-4);
    let metal = clamp(mesh.params.x, 0.0, 1.0);
    let rough = clamp(mesh.params.y, 0.04, 1.0);
    let clearcoat = clamp(mesh.params.z, 0.0, 1.0);
    let cc_rough = clamp(mesh.emissive.w, 0.04, 1.0);
    var albedo = mesh.base.rgb;
    var alpha = mesh.base.a;
    if (mesh.params.w > 0.5) {
        let t = textureSample(tex, samp, in.uv);
        albedo = albedo * t.rgb;
        alpha = alpha * t.a;
    }
    let f0 = mix(vec3<f32>(0.04), albedo, metal);
    let diffuse_color = albedo * (1.0 - metal);
    var lo = vec3<f32>(0.0);

    for (var i = 0u; i < MAX_DIR; i = i + 1u) {
        if (f32(i) >= frame.counts.x) { break; }
        let dl = frame.dir[i];
        let l = normalize(-dl.xyz);
        let n_dot_l = max(dot(n, l), 0.0);
        if (n_dot_l <= 0.0) { continue; }
        let h = normalize(l + v);
        let n_dot_h = max(dot(n, h), 0.0);
        let h_dot_v = max(dot(h, v), 0.0);
        let f = fresnel_schlick(h_dot_v, f0);
        var spec = distribution_ggx(n_dot_h, rough) * visibility_smith(n_dot_v, n_dot_l, rough) * f;
        if (clearcoat > 0.001) {
            let fc = fresnel_schlick(h_dot_v, vec3<f32>(0.04)) * clearcoat;
            let cc_spec = distribution_ggx(n_dot_h, cc_rough) * visibility_smith(n_dot_v, n_dot_l, cc_rough) * fc;
            spec = spec * (vec3<f32>(1.0) - fc) + cc_spec;
        }
        let diffuse = (vec3<f32>(1.0) - f) * diffuse_color / PI;
        var shadow = 1.0;
        if (i == 0u) {
            shadow = directional_shadow(in.world, n);
        }
        let radiance = frame.dir_color[i].rgb * dl.w * PI;
        lo = lo + (diffuse + spec) * radiance * n_dot_l * shadow;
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
            atten = pow(clamp(1.0 - dist / pl.w, 0.0, 1.0), 2.0);
        }
        let h = normalize(l + v);
        let n_dot_h = max(dot(n, h), 0.0);
        let h_dot_v = max(dot(h, v), 0.0);
        let f = fresnel_schlick(h_dot_v, f0);
        var spec = distribution_ggx(n_dot_h, rough) * visibility_smith(n_dot_v, n_dot_l, rough) * f;
        if (clearcoat > 0.001) {
            let fc = fresnel_schlick(h_dot_v, vec3<f32>(0.04)) * clearcoat;
            let cc_spec = distribution_ggx(n_dot_h, cc_rough) * visibility_smith(n_dot_v, n_dot_l, cc_rough) * fc;
            spec = spec * (vec3<f32>(1.0) - fc) + cc_spec;
        }
        let diffuse = (vec3<f32>(1.0) - f) * diffuse_color / PI;
        var shadow = 1.0;
        if (i == 0u) {
            shadow = point_shadow(in.world, n);
        }
        let pc = frame.point_color[i];
        let radiance = pc.rgb * pc.a * atten * PI;
        lo = lo + (diffuse + spec) * radiance * n_dot_l * shadow;
    }

    let env_mode = u32(frame.counts.z + 0.5);
    var ambient_diffuse: vec3<f32>;
    var ambient_specular: vec3<f32>;
    if (env_mode == 0u) {
        let env = frame.ambient.rgb;
        ambient_diffuse = diffuse_color * env;
        ambient_specular = env * env_brdf_approx(f0, rough, n_dot_v);
    } else {
        let r = reflect(-v, n);
        let env_k = max(frame.ambient.w, 0.1);
        let env_diff = sample_env(n, 0.92, env_mode) * env_k + frame.ambient.rgb * 0.25;
        let env_spec = sample_env(r, rough, env_mode) * env_k;
        ambient_diffuse = diffuse_color * env_diff;
        ambient_specular = env_spec * env_brdf_approx(f0, rough, n_dot_v);
        if (clearcoat > 0.001) {
            let cc_env = sample_env(r, cc_rough, env_mode) * env_k;
            ambient_specular = ambient_specular + cc_env * env_brdf_approx(vec3<f32>(0.04), cc_rough, n_dot_v) * clearcoat;
        }
    }

    var rim_glow = vec3<f32>(0.0);
    if (mesh.rim.w > 0.0) {
        rim_glow = mesh.rim.rgb * pow(clamp(1.0 - n_dot_v, 0.0, 1.0), mesh.rim.w);
    }

    var col = lo + ambient_diffuse + ambient_specular + mesh.emissive.rgb + rim_glow;
    if (frame.counts.w > 0.5) {
        col = aces_tonemap(col);
        col = pow(col, vec3<f32>(1.0 / 2.2));
    }
    return vec4<f32>(col, alpha);
}
