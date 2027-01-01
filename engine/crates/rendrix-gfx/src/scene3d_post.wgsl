//! HDR 3D post-processing shaders:
//! - Screen-Space Ambient Occlusion (SSAO) from 1x depth + depth-aware bilateral blur
//! - Soft-knee bright-pass extraction + Dual-filter Kawase downsample & upsample bloom pyramid
//! - ACES Filmic / AgX / Reinhard / Linear tone mapping + exposure + SSAO modulation
//!   + color grading + vignette + premultiplied alpha composite onto the 2D target
//! - Bokeh depth of field, lens flare, chromatic aberration and film grain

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
    // x = chromatic aberration, y = film grain, z = time, w = lens flare.
    p4: vec4<f32>,
    // x = focus distance, y = aperture, z = largest blur (pixels), w = dither (0/1).
    p5: vec4<f32>,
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

/// Halve an image with a 4-sample box that overlaps its neighbours.
@fragment
fn fs_halve(in: VSOut) -> @location(0) vec4<f32> {
    let t = vec2<f32>(post.p2.y, post.p2.z) * 0.75;
    return (textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x, -t.y)) + textureSample(src_tex, samp, in.uv + vec2<f32>(t.x, -t.y))
        + textureSample(src_tex, samp, in.uv + vec2<f32>(-t.x, t.y)) + textureSample(src_tex, samp, in.uv + t)) * 0.25;
}

/// Ambient occlusion as a factor, multiplied onto the scene before fog and blur cover it.
@fragment
fn fs_ssao_apply(in: VSOut) -> @location(0) vec4<f32> {
    let ao = clamp(pow(textureSample(ssao_tex, samp, in.uv).r, post.p2.w), 0.12, 1.0);
    return vec4<f32>(ao, ao, ao, 1.0);
}

/// Radius in pixels of the disc a point at distance `z` becomes.
fn circle_of_confusion(z: f32) -> f32 {
    return min(abs(z - post.p5.x) / max(z, 1e-3) * post.p5.y, 1.0) * post.p5.z;
}

fn linear_depth(uv: vec2<f32>) -> f32 {
    let near = post.p3.z;
    let far = post.p3.w;
    return near * far / max(far - sample_depth_uv(uv) * (far - near), 1e-6);
}

/// Depth of field: gather along a golden-angle spiral. A sample counts once its own disc reaches
/// this pixel, and what lies behind may not spill over what is in focus.
@fragment
fn fs_dof(in: VSOut) -> @location(0) vec4<f32> {
    let here = linear_depth(in.uv);
    let own = circle_of_confusion(here);
    let t = vec2<f32>(post.p2.y, post.p2.z);
    var col = textureSampleLevel(src_tex, samp, in.uv, 0.0);
    var total = 1.0;
    let turn = ign(in.clip.xy) * 6.2831853;
    let step_scale = max(post.p5.z / 9.0, 0.35);
    var r = step_scale;
    var a = turn;
    for (var i = 0; i < 110; i = i + 1) {
        if (r >= post.p5.z) { break; }
        a = a + 2.39996323;
        let uv = in.uv + vec2<f32>(cos(a), sin(a)) * r * t;
        let s = textureSampleLevel(src_tex, samp, uv, 0.0);
        let z = linear_depth(uv);
        var size = circle_of_confusion(z);
        if (z > here) {
            size = clamp(size, 0.0, own * 2.0);
        }
        let m = smoothstep(r - 0.5 * step_scale, r + 0.5 * step_scale, size);
        col = col + mix(col / total, s, m);
        total = total + 1.0;
        r = r + step_scale * step_scale / r;
    }
    return col / total;
}

/// Reflections inside the lens: ghosts mirrored through the centre, a halo and a wide streak.
fn lens_flare(uv: vec2<f32>) -> vec3<f32> {
    let flipped = vec2<f32>(1.0) - uv;
    let axis = (vec2<f32>(0.5) - flipped) * 0.42;
    var sum = vec3<f32>(0.0);
    for (var i = 0; i < 5; i = i + 1) {
        let at = flipped + axis * f32(i);
        let fall = pow(clamp(1.0 - length(vec2<f32>(0.5) - at) / 0.72, 0.0, 1.0), 2.5);
        let split = axis * 0.06;
        let tint = mix(vec3<f32>(1.0, 0.75, 0.5), vec3<f32>(0.45, 0.7, 1.0), f32(i) * 0.25);
        sum = sum + vec3<f32>(textureSampleLevel(bloom_tex, samp, at - split, 0.0).r, textureSampleLevel(bloom_tex, samp, at, 0.0).g, textureSampleLevel(bloom_tex, samp, at + split, 0.0).b) * fall * tint * 0.018;
    }
    // The streak starts at a different offset in every pixel, which hides its samples.
    let shift = ign(uv / max(post.p2.yz, vec2<f32>(1e-6))) - 0.5;
    for (var i = -24; i <= 24; i = i + 1) {
        let x = (f32(i) + shift) * 0.013;
        sum = sum + min(textureSampleLevel(bloom_tex, samp, uv + vec2<f32>(x, 0.0), 0.0).rgb, vec3<f32>(6.0)) * exp(-abs(x) * 11.0) * vec3<f32>(0.35, 0.6, 1.0) * 0.016;
    }
    return sum;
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
    var hdr = textureSample(src_tex, samp, in.uv);
    if (post.p4.x > 0.0) {
        // Glass bends red less than blue, more so towards the edge of the lens.
        let d = in.uv - vec2<f32>(0.5);
        let shift = d * dot(d, d) * post.p4.x * 0.05;
        hdr.r = textureSampleLevel(src_tex, samp, in.uv - shift, 0.0).r;
        hdr.b = textureSampleLevel(src_tex, samp, in.uv + shift, 0.0).b;
    }
    var bloom = textureSample(bloom_tex, samp, in.uv).rgb * post.p0.w;
    if (post.p4.w > 0.0) {
        bloom = bloom + lens_flare(in.uv) * post.p4.w;
    }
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

    if (post.p4.y > 0.0 || post.p5.w > 0.5) {
        let moving = in.clip.xy + vec2<f32>(fract(post.p4.z * 7.13) * 431.0, fract(post.p4.z * 3.71) * 719.0);
        let q = fract(sin(vec2<f32>(dot(moving, vec2<f32>(12.9898, 78.233)), dot(moving, vec2<f32>(39.346, 11.135)))) * 43758.5453);
        let noise = q.x + q.y - 1.0;
        // Grain is strongest in the mid tones. The dither hides banding in dark skies.
        col = col + vec3<f32>(noise * (post.p4.y * 0.11 * (1.0 - abs(luma(col) * 2.0 - 1.0) * 0.6) + post.p5.w / 255.0));
        col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    let out_a = clamp(max(alpha, clamp(bloom_energy, 0.0, 1.0)), 0.0, 1.0);
    return vec4<f32>(col * out_a, out_a);
}
