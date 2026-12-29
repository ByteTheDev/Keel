//! HDR 3D post-processing shaders:
//! - Bright-pass extraction (soft knee)
//! - Dual-filter Kawase downsample & upsample bloom pyramid
//! - ACES Filmic / AgX / Reinhard / Linear tone mapping + exposure + color grading + vignette
//!   + premultiplied alpha composite onto the 2D target

struct PostU {
    // x = exposure, y = tone_mapping (0=none, 1=aces, 2=agx, 3=reinhard), z = srgb_encode (0/1), w = bloom_intensity
    p0: vec4<f32>,
    // x = bloom_threshold, y = bloom_radius, z = vignette, w = saturation
    p1: vec4<f32>,
    // x = contrast, y = texel_x, z = texel_y, w = unused
    p2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> post: PostU;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var bloom_tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;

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

// Soft-knee bright pass extraction from HDR scene texture (premultiplied RGB).
@fragment
fn fs_bloom_extract(in: VSOut) -> @location(0) vec4<f32> {
    let t = vec2<f32>(post.p2.y, post.p2.z);
    // 4-tap box prefilter to reduce fireflies on thin specular highlights.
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

// 13-tap CoD / Dual-Kawase downsample for smooth, artifact-free bloom mips.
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

// 9-tap tent upsample (blended additively onto the next finer bloom level).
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

// ACES Filmic (Narkowicz 2015 fit).
fn tonemap_aces(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

// AgX approximation (Troy Sobotka / Blender 4 / Three.js AgXToneMapping).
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
    let alpha = clamp(hdr.a, 0.0, 1.0);

    // Early out when pixel is completely transparent and has no bloom halo.
    let bloom_energy = max(bloom.r, max(bloom.g, bloom.b));
    if (alpha < 1e-4 && bloom_energy < 1e-4) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    // Un-premultiply scene HDR before tone mapping, then add bloom.
    var col = select(vec3<f32>(0.0), hdr.rgb / max(alpha, 1e-4), alpha > 1e-4);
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

    // Contrast & saturation grading
    let contrast = post.p2.x;
    if (abs(contrast - 1.0) > 1e-3) {
        col = clamp((col - vec3<f32>(0.5)) * contrast + vec3<f32>(0.5), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let sat = post.p1.w;
    if (abs(sat - 1.0) > 1e-3) {
        let g = vec3<f32>(luma(col));
        col = clamp(mix(g, col, sat), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Subtle cinematic vignette
    let vig = post.p1.z;
    if (vig > 1e-3) {
        let d = (in.uv - vec2<f32>(0.5)) * 2.0;
        let v_fac = clamp(1.0 - dot(d, d) * 0.35 * vig, 0.0, 1.0);
        col = col * v_fac;
    }

    // Premultiplied output for clean alpha + bloom halo compositing over 2D UI.
    let out_a = clamp(max(alpha, clamp(bloom_energy, 0.0, 1.0)), 0.0, 1.0);
    return vec4<f32>(col * out_a, out_a);
}
