//! HDR 3D post-processing shaders:
//! - Screen-Space Ambient Occlusion (SSAO) from 1x depth + depth-aware bilateral blur
//! - Soft-knee bright-pass extraction + Dual-filter Kawase downsample & upsample bloom pyramid
//! - ACES Filmic / AgX / Reinhard / Linear tone mapping + exposure + SSAO modulation
//!   + color grading + vignette + premultiplied alpha composite onto the 2D target

struct PostU {
    // x = exposure, y = tone_mapping (0=none, 1=aces, 2=agx, 3=reinhard), z = srgb_encode (0/1), w = bloom_intensity
    p0: vec4<f32>,
    // x = bloom_threshold, y = bloom_radius, z = vignette, w = saturation
    p1: vec4<f32>,
    // x = contrast, y = texel_x, z = texel_y, w = ssao_intensity (0 = off)
    p2: vec4<f32>,
    // x = ssao_radius, y = ssao_bias, z = cam_near, w = cam_far
    p3: vec4<f32>,
    inv_proj: mat4x4<f32>,
    proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> post: PostU;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var bloom_tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var ssao_tex: texture_2d<f32>;
@group(0) @binding(5) var depth_tex: texture_depth_2d;

struct VSOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) vid: u32) -> VSOut {
    var p = vec2<f32>(-1.0, -1.0);
    if (vid == 1u) { p = vec2<f32>(3.0, -1.0); }
    if (vid == 2u) { p = vec2<f32>(-1.0, 3.0); }
    var out: VSOut;
    out.clip = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn ign(px: vec2<f32>) -> f32 {
    let m = vec3<f32>(0.06711056, 0.00583715, 52.9829189);
    return fract(m.z * fract(dot(px, m.xy)));
}

fn view_pos_from_depth(uv: vec2<f32>, d: f32) -> vec3<f32> {
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0);
    let h = post.inv_proj * ndc;
    return h.xyz / max(h.w, 1e-5);
}

fn sample_depth_uv(uv: vec2<f32>) -> f32 {
    let dims = vec2<f32>(textureDimensions(depth_tex));
    let coord = clamp(vec2<i32>(uv * dims), vec2<i32>(0), vec2<i32>(dims) - vec2<i32>(1));
    return textureLoad(depth_tex, coord, 0);
}

const SSAO_KERNEL: array<vec3<f32>, 16> = array<vec3<f32>, 16>(
    vec3<f32>( 0.14,  0.08,  0.12), vec3<f32>(-0.22,  0.15,  0.18),
    vec3<f32>( 0.09, -0.27,  0.22), vec3<f32>(-0.18, -0.21,  0.29),
    vec3<f32>( 0.35,  0.14,  0.24), vec3<f32>(-0.31,  0.28,  0.31),
    vec3<f32>( 0.24, -0.39,  0.34), vec3<f32>(-0.42, -0.19,  0.38),
    vec3<f32>( 0.51,  0.25,  0.41), vec3<f32>(-0.14,  0.58,  0.44),
    vec3<f32>( 0.44, -0.45,  0.49), vec3<f32>(-0.56, -0.33,  0.52),
    vec3<f32>( 0.65,  0.06,  0.58), vec3<f32>(-0.48,  0.52,  0.62),
    vec3<f32>( 0.18, -0.71,  0.68), vec3<f32>(-0.72,  0.12,  0.74),
);

@fragment
fn fs_ssao(in: VSOut) -> @location(0) vec4<f32> {
    let d = sample_depth_uv(in.uv);
    if (d >= 0.9999) {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }
    let pos = view_pos_from_depth(in.uv, d);
    let t = vec2<f32>(post.p2.y, post.p2.z);
    let px = view_pos_from_depth(in.uv + vec2<f32>(t.x, 0.0), sample_depth_uv(in.uv + vec2<f32>(t.x, 0.0)));
    let py = view_pos_from_depth(in.uv + vec2<f32>(0.0, t.y), sample_depth_uv(in.uv + vec2<f32>(0.0, t.y)));
    let n_raw = cross(py - pos, px - pos);
    if (dot(n_raw, n_raw) < 1e-12) {
        return vec4<f32>(1.0, d, 0.0, 1.0);
    }
    let n = normalize(n_raw);

    let angle = ign(in.clip.xy) * 6.2831853;
    var rand_v = vec3<f32>(cos(angle), sin(angle), 0.0);
    if (abs(dot(rand_v, n)) > 0.98) {
        rand_v = vec3<f32>(0.0, 0.0, 1.0);
    }
    let tangent = normalize(rand_v - n * dot(rand_v, n));
    let bitangent = cross(n, tangent);
    let tbn = mat3x3<f32>(tangent, bitangent, n);

    let radius = post.p3.x;
    let bias = post.p3.y;
    var occ = 0.0;
    for (var i = 0u; i < 16u; i = i + 1u) {
        let sample_v = pos + (tbn * SSAO_KERNEL[i]) * radius;
        let clip_s = post.proj * vec4<f32>(sample_v, 1.0);
        let s_uv = (clip_s.xy / max(clip_s.w, 1e-4)) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
        if (s_uv.x < 0.0 || s_uv.x > 1.0 || s_uv.y < 0.0 || s_uv.y > 1.0) {
            continue;
        }
        let sd = sample_depth_uv(s_uv);
        let s_pos = view_pos_from_depth(s_uv, sd);
        let range_check = smoothstep(0.0, 1.0, radius / max(abs(pos.z - s_pos.z), 1e-4));
        if (s_pos.z >= sample_v.z + bias) {
            occ = occ + range_check;
        }
    }
    let ao = clamp(1.0 - (occ / 16.0), 0.0, 1.0);
    return vec4<f32>(ao, d, 0.0, 1.0);
}

// Depth-aware bilateral blur for smooth, crisp-edged SSAO.
@fragment
fn fs_ssao_blur(in: VSOut) -> @location(0) vec4<f32> {
    let center = textureSample(src_tex, samp, in.uv);
    let t = vec2<f32>(post.p2.y, post.p2.z);
    var acc = 0.0;
    var wsum = 0.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let s = textureSample(src_tex, samp, in.uv + vec2<f32>(f32(x), f32(y)) * t);
            let dz = abs(s.g - center.g) * 60.0;
            let w = exp(-dz * dz) * exp(-f32(x * x + y * y) * 0.18);
            acc = acc + s.r * w;
            wsum = wsum + w;
        }
    }
    let ao = acc / max(wsum, 1e-4);
    return vec4<f32>(ao, ao, ao, 1.0);
}

@fragment
fn fs_bloom_extract(in: VSOut) -> @location(0) vec4<f32> {
    let t = vec2<f32>(post.p2.y, post.p2.z);
    let c0 = textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x, -t.y)).rgb;
    let c1 = textureSample(src_tex, samp, in.uv + vec2<f32>( t.x, -t.y)).rgb;
    let c2 = textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x,  t.y)).rgb;
    let c3 = textureSample(src_tex, samp, in.uv + vec2<f32>( t.x,  t.y)).rgb;
    let col = max((c0 + c1 + c2 + c3) * 0.25, vec3<f32>(0.0)) * post.p0.x;
    let br = max(col.r, max(col.g, col.b));
    let threshold = post.p1.x;
    let knee = threshold * 0.5 + 1e-4;
    let soft = clamp(br - threshold + knee, 0.0, 2.0 * knee);
    let contrib = max(br - threshold, soft * soft / (4.0 * knee)) / max(br, 1e-4);
    return vec4<f32>(col * contrib, 1.0);
}

@fragment
fn fs_bloom_down(in: VSOut) -> @location(0) vec4<f32> {
    let t = vec2<f32>(post.p2.y, post.p2.z) * post.p1.y;
    let c = textureSample(src_tex, samp, in.uv).rgb * 4.0;
    let a = textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x, -t.y)).rgb;
    let b = textureSample(src_tex, samp, in.uv + vec2<f32>( t.x, -t.y)).rgb;
    let d = textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x,  t.y)).rgb;
    let e = textureSample(src_tex, samp, in.uv + vec2<f32>( t.x,  t.y)).rgb;
    return vec4<f32>((c + a + b + d + e) * 0.125, 1.0);
}

@fragment
fn fs_bloom_up(in: VSOut) -> @location(0) vec4<f32> {
    let t = vec2<f32>(post.p2.y, post.p2.z) * post.p1.y;
    var sum = textureSample(src_tex, samp, in.uv).rgb * 4.0;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x,  0.0)).rgb * 2.0;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>( t.x,  0.0)).rgb * 2.0;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>( 0.0, -t.y)).rgb * 2.0;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>( 0.0,  t.y)).rgb * 2.0;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x, -t.y)).rgb;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>( t.x, -t.y)).rgb;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x,  t.y)).rgb;
    sum = sum + textureSample(src_tex, samp, in.uv + vec2<f32>( t.x,  t.y)).rgb;
    return vec4<f32>(sum / 16.0, 1.0);
}

fn tonemap_aces(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn tonemap_agx(col: vec3<f32>) -> vec3<f32> {
    let m_in = mat3x3<f32>(
        0.842479062253094, 0.0423282422610123, 0.0423756549057051,
        0.0784335999999992, 0.878468636469772, 0.0784336,
        0.0792237451477643, 0.0791661274605434, 0.879142973793104,
    );
    let m_out = mat3x3<f32>(
         1.19687900512017, -0.0528968517574562, -0.0529716355144438,
        -0.0980208811401368, 1.15190312990417, -0.0980434501171241,
        -0.0990297440797205, -0.0989611768448433, 1.15107367264116,
    );
    var v = max(m_in * col, vec3<f32>(1e-10));
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    v = clamp((log2(v) - min_ev) / (max_ev - min_ev), vec3<f32>(0.0), vec3<f32>(1.0));
    let x2 = v * v;
    let x4 = x2 * x2;
    v = 15.5 * x4 * x2 - 40.14 * x4 * v + 31.96 * x4 - 6.868 * x2 * v + 0.4298 * x2 + 0.1191 * v - 0.00232;
    v = m_out * v;
    return pow(clamp(v, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
}

fn tonemap_reinhard(x: vec3<f32>) -> vec3<f32> {
    return x / (vec3<f32>(1.0) + x);
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let cl = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = cl * 12.92;
    let hi = 1.055 * pow(cl, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, cl <= vec3<f32>(0.0031308));
}

@fragment
fn fs_composite(in: VSOut) -> @location(0) vec4<f32> {
    let hdr = textureSample(src_tex, samp, in.uv);
    let bloom = textureSample(bloom_tex, samp, in.uv).rgb * post.p0.w;
    let ssao_raw = textureSample(ssao_tex, samp, in.uv).r;
    let alpha = clamp(hdr.a, 0.0, 1.0);

    let bloom_energy = max(bloom.r, max(bloom.g, bloom.b));
    if (alpha < 1e-4 && bloom_energy < 1e-4) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    var col = select(vec3<f32>(0.0), hdr.rgb / max(alpha, 1e-4), alpha > 1e-4);
    let ssao_i = post.p2.w;
    if (ssao_i > 1e-3) {
        let ao_mod = clamp(pow(ssao_raw, ssao_i), 0.12, 1.0);
        col = col * ao_mod;
    }
    col = max(col, vec3<f32>(0.0)) * post.p0.x + bloom;

    let tm = post.p0.y;
    if (tm > 0.5 && tm < 1.5) {
        col = tonemap_aces(col);
    } else if (tm >= 1.5 && tm < 2.5) {
        col = tonemap_agx(col);
    } else if (tm >= 2.5) {
        col = tonemap_reinhard(col);
    }

    if (post.p0.z > 0.5) {
        col = linear_to_srgb(col);
    } else {
        col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    let contrast = post.p2.x;
    if (abs(contrast - 1.0) > 1e-3) {
        col = clamp((col - vec3<f32>(0.5)) * contrast + vec3<f32>(0.5), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let sat = post.p1.w;
    if (abs(sat - 1.0) > 1e-3) {
        let g = vec3<f32>(luma(col));
        col = clamp(mix(g, col, sat), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    let vig = post.p1.z;
    if (vig > 1e-3) {
        let d = (in.uv - vec2<f32>(0.5)) * 2.0;
        let v_fac = clamp(1.0 - dot(d, d) * 0.35 * vig, 0.0, 1.0);
        col = col * v_fac;
    }

    let out_a = clamp(max(alpha, clamp(bloom_energy, 0.0, 1.0)), 0.0, 1.0);
    return vec4<f32>(col * out_a, out_a);
}
