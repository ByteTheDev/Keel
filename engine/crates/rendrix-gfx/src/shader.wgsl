// One pipeline draws everything: rounded rects with borders and gradients, blurred shadows,
// glyphs from the atlas and images. Instances live in a storage buffer; the vertex stage expands a
// quad per instance and the fragment stage evaluates signed-distance shapes in the instance's local
// (pre-transform) space, so rotated/scaled boxes stay crisp.

struct Globals { viewport: vec2<f32>, pad: vec2<f32> };

struct Inst {
    rect: vec4<f32>,
    xf0: vec4<f32>,    // a b c d
    xf1: vec4<f32>,    // e f kind gradient_kind
    c0: vec4<f32>,
    c1: vec4<f32>,
    c2: vec4<f32>,
    c3: vec4<f32>,
    stops: vec4<f32>,
    radii: vec4<f32>,
    border: vec4<f32>,
    bcolor: vec4<f32>,
    bcolors: array<vec4<f32>, 4>, // per-side border colours [T,R,B,L], premultiplied
    bstyle: vec4<f32>,            // per-side style codes: 0 solid, 1 dashed, 2 dotted, 3 double
    clip: vec4<f32>,
    uv: vec4<f32>,
    extra: vec4<f32>,  // angle, nstops, clip_radius, pad
    clip_info: vec4<f32>, // clip_kind (0 rect / 1 ellipse), grayscale, brightness, gradient flags
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage, read> insts: array<Inst>;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) idx: u32,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    let inst = insts[ii];
    let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
    let pad = inst.extra.w + 1.5;
    let lo = inst.rect.xy - vec2<f32>(pad);
    let hi = inst.rect.xy + inst.rect.zw + vec2<f32>(pad);
    let local = mix(lo, hi, corner);
    let screen = vec2<f32>(
        inst.xf0.x * local.x + inst.xf0.z * local.y + inst.xf1.x,
        inst.xf0.y * local.x + inst.xf0.w * local.y + inst.xf1.y,
    );
    var o: VOut;
    o.pos = vec4<f32>(screen.x / g.viewport.x * 2.0 - 1.0, 1.0 - screen.y / g.viewport.y * 2.0, 0.0, 1.0);
    o.local = local;
    o.idx = ii;
    return o;
}

fn sd_rrect(p: vec2<f32>, half: vec2<f32>, r: vec4<f32>, k: f32) -> f32 {
    var rr: f32;
    if (p.x < 0.0) {
        if (p.y < 0.0) { rr = r.x; } else { rr = r.w; }
    } else {
        if (p.y < 0.0) { rr = r.y; } else { rr = r.z; }
    }
    let q = abs(p) - half + vec2<f32>(rr);
    return corner_distance(q, rr, k);
}

// The corner shape packed above the clip kind by `pack_corner_shape`; 0 means round.
fn corner_shape(inst: Inst) -> f32 {
    let code = floor(inst.clip_info.x * 0.5);
    if (code < 0.5) { return 1.0; }
    if (code < 511.5) { return -100.0; }
    if (code > 3584.5) { return 100.0; }
    return code / 256.0 - 8.0;
}

// Gaussian error function (Abramowitz & Stegun 7.1.27, error below 5e-4).
fn erf(x: f32) -> f32 {
    let a = abs(x);
    let t = 1.0 + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
    let t2 = t * t;
    return sign(x) * (1.0 - 1.0 / (t2 * t2));
}

fn coverage(d: f32, aa: f32) -> f32 {
    return clamp(0.5 - d / aa, 0.0, 1.0);
}

fn premul(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c.rgb * c.a, c.a);
}

fn gradient(inst: Inst, p: vec2<f32>) -> vec4<f32> {
    let size = inst.rect.zw;
    // clip_info.w flags: 1 = transparent before the first stop, 2 = transparent after the
    // last stop (multi-instance chunks of a gradient with > 4 stops), 4 = repeating
    // (bcolors[2].xy = first stop, period), 8 = explicit geometry in bcolors[3]
    // (radial: centre.xy + radii.zw; conic: centre.xy).
    let flags = u32(inst.clip_info.w + 0.5);
    var center = inst.rect.xy + size * 0.5;
    if ((flags & 8u) != 0u) {
        center = inst.bcolors[3].xy;
    }
    var t: f32;
    if (inst.xf1.w < 1.5) {
        let a = inst.extra.x;
        let dir = vec2<f32>(sin(a), -cos(a));
        let len = max(abs(size.x * dir.x) + abs(size.y * dir.y), 1e-4);
        t = dot(p - center, dir) / len + 0.5;
    } else if (inst.xf1.w < 2.5) {
        var r = max(size * 0.5, vec2<f32>(1e-4)) * 1.41421356;
        if ((flags & 8u) != 0u) {
            r = max(inst.bcolors[3].zw, vec2<f32>(1e-4));
        }
        t = length((p - center) / r);
    } else {
        let d = p - center;
        t = fract((atan2(d.x, -d.y) - inst.extra.x) / 6.28318531);
    }
    if ((flags & 4u) != 0u) {
        let first = inst.bcolors[2].x;
        let period = max(inst.bcolors[2].y, 1e-5);
        let k = t - first;
        t = first + k - floor(k / period) * period;
    }
    let n = inst.extra.y;
    let c0 = premul(inst.c0);
    let c1 = premul(inst.c1);
    let c2 = premul(inst.c2);
    let c3 = premul(inst.c3);
    let s = inst.stops;
    if ((flags & 1u) != 0u && t < s.x) {
        return vec4<f32>(0.0);
    }
    var last = s.x;
    if (n > 3.5) { last = s.w; } else if (n > 2.5) { last = s.z; } else if (n > 1.5) { last = s.y; }
    if ((flags & 2u) != 0u && t > last) {
        return vec4<f32>(0.0);
    }
    var col = c0;
    if (t <= s.x) {
        col = c0;
    } else if (n > 1.5 && t <= s.y) {
        col = mix(c0, c1, (t - s.x) / max(s.y - s.x, 1e-5));
    } else if (n > 2.5 && t <= s.z) {
        col = mix(c1, c2, (t - s.y) / max(s.z - s.y, 1e-5));
    } else if (n > 3.5 && t <= s.w) {
        col = mix(c2, c3, (t - s.z) / max(s.w - s.z, 1e-5));
    } else {
        if (n < 1.5) { col = c0; } else if (n < 2.5) { col = c1; } else if (n < 3.5) { col = c2; } else { col = c3; }
    }
    return col;
}

@fragment
fn fs_main(v: VOut) -> @location(0) vec4<f32> {
    let inst = insts[v.idx];
    let kind = u32(inst.xf1.z + 0.5);
    let p = v.local;

    // Derivatives and texture sampling must happen in uniform control flow.
    let dl = fwidth(p);
    let aa = max(max(dl.x, dl.y), 1e-4);
    let uvp = inst.uv.xy + inst.uv.zw * ((p - inst.rect.xy) / max(inst.rect.zw, vec2<f32>(1e-4)));
    let texel = textureSample(tex, samp, uvp);

    // Clip (screen space, device pixels): rounded rect, or the ellipse inscribed in
    // the clip rect for `clip-path: circle()` / `ellipse()`.
    var clip_cov = 1.0;
    if (inst.clip_info.x - 2.0 * floor(inst.clip_info.x * 0.5) > 0.5) {
        let ec = inst.clip.xy + inst.clip.zw * 0.5;
        let er = max(inst.clip.zw * 0.5, vec2<f32>(1e-4));
        let q = (v.pos.xy - ec) / er;
        let lq = length(q);
        // Gradient-normalized ellipse SDF: uniform 1px AA around eccentric ellipses.
        let grad = max(length(q / er), 1e-4);
        let ed = lq * (lq - 1.0) / grad;
        clip_cov = clamp(0.5 - ed, 0.0, 1.0);
    } else {
        let ch = inst.clip.zw * 0.5;
        let cd = sd_rrect(v.pos.xy - (inst.clip.xy + ch), ch, vec4<f32>(inst.extra.z), 1.0);
        clip_cov = clamp(0.5 - cd, 0.0, 1.0);
    }

    let center = inst.rect.xy + inst.rect.zw * 0.5;
    let half = inst.rect.zw * 0.5;
    let k = corner_shape(inst);
    var out = vec4<f32>(0.0);

    if (kind == 0u) {
        // Rounded rect: fill (solid or gradient) plus optional border.
        let d_outer = sd_rrect(p - center, half, inst.radii, k);
        let cov_outer = coverage(d_outer, aa);
        var fill = premul(inst.c0);
        if (inst.xf1.w > 0.5) { fill = gradient(inst, p); }
        let bw = inst.border; // top right bottom left
        if (max(max(bw.x, bw.y), max(bw.z, bw.w)) > 0.0) {
            let ihalf = max(half - vec2<f32>((bw.y + bw.w) * 0.5, (bw.x + bw.z) * 0.5), vec2<f32>(0.0));
            let ioff = vec2<f32>((bw.w - bw.y) * 0.5, (bw.x - bw.z) * 0.5);
            let shrink = vec4<f32>(
                (bw.x + bw.w) * 0.5, (bw.x + bw.y) * 0.5, (bw.z + bw.y) * 0.5, (bw.z + bw.w) * 0.5);
            let d_inner = sd_rrect(p - center - ioff, ihalf, max(inst.radii - shrink, vec4<f32>(0.0)), k);
            let cov_inner = coverage(d_inner, aa);
            let d = p - center;
            // Distance past each side's inner edge. At a corner two weights are
            // positive, so their ratio blends the two side colours smoothly.
            let wgt = vec4<f32>(
                max(0.0, -ihalf.y + ioff.y - d.y),
                max(0.0, d.x - ioff.x - ihalf.x),
                max(0.0, d.y - ioff.y - ihalf.y),
                max(0.0, -ihalf.x + ioff.x - d.x)
            );
            let wsum = dot(wgt, vec4<f32>(1.0));
            var bcol = inst.bcolor;
            var bsty = inst.bstyle.x;
            var bwid = bw.x;
            var tang = p.x;
            if (wsum > 0.0) {
                bcol = (inst.bcolors[0] * wgt.x + inst.bcolors[1] * wgt.y + inst.bcolors[2] * wgt.z + inst.bcolors[3] * wgt.w) / wsum;
            }
            if (wgt.y > wgt.x && wgt.y > wgt.z && wgt.y > wgt.w) {
                bsty = inst.bstyle.y; bwid = bw.y; tang = p.y;
            } else if (wgt.z > wgt.x && wgt.z > wgt.y && wgt.z > wgt.w) {
                bsty = inst.bstyle.z; bwid = bw.z;
            } else if (wgt.w > wgt.x && wgt.w > wgt.y && wgt.w > wgt.z) {
                bsty = inst.bstyle.w; bwid = bw.w; tang = p.y;
            }
            var dash = 1.0;
            if (bsty > 0.5 && bsty < 1.5) {
                // Dashed: three widths of colour, three widths of gap.
                let period = max(bwid * 6.0, 1e-3);
                let phase = fract(tang / period);
                let e = clamp(aa / period, 0.0, 0.2);
                dash = smoothstep(0.0, e, phase) * (1.0 - smoothstep(0.5 - e, 0.5, phase));
            } else if (bsty > 1.5 && bsty < 2.5) {
                // Dotted: roughly one-width round dots on a short period.
                let period = max(bwid * 2.4, 1e-3);
                let phase = fract(tang / period);
                let e = clamp(aa / period, 0.0, 0.2);
                dash = 1.0 - smoothstep(0.2 - e, 0.2 + e, abs(phase - 0.5));
            } else if (bsty > 2.5) {
                // Double: two 1/3-width outer and inner lines separated by a 1/3-width gap.
                let dist_in = max(0.0, d_inner);
                let frac = clamp(dist_in / max(bwid, 1e-3), 0.0, 1.0);
                let e = clamp(aa / max(bwid, 1e-3), 0.0, 0.15);
                let inner_line = 1.0 - smoothstep(0.333 - e, 0.333 + e, frac);
                let outer_line = smoothstep(0.667 - e, 0.667 + e, frac);
                dash = clamp(inner_line + outer_line, 0.0, 1.0);
            }
            let border_cov = (1.0 - cov_inner) * dash;
            // Source-over composite border over fill so semi-transparent borders blend
            // over the element's background instead of punching a hole through it.
            let border_src = bcol * border_cov;
            out = (border_src + fill * (1.0 - border_src.a)) * cov_outer;
        } else {
            out = fill * cov_outer;
        }
    } else if (kind == 1u) {
        // Outer box shadow: soft falloff around the (offset, spread) rounded rect.
        let d = sd_rrect(p - center, half, inst.radii, k);
        // The blur radius is two standard deviations of the Gaussian.
        let sigma = max(inst.extra.x * 0.5, aa * 0.5);
        var t = clamp(0.5 - 0.5 * erf(d / (sigma * 1.41421356)), 0.0, 1.0);
        // Nothing under the box that casts it, or it would darken a translucent one.
        if (inst.border.z > 0.0 && inst.border.w > 0.0) {
            let hh = inst.border.zw * 0.5;
            t = t * (1.0 - coverage(sd_rrect(p - inst.border.xy - hh, hh, inst.bcolor, k), aa));
        }
        out = premul(inst.c0) * t;
    } else if (kind == 2u) {
        // Inset shadow: darkness inside the box, outside the offset "hole".
        let d_box = sd_rrect(p - center, half, inst.radii, k);
        let hc = inst.border.xy + inst.border.zw * 0.5;
        let d_hole = sd_rrect(p - hc, inst.border.zw * 0.5, inst.bcolor, k);
        let sigma = max(inst.extra.x * 0.5, aa * 0.5);
        let t = clamp(0.5 + 0.5 * erf(d_hole / (sigma * 1.41421356)), 0.0, 1.0);
        out = premul(inst.c0) * t * coverage(d_box, aa);
    } else if (kind == 3u) {
        // Mask glyph: atlas holds premultiplied white; tint with the text color.
        let inside = f32(all(p >= inst.rect.xy) && all(p <= inst.rect.xy + inst.rect.zw));
        out = premul(inst.c0) * texel.a * inside;
    } else {
        // Image or colour glyph: premultiplied texel, rounded-rect masked, modulated by opacity.
        let d = sd_rrect(p - center, half, inst.radii, k);
        out = vec4<f32>(texel.rgb, max(texel.a, inst.extra.y)) * inst.c0.a * coverage(d, aa);
    }
    // Pointwise `filter` factors (exact for brightness/grayscale; blur is expanded into
    // offset instances on the CPU side). Applied in premultiplied space: clamp rgb <= alpha.
    {
        let g = clamp(inst.clip_info.y, 0.0, 1.0);
        let b = inst.clip_info.z;
        let l = dot(out.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        out = vec4<f32>(min(mix(out.rgb, vec3<f32>(l), g) * b, vec3<f32>(out.a)), out.a);
    }
    return out * clip_cov;
}
