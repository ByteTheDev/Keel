// Offscreen layer compositor. A layer's children are rasterised into a transparent RGBA8
// texture; this pass composites that texture over the frame, optionally sampling the
// backdrop that was painted before it. All sampling uses explicit LOD so the shader is
// safe next to the polygon `discard` (which makes control flow non-uniform).
//
// Blur is separable: `fs_blur_h` runs a horizontal 1-D Gaussian into a layer-sized
// intermediate target, then `fs_main` samples that intermediate with the matching
// vertical 1-D Gaussian: at most 24+24 taps instead of their product. Taps are symmetric
// around the pixel out to +/-3.25 sigma, spaced by `blur_taps`. One tap per sigma is not
// enough: text about a sigma wide falls between the taps and shows up as ghost stripes.
//
// Backdrop-filter layers are drawn with a REPLACE blend target: the framebuffer already
// contains the *unfiltered* backdrop, so adding a filtered copy of it a second time
// (the old `out + backdrop*(1-out.a)` followed by premultiplied blending) double-applied
// translucent page backgrounds. Instead the shader builds the complete final pixel and
// writes it verbatim. The filtered copy shows inside the element's rounded border box (or, for
// merged glass, inside the union of its shapes) and the raw backdrop everywhere else, so the
// layer's own content may reach outside that shape. Opacity and masks fade to the raw backdrop.

struct LayerU {
    viewport: vec4<f32>,       // xy = target size in device px; z = blur sigma (blur pass) or corner-shape - 1 (composite); w = mode/source
    layer_texel: vec4<f32>,    // xy = 1 / layer texture size (also the blur source texel)
    backdrop_texel: vec4<f32>, // xy = 1 / backdrop texture size
    rect: vec4<f32>,           // layer bounds in device px
    params: vec4<f32>,         // opacity, content sigma, backdrop sigma, corner radius
    fx: vec4<f32>,         // grayscale, brightness, has-backdrop, polygon point count
    fx2: vec4<f32>,            // xy = backdrop grayscale / brightness; z = mix-blend-mode code; w = mask flags (bit0=repX, bit1=repY, bit2=luma)
    mask: vec4<f32>,           // mask tile box in layer-local device px (xy = origin, zw = size); zw <= 0 = no mask
    mask_uv: vec4<f32>,        // xy = mask texture origin, zw = extent (atlas slots land inside)
    mask_clip: vec4<f32>,      // mask-clip box in layer-local device px (zw <= 0 = unclipped)
    // Colour matrices for `filter` (cm) and `backdrop-filter` (bcm): rows 0..2 are
    // [m0, m1, m2, offset] for r/g/b on unpremultiplied colour, row 3.x multiplies alpha.
    cm: array<vec4<f32>, 4>,
    bcm: array<vec4<f32>, 4>,
    // Projected layers (3D transforms with perspective): the quad's four corners as
    // homogeneous device coordinates (x·w, y·w, w), in vertex order 0..3. `qw.x > 0`
    // switches the vertex shader to them; uv still spans the layer texture.
    qx: vec4<f32>,
    qy: vec4<f32>,
    qw: vec4<f32>,
    quv: vec4<f32>,            // uv inset of the content inside the padded texture (x0, y0, x1, y1)
    // Backdrop area and `liquid-glass()`. "Box" coordinates are logical px from the element's
    // top-left corner before its transform, so the lens turns and scales with the element.
    shape: vec4<f32>,          // xy = box origin in device px, zw = box size
    radii: vec4<f32>,          // top-left, top-right, bottom-right, bottom-left
    fwd: vec4<f32>,            // box -> device, linear part, column by column
    inv: vec4<f32>,            // device -> box
    lens: vec4<f32>,           // bezel, refraction, dispersion, highlight
    light: vec4<f32>,          // xy = direction to the light, z = merge distance, w = shape count
                               // (-1 = the box itself)
    tint: vec4<f32>,           // straight colour over the refracted backdrop
};

@group(0) @binding(0) var<uniform> u: LayerU;
// Uniform rather than storage: WebGL2 has no SSBOs. vec4 gives the 16-byte
// uniform-array stride WGSL requires. 0..64 are clip polygon points (.xy); from GLASS_AT on,
// each glass shape takes two entries: rect and corner radii, in box coordinates.
const GLASS_AT: i32 = 64;
@group(0) @binding(1) var<uniform> poly: array<vec4<f32>, 128>;
@group(1) @binding(0) var layer_tex: texture_2d<f32>;
@group(1) @binding(1) var backdrop_tex: texture_2d<f32>;
@group(1) @binding(2) var raw_backdrop_tex: texture_2d<f32>;
@group(1) @binding(3) var samp: sampler;
@group(1) @binding(4) var mask_tex: texture_2d<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VOut {
    let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
    var o: VOut;
    if (u.qw.x > 0.0) {
        // Perspective-correct: hand the rasterizer the homogeneous w, so uv interpolates
        // in the plane of the box rather than across the screen.
        let x = u.qx[vi];
        let y = u.qy[vi];
        let w = u.qw[vi];
        o.pos = vec4<f32>(x / u.viewport.x * 2.0 - w, w - y / u.viewport.y * 2.0, 0.0, w);
        o.uv = mix(u.quv.xy, u.quv.zw, corner);
        return o;
    }
    let p = u.rect.xy + corner * u.rect.zw;
    o.pos = vec4<f32>(p.x / u.viewport.x * 2.0 - 1.0, 1.0 - p.y / u.viewport.y * 2.0, 0.0, 1.0);
    o.uv = corner;
    return o;
}

// Full-screen blit vertex: three vertices cover the viewport with exact 1:1 UVs.
@vertex
fn vs_blit(@builtin(vertex_index) vi: u32) -> VOut {
    let p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0))[vi];
    var o: VOut;
    o.pos = vec4<f32>(p, 0.0, 1.0);
    o.uv = vec2<f32>((p.x + 1.0) * 0.5, 1.0 - (p.y + 1.0) * 0.5);
    return o;
}

@fragment
fn fs_blit(v: VOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(layer_tex, samp, v.uv, 0.0);
}

// Pairs of adjacent texels on each side of the pixel. Each bilinear tap combines two
// neighboring texels at their Gaussian-weighted midpoint (zero skipped texels, exact
// discrete Gaussian up to +/-24 texels for sigma <= 7; wider sigmas downsample first).
fn blur_taps(sigma: f32) -> i32 {
    return clamp(i32(ceil(3.25 * sigma * 0.5)), 1, 12);
}

// Horizontal/vertical Gaussian blur or 4-tap 2x downsample. `viewport.z` = sigma in source texels;
// `viewport.w` selects the mode:
//   0 = horizontal blur of layer_tex
//   1 = horizontal blur of backdrop_tex
//   2 = vertical blur of layer_tex
//   3 = 4-tap 2x downsample of layer_tex (`backdrop_texel.xy` = source texel size)
//   4 = 4-tap 2x downsample of backdrop_tex (`backdrop_texel.xy` = source texel size)
// Explicit LOD keeps the discard-safe contract.
@fragment
fn fs_blur_h(v: VOut) -> @location(0) vec4<f32> {
    let mode = i32(u.viewport.w + 0.5);
    if (mode == 3 || mode == 4) {
        let d = u.backdrop_texel.xy * 0.5;
        var sum = vec4<f32>(0.0);
        if (mode == 4) {
            sum = sum + textureSampleLevel(backdrop_tex, samp, v.uv + vec2<f32>(-d.x, -d.y), 0.0);
            sum = sum + textureSampleLevel(backdrop_tex, samp, v.uv + vec2<f32>( d.x, -d.y), 0.0);
            sum = sum + textureSampleLevel(backdrop_tex, samp, v.uv + vec2<f32>(-d.x,  d.y), 0.0);
            sum = sum + textureSampleLevel(backdrop_tex, samp, v.uv + vec2<f32>( d.x,  d.y), 0.0);
        } else {
            sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(-d.x, -d.y), 0.0);
            sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>( d.x, -d.y), 0.0);
            sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(-d.x,  d.y), 0.0);
            sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>( d.x,  d.y), 0.0);
        }
        return sum * 0.25;
    }
    // 5 and 6 are the halves of a Dual-Kawase pyramid; `viewport.z` scales the tap offsets.
    if (mode == 5) {
        let o = u.backdrop_texel.xy * 0.5 * u.viewport.z;
        var sum = textureSampleLevel(layer_tex, samp, v.uv, 0.0) * 4.0;
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv - o, 0.0);
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + o, 0.0);
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(o.x, -o.y), 0.0);
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(-o.x, o.y), 0.0);
        return sum * 0.125;
    }
    if (mode == 6) {
        let o = u.backdrop_texel.xy * 0.5 * u.viewport.z;
        var sum = textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(-o.x * 2.0, 0.0), 0.0);
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(o.x * 2.0, 0.0), 0.0);
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(0.0, -o.y * 2.0), 0.0);
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(0.0, o.y * 2.0), 0.0);
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(-o.x, o.y), 0.0) * 2.0;
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + o, 0.0) * 2.0;
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv + vec2<f32>(o.x, -o.y), 0.0) * 2.0;
        sum = sum + textureSampleLevel(layer_tex, samp, v.uv - o, 0.0) * 2.0;
        return sum / 12.0;
    }
    let sigma = u.viewport.z;
    if (mode == 2) {
        return blur_v(layer_tex, v.uv, u.layer_texel.xy, sigma);
    }
    if (sigma <= 0.05) {
        if (mode == 1) {
            return textureSampleLevel(backdrop_tex, samp, v.uv, 0.0);
        }
        return textureSampleLevel(layer_tex, samp, v.uv, 0.0);
    }
    let n = blur_taps(sigma);
    let inv2s2 = 0.5 / (sigma * sigma);
    var sum = select(
        textureSampleLevel(layer_tex, samp, v.uv, 0.0),
        textureSampleLevel(backdrop_tex, samp, v.uv, 0.0),
        mode == 1,
    );
    var wsum = 1.0;
    for (var i = 0; i < n; i = i + 1) {
        let t0 = f32(i * 2 + 1);
        let t1 = t0 + 1.0;
        let w0 = exp(-t0 * t0 * inv2s2);
        let w1 = exp(-t1 * t1 * inv2s2);
        let w = w0 + w1;
        let o = (t0 * w0 + t1 * w1) / max(w, 1e-8);
        let d = vec2<f32>(o * u.layer_texel.x, 0.0);
        if (mode == 1) {
            sum = sum + (textureSampleLevel(backdrop_tex, samp, v.uv + d, 0.0) + textureSampleLevel(backdrop_tex, samp, v.uv - d, 0.0)) * w;
        } else {
            sum = sum + (textureSampleLevel(layer_tex, samp, v.uv + d, 0.0) + textureSampleLevel(layer_tex, samp, v.uv - d, 0.0)) * w;
        }
        wsum = wsum + 2.0 * w;
    }
    return sum / wsum;
}

// Vertical half of the separable Gaussian, applied to the horizontal intermediate.
// With sigma ~ 0 this is a plain LOD-0 sample (the no-blur fast path).
fn blur_v(tex: texture_2d<f32>, uv: vec2<f32>, texel: vec2<f32>, sigma: f32) -> vec4<f32> {
    if (sigma <= 0.05) {
        return textureSampleLevel(tex, samp, uv, 0.0);
    }
    let n = blur_taps(sigma);
    let inv2s2 = 0.5 / (sigma * sigma);
    var sum = textureSampleLevel(tex, samp, uv, 0.0);
    var wsum = 1.0;
    for (var i = 0; i < n; i = i + 1) {
        let t0 = f32(i * 2 + 1);
        let t1 = t0 + 1.0;
        let w0 = exp(-t0 * t0 * inv2s2);
        let w1 = exp(-t1 * t1 * inv2s2);
        let w = w0 + w1;
        let o = (t0 * w0 + t1 * w1) / max(w, 1e-8);
        let d = vec2<f32>(0.0, o * texel.y);
        sum = sum + (textureSampleLevel(tex, samp, uv + d, 0.0) + textureSampleLevel(tex, samp, uv - d, 0.0)) * w;
        wsum = wsum + 2.0 * w;
    }
    return sum / wsum;
}

fn point_in_poly(p: vec2<f32>, n: u32) -> bool {
    if (n < 3u) { return true; }
    var inside = false;
    var j = n - 1u;
    for (var i = 0u; i < n; i = i + 1u) {
        let a = poly[i].xy;
        let b = poly[j].xy;
        if (((a.y > p.y) != (b.y > p.y)) && (p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x)) {
            inside = !inside;
        }
        j = i;
    }
    return inside;
}

// Pointwise filter functions (brightness, contrast, saturate, grayscale, sepia, invert,
// hue-rotate, opacity) folded into one colour matrix on the CPU. Offsets (contrast, invert)
// only make sense on straight colour, so unpremultiply, transform, clamp and premultiply.
fn color_matrix(c: vec4<f32>, m: array<vec4<f32>, 4>) -> vec4<f32> {
    if (c.a <= 0.0) {
        return vec4<f32>(0.0);
    }
    let s = vec4<f32>(c.rgb / c.a, 1.0);
    let rgb = clamp(vec3<f32>(dot(m[0], s), dot(m[1], s), dot(m[2], s)), vec3<f32>(0.0), vec3<f32>(1.0));
    let a = clamp(c.a * m[3].x, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}

@fragment
fn fs_main(v: VOut) -> @location(0) vec4<f32> {
    let n = u32(u.fx.w + 0.5);
    // Polygon is stored in device px relative to the layer rect.
    if (!point_in_poly(v.uv * u.rect.zw, n)) { discard; }

    // Layer content: horizontally blurred intermediate (or the raw layer when sigma~0)
    // sampled vertically. The pass already carries the content's pointwise filters.
    var out = color_matrix(blur_v(layer_tex, v.uv, u.layer_texel.xy, u.params.y), u.cm);

    // `mix-blend-mode`: blend with the raw backdrop snapshot and write the result (REPLACE).
    if (u.fx2.z > 0.5) {
        let dst = textureSampleLevel(raw_backdrop_tex, samp, v.pos.xy / u.viewport.xy, 0.0);
        let src = out * u.params.x * coverage(v) * mask_alpha(v);
        return blend_pixels(src, dst, u32(u.fx2.z + 0.5));
    }

    // Seeded-backdrop ancestor layer: `out` already carries the backdrop with nested glass
    // children composited over it, so cross-fade smoothly between raw and `out`.
    if (u.fx.z > 1.5) {
        let raw = textureSampleLevel(raw_backdrop_tex, samp, v.pos.xy / u.viewport.xy, 0.0);
        return mix(raw, out, u.params.x * mask_alpha(v));
    }

    if (u.fx.z > 0.5) {
        let raw = textureSampleLevel(raw_backdrop_tex, samp, v.pos.xy / u.viewport.xy, 0.0);
        let p = box_point(v.pos.xy);
        let d = shape_distance(p);
        // One device pixel of antialiasing, whatever the element's scale.
        let cov = clamp(0.5 - d * sqrt(abs(u.fwd.x * u.fwd.w - u.fwd.y * u.fwd.z)), 0.0, 1.0);
        var behind = raw;
        if (cov > 0.0) {
            behind = mix(raw, filtered_backdrop(v.pos.xy, p, d), cov);
        }
        out = out + behind * (1.0 - out.a);
        return mix(raw, out, u.params.x * mask_alpha(v));
    }

    // Rounded corners: symmetric SDF in device space.
    let cov = coverage(v);
    return out * u.params.x * cov * mask_alpha(v);
}

// ---------------------------------------------------------------------------------------
// Backdrop shape and liquid glass
// ---------------------------------------------------------------------------------------

fn box_point(pos: vec2<f32>) -> vec2<f32> {
    let q = pos - u.shape.xy;
    return vec2<f32>(u.inv.x * q.x + u.inv.z * q.y, u.inv.y * q.x + u.inv.w * q.y);
}

// The radius of the corner in `c`'s quadrant (tl, tr, br, bl), at most half the short side.
fn corner_radius(c: vec2<f32>, half: vec2<f32>, radii: vec4<f32>) -> f32 {
    let side = select(vec2<f32>(radii.x, radii.w), vec2<f32>(radii.y, radii.z), c.x > 0.0);
    return min(select(side.x, side.y, c.y > 0.0), min(half.x, half.y));
}

// Signed distance to a rounded box, negative inside. Radii: tl, tr, br, bl.
fn rounded_box(p: vec2<f32>, rect: vec4<f32>, radii: vec4<f32>, k: f32) -> f32 {
    let half = rect.zw * 0.5;
    let c = p - rect.xy - half;
    let r = corner_radius(c, half, radii);
    return corner_distance(abs(c) - half + vec2<f32>(r), r, k);
}

fn shape_distance(p: vec2<f32>) -> f32 {
    let n = i32(u.light.w);
    if (n < 0) {
        return rounded_box(p, vec4<f32>(0.0, 0.0, u.shape.zw), u.radii, 1.0 + u.viewport.z);
    }
    var d = 1e6;
    var nearest = 0;
    for (var i = 0; i < n; i = i + 1) {
        let e = rounded_box(p, poly[GLASS_AT + i * 2], poly[GLASS_AT + i * 2 + 1], 1.0);
        if (e < d) { d = e; nearest = i; }
    }
    // Surfaces pull towards each other like a quadratic smooth minimum, scaled so that two
    // facing edges meet when their gap is the merge distance. The pull only fades where the edges
    // face nearly the same way: overlapping or stacked shapes must not swell.
    let k = u.light.z * 2.0;
    if (k <= 0.0) { return d; }
    let facing = box_normal(p, nearest);
    var pull = 0.0;
    for (var i = 0; i < n; i = i + 1) {
        if (i == nearest) { continue; }
        let e = rounded_box(p, poly[GLASS_AT + i * 2], poly[GLASS_AT + i * 2 + 1], 1.0);
        let h = max(k - (e - d), 0.0) / k;
        if (h > 0.0) {
            let same = 0.5 + 0.5 * dot(facing, box_normal(p, i));
            pull = max(pull, h * h * (1.0 - same * same * same * same));
        }
    }
    return d - pull * k * 0.25;
}

// Outward normal of glass shape `i` at `p`.
fn box_normal(p: vec2<f32>, i: i32) -> vec2<f32> {
    let rect = poly[GLASS_AT + i * 2];
    let radii = poly[GLASS_AT + i * 2 + 1];
    let half = rect.zw * 0.5;
    let c = p - rect.xy - half;
    let q = abs(c) - half + vec2<f32>(corner_radius(c, half, radii));
    let s = vec2<f32>(select(-1.0, 1.0, c.x >= 0.0), select(-1.0, 1.0, c.y >= 0.0));
    if (q.x > 0.0 && q.y > 0.0) { return normalize(q) * s; }
    if (q.x > q.y) { return vec2<f32>(s.x, 0.0); }
    return vec2<f32>(0.0, s.y);
}

fn blurred_backdrop(pos: vec2<f32>) -> vec4<f32> {
    return blur_v(backdrop_tex, pos / u.viewport.xy, u.backdrop_texel.xy, u.params.z);
}

// The backdrop as it shows through the element at device position `pos` (box point `p`, `d`
// from the edge). Without a lens this is the blurred, colour-filtered pixel straight behind.
fn filtered_backdrop(pos: vec2<f32>, p: vec2<f32>, d: f32) -> vec4<f32> {
    let lit = u.lens.w > 0.0;
    var c: vec4<f32>;
    var normal = vec2<f32>(0.0);
    var t = 0.0;
    if (u.lens.x > 0.0) {
        // 1 at the edge, 0 where the bezel ends.
        t = clamp(1.0 + d / u.lens.x, 0.0, 1.0);
    }
    if (t > 0.0 || (lit && d > -2.0)) {
        // Outward normal. The wide step rounds off the creases where two edges are equally
        // near; there the result is shorter than 1, which also weakens the bend.
        let e = max(1.0, u.lens.x * 0.15);
        normal = vec2<f32>(
            shape_distance(p + vec2<f32>(e, 0.0)) - shape_distance(p - vec2<f32>(e, 0.0)),
            shape_distance(p + vec2<f32>(0.0, e)) - shape_distance(p - vec2<f32>(0.0, e))) / (2.0 * e);
    }
    // A quarter-circle bevel: flat where it meets the pane, vertical at the edge.
    let bend = 1.0 - sqrt(max(1.0 - t * t, 0.0));
    let shift = -normal * bend * u.lens.y;
    let offset = vec2<f32>(u.fwd.x * shift.x + u.fwd.z * shift.y, u.fwd.y * shift.x + u.fwd.w * shift.y);
    c = blurred_backdrop(pos + offset);
    if (u.lens.z > 0.0 && dot(offset, offset) > 0.01) {
        c.r = blurred_backdrop(pos + offset * (1.0 - u.lens.z)).r;
        c.b = blurred_backdrop(pos + offset * (1.0 + u.lens.z)).b;
        // Over a translucent window the channels come from pixels of different alpha.
        c = vec4<f32>(min(c.rgb, vec3<f32>(c.a)), c.a);
    }
    c = color_matrix(c, u.bcm);
    c = vec4<f32>(u.tint.rgb * u.tint.a, u.tint.a) + c * (1.0 - u.tint.a);
    if (lit) {
        // A thin bright rim facing the light, a dimmer one where it leaves on the far side,
        // and a soft glow across the bezel.
        let facing = dot(normal, u.light.xy);
        let near = pow(max(facing, 0.0), 2.0);
        let far = pow(max(-facing, 0.0), 2.0);
        let rim = clamp(1.0 + d / 1.5, 0.0, 1.0);
        let shine = clamp(u.lens.w * (rim * (0.15 + 0.85 * near + 0.45 * far) + t * t * t * (0.22 * near + 0.1 * far)), 0.0, 1.0);
        c = vec4<f32>(shine) + c * (1.0 - shine);
    }
    return c;
}

// Alpha/luminance mask (`mask-image` + `mask-size`/`mask-position`/`mask-repeat`/`mask-mode`/`mask-clip`):
// the mask tile and clip boxes are in layer-local device px. Outside `mask_clip` or a non-repeating
// tile, alpha is 0; inside, the mask's alpha (or Rec. 709 luminance on premultiplied RGBA) multiplies
// the premultiplied layer colour. `u.mask.zw <= 0` skips sampling entirely.
fn mask_alpha(v: VOut) -> f32 {
    if (u.mask.z <= 0.0 || u.mask.w <= 0.0) {
        return 1.0;
    }
    let p = v.pos.xy - u.rect.xy;
    if (u.mask_clip.z > 0.0 && u.mask_clip.w > 0.0) {
        if (p.x < u.mask_clip.x || p.y < u.mask_clip.y || p.x > u.mask_clip.x + u.mask_clip.z || p.y > u.mask_clip.y + u.mask_clip.w) {
            return 0.0;
        }
    }
    var local = (p - u.mask.xy) / u.mask.zw;
    let flags = u32(u.fx2.w + 0.5);
    let rep_x = (flags & 1u) != 0u;
    let rep_y = (flags & 2u) != 0u;
    let luma = (flags & 4u) != 0u;
    if (rep_x) {
        local.x = fract(local.x);
    } else if (local.x < 0.0 || local.x > 1.0) {
        return 0.0;
    }
    if (rep_y) {
        local.y = fract(local.y);
    } else if (local.y < 0.0 || local.y > 1.0) {
        return 0.0;
    }
    let s = textureSampleLevel(mask_tex, samp, u.mask_uv.xy + local * u.mask_uv.zw, 0.0);
    if (luma) {
        // Uploaded mask textures are premultiplied, so rgb already carries `* a`.
        return clamp(dot(s.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
    }
    return s.a;
}

fn coverage(v: VOut) -> f32 {
    let half = u.rect.zw * 0.5;
    let center = u.rect.xy + half;
    let r = min(u.params.w, min(half.x, half.y));
    let q = abs(v.pos.xy - center) - half + vec2<f32>(r);
    let d = min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - r;
    return clamp(0.5 - d, 0.0, 1.0);
}

// ---------------------------------------------------------------------------------------
// mix-blend-mode (Compositing and Blending Level 1). Codes follow `BlendMode`:
// 1 multiply, 2 screen, 3 overlay, 4 darken, 5 lighten, 6 color-dodge, 7 color-burn,
// 8 hard-light, 9 soft-light, 10 difference, 11 exclusion, 12 hue, 13 saturation,
// 14 color, 15 luminosity, 16 plus-lighter. Inputs and output are premultiplied.
// ---------------------------------------------------------------------------------------

fn hard_light(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    let lo = cb * 2.0 * cs;
    let hi = cb + (2.0 * cs - 1.0) - cb * (2.0 * cs - 1.0);
    return select(hi, lo, cs <= vec3<f32>(0.5));
}

fn dodge1(b: f32, s: f32) -> f32 {
    if (b <= 0.0) { return 0.0; }
    if (s >= 1.0) { return 1.0; }
    return min(1.0, b / (1.0 - s));
}

fn burn1(b: f32, s: f32) -> f32 {
    if (b >= 1.0) { return 1.0; }
    if (s <= 0.0) { return 0.0; }
    return 1.0 - min(1.0, (1.0 - b) / s);
}

fn soft1(b: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    var d: f32;
    if (b <= 0.25) {
        d = ((16.0 * b - 12.0) * b + 4.0) * b;
    } else {
        d = sqrt(b);
    }
    return b + (2.0 * s - 1.0) * (d - b);
}

fn lum(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.3, 0.59, 0.11));
}

fn clip_color(c: vec3<f32>) -> vec3<f32> {
    let l = lum(c);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    var o = c;
    if (n < 0.0) {
        o = l + (o - l) * l / max(l - n, 1e-6);
    }
    if (x > 1.0) {
        o = l + (o - l) * (1.0 - l) / max(x - l, 1e-6);
    }
    return o;
}

fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    return clip_color(c + (l - lum(c)));
}

fn sat(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    if (mx <= mn) {
        return vec3<f32>(0.0);
    }
    return (c - mn) * s / (mx - mn);
}

fn blend_pixels(s: vec4<f32>, d: vec4<f32>, mode: u32) -> vec4<f32> {
    if (mode == 16u) {
        return min(s + d, vec4<f32>(1.0));
    }
    let sa = s.a;
    let da = d.a;
    let cs = select(vec3<f32>(0.0), s.rgb / max(sa, 1e-6), sa > 0.0);
    let cb = select(vec3<f32>(0.0), d.rgb / max(da, 1e-6), da > 0.0);
    var b = cs;
    switch mode {
        case 1u: { b = cb * cs; }
        case 2u: { b = cb + cs - cb * cs; }
        case 3u: { b = hard_light(cs, cb); }
        case 4u: { b = min(cb, cs); }
        case 5u: { b = max(cb, cs); }
        case 6u: { b = vec3<f32>(dodge1(cb.r, cs.r), dodge1(cb.g, cs.g), dodge1(cb.b, cs.b)); }
        case 7u: { b = vec3<f32>(burn1(cb.r, cs.r), burn1(cb.g, cs.g), burn1(cb.b, cs.b)); }
        case 8u: { b = hard_light(cb, cs); }
        case 9u: { b = vec3<f32>(soft1(cb.r, cs.r), soft1(cb.g, cs.g), soft1(cb.b, cs.b)); }
        case 10u: { b = abs(cb - cs); }
        case 11u: { b = cb + cs - 2.0 * cb * cs; }
        case 12u: { b = set_lum(set_sat(cs, sat(cb)), lum(cb)); }
        case 13u: { b = set_lum(set_sat(cb, sat(cs)), lum(cb)); }
        case 14u: { b = set_lum(cs, lum(cb)); }
        case 15u: { b = set_lum(cb, lum(cs)); }
        default: {}
    }
    let rgb = s.rgb * (1.0 - da) + d.rgb * (1.0 - sa) + sa * da * clamp(b, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(rgb, sa + da * (1.0 - sa));
}
