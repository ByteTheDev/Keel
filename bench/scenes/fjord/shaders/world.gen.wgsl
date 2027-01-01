var<private> shaderIterationBudget: u32; // shader host block: the frame uniform every shader reads as `frame.`.
struct Frame {
  resolution: vec2f,
  time: f32,
  dpr: f32,
  pointer: vec2f,
  seed: f32,
  pad0: f32,
}
@group(0) @binding(0) var<uniform> frame: Frame;
// shader prelude: helpers every shader may call. Integer hashing only (pcg3d), so the GPU and
// the CPU reference agree bit for bit on the noise lattice.

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;

// Jarzynski & Olano, "Hash Functions for GPU Rendering" (2020).
fn pcg3d(v0: vec3u) -> vec3u {
  var v = v0 * 1664525u + 1013904223u;
  v.x += v.y * v.z;
  v.y += v.z * v.x;
  v.z += v.x * v.y;
  v = v ^ (v >> vec3u(16u));
  v.x += v.y * v.z;
  v.y += v.z * v.x;
  v.z += v.x * v.y;
  return v;
}

fn u01(h: u32) -> f32 {
  return f32(h >> 8u) * (1.0 / 16777216.0);
}

fn cell_u(p: vec2f) -> vec2u {
  return vec2u(vec2i(floor(p)) + vec2i(32768));
}

fn hash12(p: vec2f) -> f32 {
  let h = pcg3d(vec3u(cell_u(p), 7919u));
  return u01(h.x);
}

fn hash22(p: vec2f) -> vec2f {
  let h = pcg3d(vec3u(cell_u(p), 104729u));
  return vec2f(u01(h.x), u01(h.y));
}

fn hash32(p: vec2f) -> vec3f {
  let h = pcg3d(vec3u(cell_u(p), 1299709u));
  return vec3f(u01(h.x), u01(h.y), u01(h.z));
}

fn hash11(x: f32) -> f32 {
  let h = pcg3d(vec3u(u32(i32(floor(x)) + 32768), 15485863u, 2u));
  return u01(h.x);
}

fn hash13(p: vec3f) -> f32 {
  let h = pcg3d(vec3u(vec3i(floor(p)) + vec3i(32768)));
  return u01(h.x);
}

fn hash33(p: vec3f) -> vec3f {
  let h = pcg3d(vec3u(vec3i(floor(p)) + vec3i(32768)) ^ vec3u(0x9e3779b9u));
  return vec3f(u01(h.x), u01(h.y), u01(h.z));
}

// Value noise, 0..1, quintic fade.
fn vnoise(p: vec2f) -> f32 {
  let i = floor(p);
  let f = p - i;
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  let a = hash12(i);
  let b = hash12(i + vec2f(1.0, 0.0));
  let c = hash12(i + vec2f(0.0, 1.0));
  let d = hash12(i + vec2f(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn grad2(i: vec2f, f: vec2f) -> f32 {
  let a = hash12(i) * TAU;
  return dot(vec2f(cos(a), sin(a)), f);
}

// Gradient noise, about -0.7..0.7, quintic fade.
fn gnoise(p: vec2f) -> f32 {
  let i = floor(p);
  let f = p - i;
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  let a = grad2(i, f);
  let b = grad2(i + vec2f(1.0, 0.0), f - vec2f(1.0, 0.0));
  let c = grad2(i + vec2f(0.0, 1.0), f - vec2f(0.0, 1.0));
  let d = grad2(i + vec2f(1.0, 1.0), f - vec2f(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn grad3(i: vec3f, f: vec3f) -> f32 {
  let g = hash33(i) * 2.0 - 1.0;
  return dot(normalize(g + vec3f(0.0001, 0.0, 0.0)), f);
}

// 3D gradient noise (the third axis is usually time), about -0.8..0.8.
fn gnoise3(p: vec3f) -> f32 {
  let i = floor(p);
  let f = p - i;
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  let n000 = grad3(i, f);
  let n100 = grad3(i + vec3f(1.0, 0.0, 0.0), f - vec3f(1.0, 0.0, 0.0));
  let n010 = grad3(i + vec3f(0.0, 1.0, 0.0), f - vec3f(0.0, 1.0, 0.0));
  let n110 = grad3(i + vec3f(1.0, 1.0, 0.0), f - vec3f(1.0, 1.0, 0.0));
  let n001 = grad3(i + vec3f(0.0, 0.0, 1.0), f - vec3f(0.0, 0.0, 1.0));
  let n101 = grad3(i + vec3f(1.0, 0.0, 1.0), f - vec3f(1.0, 0.0, 1.0));
  let n011 = grad3(i + vec3f(0.0, 1.0, 1.0), f - vec3f(0.0, 1.0, 1.0));
  let n111 = grad3(i + vec3f(1.0, 1.0, 1.0), f - vec3f(1.0, 1.0, 1.0));
  let x00 = mix(n000, n100, u.x);
  let x10 = mix(n010, n110, u.x);
  let x01 = mix(n001, n101, u.x);
  let x11 = mix(n011, n111, u.x);
  return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

// Fractal sum of gradient noise, about -1..1.
fn fbm(p0: vec2f, octaves: i32) -> f32 {
  var p = p0;
  var a = 0.5;
  var s = 0.0;
  for (var i = 0; i < octaves; i++) { if (shaderIterationBudget >= 256u) { break; } shaderIterationBudget++; 
    s += a * gnoise(p);
    p = vec2f(p.x * 1.6 + p.y * 1.2, p.y * 1.6 - p.x * 1.2) + vec2f(17.13, 9.71);
    a *= 0.5;
  }
  return s * 1.4;
}

fn rot2(p: vec2f, a: f32) -> vec2f {
  let c = cos(a);
  let s = sin(a);
  return vec2f(c * p.x - s * p.y, s * p.x + c * p.y);
}

// Centred, aspect-correct coordinates: y up, the short side spans -0.5..0.5.
fn aspect_uv(px: vec2f) -> vec2f {
  let r = frame.resolution;
  let m = min(r.x, r.y);
  return vec2f(px.x - 0.5 * r.x, 0.5 * r.y - px.y) / m;
}

fn srgb_to_linear(c: vec3f) -> vec3f {
  let lo = c / 12.92;
  let hi = pow((max(c, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4));
  return select(hi, lo, c <= vec3f(0.04045));
}

fn linear_to_srgb(c: vec3f) -> vec3f {
  let x = max(c, vec3f(0.0));
  let lo = x * 12.92;
  let hi = 1.055 * pow(x, vec3f(1.0 / 2.4)) - 0.055;
  return select(hi, lo, x <= vec3f(0.0031308));
}

fn linear_to_oklab(c: vec3f) -> vec3f {
  let l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
  let m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
  let s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
  let l_ = pow(max(l, 0.0), 1.0 / 3.0);
  let m_ = pow(max(m, 0.0), 1.0 / 3.0);
  let s_ = pow(max(s, 0.0), 1.0 / 3.0);
  return vec3f(
    0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
    1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
    0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_);
}

fn oklab_to_linear(c: vec3f) -> vec3f {
  let l_ = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
  let m_ = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
  let s_ = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
  let l = l_ * l_ * l_;
  let m = m_ * m_ * m_;
  let s = s_ * s_ * s_;
  return vec3f(
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s);
}

fn srgb_to_oklab(c: vec3f) -> vec3f {
  return linear_to_oklab(srgb_to_linear(c));
}

fn oklab_to_srgb(c: vec3f) -> vec3f {
  return linear_to_srgb(oklab_to_linear(c));
}

// Perceptual blend of two sRGB colours.
fn mix_oklab(a: vec3f, b: vec3f, t: f32) -> vec3f {
  return oklab_to_srgb(mix(srgb_to_oklab(a), srgb_to_oklab(b), t));
}

// Inigo Quilez's cosine palette.
fn palette(t: f32, a: vec3f, b: vec3f, c: vec3f, d: vec3f) -> vec3f {
  return a + b * cos(TAU * (c * t + d));
}

fn luma(c: vec3f) -> f32 {
  return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

// Jimenez's interleaved gradient noise, 0..1, per device pixel.
fn ign(px: vec2f) -> f32 {
  let p = floor(px);
  return fract(52.9829189 * fract(0.06711056 * p.x + 0.00583715 * p.y));
}

fn bayer2(p: vec2u) -> u32 {
  let x = p.x & 1u;
  let y = p.y & 1u;
  return ((x ^ y) << 1u) | y;
}

// Ordered-dither thresholds in 0..1.
fn bayer4(px: vec2f) -> f32 {
  let p = vec2u(floor(px));
  let v = bayer2(p) * 4u + bayer2(p >> vec2u(1u));
  return (f32(v) + 0.5) / 16.0;
}

fn bayer8(px: vec2f) -> f32 {
  let p = vec2u(floor(px));
  let v = bayer2(p) * 16u + bayer2(p >> vec2u(1u)) * 4u + bayer2(p >> vec2u(2u));
  return (f32(v) + 0.5) / 64.0;
}

// Signed film grain from the pixel grid (does not swim when the box scales).
fn grain(px: vec2f, amount: f32) -> f32 {
  let h = pcg3d(vec3u(vec2u(floor(px)), u32(frame.seed) + 77u));
  return (u01(h.x) + u01(h.y) - 1.0) * amount;
}

fn sd_round_box(p: vec2f, b: vec2f, r: f32) -> f32 {
  let q = abs(p) - b + r;
  return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}
// @shader name("Fjord") tags(animated)
// @about("A twilight fjord under a ringed planet. One unit is ten metres.")
struct Params {
  eye: vec4f,      // camera position, tangent of half the vertical field of view
  right: vec4f,
  upward: vec4f,
  ahead: vec4f,
  was_eye: vec4f,  // the camera one film frame earlier, for motion blur
  was_right: vec4f,
  was_upward: vec4f,
  was_ahead: vec4f,
  lens: vec4f,     // focus distance, aperture, shutter, exposure
  sun: vec4f,
}

const FAR: f32 = 1100.0;
const GATE_GAP: f32 = 420.0;

fn lattice(x: vec4u, y: vec4u) -> vec4f {
  var q = (x * 1597334677u) ^ (y * 3812015801u);
  q = (q ^ (q >> vec4u(15u))) * 2246822519u;
  q = q ^ (q >> vec4u(13u));
  return vec4f(q >> vec4u(8u)) * (2.0 / 16777216.0) - 1.0;
}

fn chance(a: f32, b: f32, c: f32) -> vec4f {
  let x = bitcast<u32>(i32(a)) * 73856093u + bitcast<u32>(i32(c)) * 83492791u;
  let y = bitcast<u32>(i32(b)) * 19349663u + 77u;
  return lattice(vec4u(x, x + 11u, x + 23u, x + 37u), vec4u(y, y + 5u, y + 17u, y + 41u)) * 0.5 + 0.5;
}

// Value noise and its slope.
fn slope_noise(p: vec2f) -> vec3f {
  let c = floor(p);
  let f = p - c;
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  let du = 30.0 * f * f * (f * (f - 2.0) + 1.0);
  let ix = bitcast<u32>(i32(c.x));
  let iy = bitcast<u32>(i32(c.y));
  let h = lattice(vec4u(ix, ix + 1u, ix, ix + 1u), vec4u(iy, iy, iy + 1u, iy + 1u));
  let k1 = h.y - h.x;
  let k2 = h.z - h.x;
  let k4 = h.x - h.y - h.z + h.w;
  return vec3f(h.x + k1 * u.x + k2 * u.y + k4 * u.x * u.y, du * (vec2f(k1, k2) + k4 * u.yx));
}

fn twist(p: vec2f) -> vec2f { return vec2f(1.6 * p.x + 1.2 * p.y, -1.2 * p.x + 1.6 * p.y); }

fn soft_fbm(p: vec2f) -> f32 {
  let b = twist(p) + 7.3;
  let c = twist(b) + 3.1;
  let d = twist(c) + 1.7;
  return slope_noise(p).x * 0.5 + slope_noise(b).x * 0.25 + slope_noise(c).x * 0.125 + slope_noise(d).x * 0.0625;
}

// The middle of the fjord at depth z.
fn course(z: f32) -> f32 { return 26.0 * sin(z * 0.0085) + 11.0 * sin(z * 0.021 + 1.3); }

// Eroded mountains: every octave is damped where the slope is already steep.
fn land(at: vec2f, fine: bool) -> f32 {
  var p = at * 0.0135;
  var n = slope_noise(p);
  var d = n.yz;
  var a = n.x / (1.0 + dot(d, d));
  let broad = n.x;
  p = twist(p); n = slope_noise(p); d += n.yz; a += 0.5 * n.x / (1.0 + dot(d, d));
  p = twist(p); n = slope_noise(p); d += n.yz; a += 0.25 * n.x / (1.0 + dot(d, d));
  p = twist(p); n = slope_noise(p); d += n.yz; a += 0.125 * n.x / (1.0 + dot(d, d));
  p = twist(p); n = slope_noise(p); d += n.yz; a += 0.0625 * n.x / (1.0 + dot(d, d));
  if (fine) {
    p = twist(p); n = slope_noise(p); d += n.yz; a += 0.03125 * n.x / (1.0 + dot(d, d));
    p = twist(p); n = slope_noise(p); d += n.yz; a += 0.015625 * n.x / (1.0 + dot(d, d));
    p = twist(p); n = slope_noise(p); d += n.yz; a += 0.0078125 * n.x / (1.0 + dot(d, d));
    p = twist(p); n = slope_noise(p); d += n.yz; a += 0.00390625 * n.x / (1.0 + dot(d, d));
  }
  let side = abs(at.x - course(at.y)) + 7.0 * broad;
  let bank = smoothstep(10.0, 95.0, side);
  return -3.5 + smoothstep(8.0, 20.0, side) * 4.0 + bank * (46.0 + 88.0 * a);
}

// A gate is a ring 900 metres across, standing in the water across the fjord.
fn gate_space(p: vec3f) -> vec3f {
  let k = round((p.z + 190.0) / GATE_GAP);
  let z = k * GATE_GAP - 190.0;
  return vec3f(p.x - course(z), p.y - 15.0, p.z - z);
}

fn gate(p: vec3f) -> f32 {
  let q = gate_space(p);
  if (abs(q.z) > 12.0) { return abs(q.z) - 6.0; }
  let r = length(q.xy) - 45.0;
  let turn = atan2(q.y, q.x) * 36.0 / TAU;
  let panel = abs(fract(turn) - 0.5);
  let seam = smoothstep(0.43, 0.47, panel) * 0.45;
  let big = smoothstep(0.40, 0.42, abs(fract(turn / 6.0) - 0.5)) * 1.1;
  let b = abs(vec2f(r, q.z)) - vec2f(2.3 - seam + big, 3.3 - seam + big);
  let trench = max(abs(q.z) - 0.7, abs(r + 2.6) - 0.9);
  let body = length(max(b, vec2f(0.0))) + min(max(b.x, b.y), 0.0) - 0.15;
  return max(body, -trench);
}

fn night_stars(rd: vec3f) -> vec3f {
  let uv = vec2f(atan2(rd.x, -rd.z), asin(clamp(rd.y, -1.0, 1.0))) * 120.0;
  let c = floor(uv);
  let h = chance(c.x, c.y, 3.0);
  let d = length(uv - c - 0.2 - 0.6 * h.xy);
  let glow = smoothstep(0.16, 0.0, d) * pow(h.z, 9.0) * (0.75 + 0.25 * sin(frame.time * 2.5 + h.w * 40.0));
  return glow * mix(vec3f(1.0, 0.75, 0.55), vec3f(0.65, 0.8, 1.0), h.w) * 3.5;
}

fn sky(rd: vec3f) -> vec3f {
  let sun = params.sun.xyz;
  let up = max(rd.y, 0.0);
  let toward = max(dot(rd, sun), 0.0);
  let low = exp(-up * 7.5);
  let mid = exp(-up * 2.6);
  var col = mix(vec3f(0.012, 0.028, 0.085), vec3f(0.055, 0.085, 0.24), mid);
  col = mix(col, vec3f(0.78, 0.27, 0.20), low * (0.25 + 0.55 * toward));
  col += vec3f(1.0, 0.42, 0.13) * (0.42 * pow(toward, 9.0) * mid + 0.9 * pow(toward, 90.0) + 9.0 * smoothstep(0.99972, 0.99982, toward));
  let dusk = 1.0 - mid * 0.85;
  col += night_stars(rd) * dusk * dusk;

  // The planet, lit from the lower right, and its rings.
  let centre = normalize(vec3f(-0.47, 0.40, -1.0));
  let lamp = normalize(vec3f(0.86, -0.18, 0.42));
  let size = 0.215;
  let b = dot(rd, centre);
  let c = 1.0 - size * size;
  let h = b * b - c;
  let veil = 1.0 - 0.75 * exp(-up * 5.0);
  var cover = 0.0;
  if (h > 0.0 && b > 0.0) {
    let n = (rd * (b - sqrt(h)) - centre) / size;
    let axis = normalize(vec3f(0.34, 0.90, 0.28));
    let lat = dot(n, axis);
    let around = vec2f(dot(n, normalize(cross(axis, vec3f(0.0, 0.0, 1.0)))) * 1.6 + frame.time * 0.004, lat * 7.0);
    let swirl = soft_fbm(around * 1.3 + vec2f(0.0, 3.0));
    let band = 0.5 + 0.5 * sin(lat * 17.0 + swirl * 5.0);
    let skin = mix(vec3f(0.52, 0.27, 0.22), vec3f(0.95, 0.72, 0.52), band) * (0.85 + 0.5 * swirl);
    let lit = smoothstep(-0.12, 0.9, dot(n, lamp));
    let rim = pow(1.0 - max(dot(n, -rd), 0.0), 3.0);
    let edge = smoothstep(0.0, 0.0035, h);
    let ball = skin * lit * 1.25 + vec3f(0.35, 0.50, 0.95) * rim * (0.08 + lit * 0.9);
    col = mix(col, ball + col * 0.40, edge * veil);
    cover = edge;
  }
  let flat = normalize(vec3f(0.34, 0.90, 0.28));
  let plane = dot(centre, flat) / dot(rd, flat);
  if (plane > 0.0) {
    let hit = rd * plane - centre;
    let r = length(hit) / size;
    if (r > 1.25 && r < 2.35 && (cover < 0.5 || plane < b)) {
      let grain = 0.55 + 0.45 * slope_noise(vec2f(r * 34.0, 1.0)).x;
      let gap = 1.0 - 0.9 * smoothstep(0.035, 0.015, abs(r - 1.86));
      let fade = smoothstep(1.25, 1.36, r) * smoothstep(2.35, 2.2, r);
      let behind = dot(hit, lamp);
      let off = length(hit - lamp * behind) / size;
      let shade = select(1.0, smoothstep(0.97, 1.05, off), behind < 0.0);
      col += vec3f(1.0, 0.80, 0.62) * grain * gap * fade * (0.03 + 0.62 * shade) * veil;
    }
  }
  let small = dot(rd, normalize(vec3f(0.27, 0.47, -1.0)));
  let moon = smoothstep(0.99962, 0.99967, small);
  col += moon * vec3f(0.85, 0.88, 1.0) * 0.9 * smoothstep(-0.3, 1.0, (rd.x - 0.235) * 42.0);

  // High cloud catching the last light from below.
  if (rd.y > 0.015) {
    let q = rd.xz / (rd.y + 0.10) * vec2f(0.75, 1.5) + vec2f(frame.time * 0.006, 0.0);
    let warp = soft_fbm(q * 0.9 + 4.0);
    let body = soft_fbm(q + vec2f(warp * 1.6, warp));
    let thick = smoothstep(0.02, 0.42, body + 0.05) * smoothstep(0.015, 0.16, rd.y) * (1.0 - smoothstep(0.35, 0.75, rd.y));
    let warm = vec3f(1.0, 0.40, 0.25) * (0.30 + 1.3 * pow(toward, 5.0));
    col = mix(col, warm + vec3f(0.06, 0.05, 0.12), thick * 0.55);
  }
  return col;
}

// Haze between the eye and a point, thickest over the water.
fn haze(col: vec3f, ro: vec3f, rd: vec3f, t: f32) -> vec3f {
  let k = 0.022;
  let rise = select(rd.y, 0.0005, abs(rd.y) < 0.0005);
  let amount = 0.0025 * exp(-ro.y * k) * (1.0 - exp(-t * rise * k)) / (rise * k);
  let toward = max(dot(rd, params.sun.xyz), 0.0);
  let tone = mix(vec3f(0.13, 0.13, 0.27), vec3f(1.0, 0.40, 0.19), 0.08 + 0.72 * pow(toward, 5.0));
  return mix(col, tone * (0.62 + 0.55 * pow(toward, 16.0)), 1.0 - exp(-amount));
}

fn rock_light(p: vec3f, rd: vec3f, t: f32, far: bool, shadow: f32) -> vec3f {
  let e = 0.03 + t * 0.0016;
  let h0 = land(p.xz, !far);
  let n = normalize(vec3f(h0 - land(p.xz + vec2f(e, 0.0), !far), e, h0 - land(p.xz + vec2f(0.0, e), !far)));
  let sun = params.sun.xyz;
  let mottle = slope_noise(p.xz * 0.31).x;
  var skin = mix(vec3f(0.085, 0.075, 0.085), vec3f(0.17, 0.135, 0.125), 0.5 + 0.5 * slope_noise(vec2f(p.y * 0.55 + mottle * 2.0, 2.0)).x);
  let green = smoothstep(0.55, 0.78, n.y) * (1.0 - smoothstep(16.0, 34.0, p.y + mottle * 6.0));
  skin = mix(skin, vec3f(0.028, 0.055, 0.036) * (1.0 + 0.5 * mottle), green);
  let snow = smoothstep(0.42, 0.66, n.y + 0.06 * mottle) * smoothstep(25.0, 48.0, p.y + mottle * 9.0);
  skin = mix(skin, vec3f(0.78, 0.82, 0.92), snow);
  let key = max(dot(n, sun), 0.0) * shadow;
  let rim = pow(clamp(1.0 + dot(rd, n), 0.0, 1.0), 4.0);
  var col = skin * (vec3f(3.6, 1.55, 0.70) * key + vec3f(0.20, 0.27, 0.58) * (0.55 + 0.45 * n.y) + vec3f(0.55, 0.22, 0.16) * max(0.4 - n.y * 0.4, 0.0));
  col += skin * vec3f(1.0, 0.45, 0.30) * rim * 0.5 * shadow;
  // Villages along the shore.
  if (p.y < 15.0 && n.y > 0.45) {
    let g = p.xz * 0.62;
    let c = floor(g);
    let r = chance(c.x, c.y, 9.0);
    let town = smoothstep(0.15, 0.5, slope_noise(p.xz * 0.028 + 9.0).x);
    let near = length(g - c - 0.25 - 0.5 * r.xy);
    let lamp = smoothstep(0.15, 0.0, near) * step(0.62, r.z) * town * smoothstep(0.6, 1.6, p.y);
    col += vec3f(1.0, 0.52, 0.17) * lamp * (2.5 + 5.0 * r.w * r.w);
  }
  return col;
}

fn gate_light(p: vec3f, rd: vec3f, shadow: f32) -> vec3f {
  let e = vec2f(0.04, 0.0);
  let n = normalize(vec3f(gate(p + e.xyy) - gate(p - e.xyy), gate(p + e.yxy) - gate(p - e.yxy), gate(p + e.yyx) - gate(p - e.yyx)));
  let q = gate_space(p);
  let r = length(q.xy) - 45.0;
  let turn = atan2(q.y, q.x);
  let wear = 0.5 + 0.5 * slope_noise(vec2f(turn * 42.0, q.z * 1.4 + r)).x;
  let skin = mix(vec3f(0.07, 0.075, 0.095), vec3f(0.17, 0.155, 0.15), wear);
  let sun = params.sun.xyz;
  let bounce = reflect(rd, n);
  let shine = pow(max(dot(bounce, sun), 0.0), 24.0) * shadow;
  var col = skin * (vec3f(3.6, 1.55, 0.70) * max(dot(n, sun), 0.0) * shadow + vec3f(0.22, 0.29, 0.60) * (0.6 + 0.4 * n.y));
  col += vec3f(1.0, 0.5, 0.25) * shine * 1.4;
  // A river of light runs around the inside of the ring.
  let run = 0.55 + 0.45 * sin(turn * 9.0 - frame.time * 1.6);
  let strip = smoothstep(0.75, 0.45, abs(q.z)) * step(r, -1.2);
  let spill = smoothstep(4.0, 0.0, abs(q.z)) * step(r, -1.2);
  col += vec3f(0.25, 0.85, 1.0) * (strip * (3.0 + 6.0 * run) + spill * 0.30);
  // Windows.
  let w = vec2f(turn * 150.0, q.z * 2.2);
  let c = floor(w);
  let pick = chance(c.x, c.y, 21.0);
  let pane = step(0.25, w.x - c.x) * step(w.x - c.x, 0.75) * step(0.3, w.y - c.y) * step(w.y - c.y, 0.7);
  col += vec3f(1.0, 0.62, 0.28) * pane * step(0.82, pick.x) * (1.0 - spill) * 2.6 * smoothstep(0.5, 0.9, abs(n.z));
  return col;
}

// Lanterns rise in a grid of cells; the ray walks the cells and gathers their light.
fn lanterns(ro: vec3f, rd: vec3f, limit: f32, steps: i32) -> vec3f {
  let cell = 7.0;
  let lift = vec3f(0.0, frame.time * 0.55, 0.0);
  let o = (ro - lift) / cell;
  let safe = select(rd, vec3f(0.00001), abs(rd) < vec3f(0.00001));
  let inv = 1.0 / safe;
  let way = sign(safe);
  var at = floor(o);
  var side = (at - o + 0.5 + way * 0.5) * inv;
  var sum = vec3f(0.0);
  for (var i = 0; i < steps; i++) { if (shaderIterationBudget >= 256u) { break; } shaderIterationBudget++; 
    let h = chance(at.x, at.y, at.z);
    let drift = 0.12 * sin(frame.time * vec3f(0.5, 0.3, 0.4) + h.xyz * 6.0);
    let pos = (at + 0.5 + (h.xyz - 0.5) * 0.45 + drift) * cell + lift;
    let along = dot(pos - ro, rd);
    let out = abs(pos.x - course(pos.z));
    if (h.w > 0.64 && along > 0.5 && along < limit && pos.y > 0.7 && pos.y < 46.0 && out < 34.0) {
      let off = ro + rd * along - pos;
      let d = length(off * vec3f(1.0, 0.72, 1.0));
      let size = max(0.20, along * 0.0011);
      let flame = 0.8 + 0.2 * sin(frame.time * 9.0 + h.x * 60.0);
      let dim = (0.20 / size) * exp(-along * 0.006) * (1.0 - smoothstep(30.0, 46.0, pos.y));
      let core = smoothstep(size, size * 0.55, d) * (0.75 + 0.5 * smoothstep(0.2, -0.2, -off.y));
      let halo = max(1.0 - d / 1.5, 0.0);
      sum += (vec3f(1.0, 0.50, 0.16) * core * 9.0 + vec3f(1.0, 0.36, 0.09) * halo * halo * halo * 0.42) * dim * flame;
    }
    let least = min(side.x, min(side.y, side.z));
    if (least * cell > limit) { break; }
    let hop = step(side, vec3f(least));
    side += hop * abs(inv);
    at += hop * way;
  }
  return sum;
}

// Distance to land or gate, or -1. `w` tells them apart.
fn march(ro: vec3f, rd: vec3f, near: f32, limit: f32, steps: i32, ease: f32) -> vec2f {
  var t = near;
  var kind = 0.0;
  for (var i = 0; i < steps; i++) { if (shaderIterationBudget >= 256u) { break; } shaderIterationBudget++; 
    let p = ro + rd * t;
    if (t > limit || (p.y > 128.0 && rd.y > 0.0)) { return vec2f(-1.0, 0.0); }
    let a = (p.y - land(p.xz, false)) * ease;
    let b = gate(p);
    let d = min(a, b);
    kind = select(0.0, 1.0, b < a);
    if (d < 0.0009 * t) { return vec2f(t, kind); }
    t += max(d, 0.0006 * t);
  }
  return vec2f(select(-1.0, t, t < limit * 0.8), kind);
}

fn sun_reach(p: vec3f, seed: f32) -> f32 {
  let sun = params.sun.xyz;
  var t = 0.5 + seed * 0.7;
  var open = 1.0;
  for (var i = 0; i < 22; i++) { if (shaderIterationBudget >= 256u) { break; } shaderIterationBudget++; 
    let q = p + sun * t;
    if (q.y > 125.0) { break; }
    let d = min(q.y - land(q.xz, false), gate(q) * 1.5);
    open = min(open, 7.0 * d / t);
    if (open < 0.01) { break; }
    t += clamp(d * 0.55, 0.7 + t * 0.05, 30.0);
  }
  return smoothstep(0.0, 1.0, open);
}

fn shade(uv: vec2f, px: vec2f) -> vec4f {
  let ndc = vec2f(px.x * 2.0 - frame.resolution.x, frame.resolution.y - px.y * 2.0) / frame.resolution.y;
  let rd = normalize(params.ahead.xyz + params.eye.w * (ndc.x * params.right.xyz + ndc.y * params.upward.xyz));
  let ro = params.eye.xyz;
  let seed = fract(ign(px) + fract(frame.time * 7.13));

  var water = FAR * 2.0;
  if (rd.y < -0.0001) { water = -ro.y / rd.y; }
  let limit = min(FAR, water);
  let hit = march(ro, rd, 0.4, limit, 108, 0.42);

  var col = vec3f(0.0);
  var t = FAR;
  var depth = 1.0;
  if (hit.x > 0.0 && hit.x < limit) {
    t = hit.x;
    let p = ro + rd * t;
    let open = sun_reach(p + vec3f(0.0, 0.08, 0.0), seed);
    if (hit.y > 0.5) { col = gate_light(p, rd, open); } else { col = rock_light(p, rd, t, false, open); }
    col = haze(col, ro, rd, t);
    depth = t / (t + 100.0);
  } else if (water < FAR) {
    t = water;
    let p = ro + rd * t;
    let calm = 1.0 / (1.0 + t * 0.012);
    let w1 = slope_noise(p.xz * 0.55 + vec2f(frame.time * 0.35, frame.time * 0.2)).yz;
    let w2 = slope_noise(p.xz * 1.7 - vec2f(frame.time * 0.5, -frame.time * 0.3)).yz;
    let w3 = slope_noise(p.xz * 5.1 + vec2f(frame.time * 0.9, frame.time * 0.7)).yz;
    let tilt = (w1 * 0.022 + w2 * 0.018 * calm + w3 * 0.012 * calm * calm);
    let n = normalize(vec3f(-tilt.x, 1.0, -tilt.y));
    var back = reflect(rd, n);
    back = normalize(vec3f(back.x, max(back.y, 0.004), back.z));
    let o = p + vec3f(0.0, 0.03, 0.0);
    let seen = march(o, back, 0.5, 600.0, 44, 0.62);
    var mirror = vec3f(0.0);
    var far = 600.0;
    if (seen.x > 0.0) {
      far = seen.x;
      let q = o + back * far;
      if (seen.y > 0.5) { mirror = gate_light(q, back, 0.6); } else { mirror = rock_light(q, back, far + t, true, 0.45); }
      mirror = haze(mirror, o, back, far);
    } else {
      mirror = haze(sky(back), o, back, 500.0);
    }
    mirror += lanterns(o, back, far, 9);
    let fresnel = 0.03 + 0.97 * pow(1.0 - max(dot(-rd, n), 0.0), 5.0);
    let deep = vec3f(0.006, 0.030, 0.045);
    let shore = smoothstep(-1.6, 0.0, land(p.xz, false));
    col = mix(deep + vec3f(0.02, 0.06, 0.06) * shore, mirror, clamp(fresnel * 1.15 + 0.10, 0.0, 1.0));
    let glint = pow(max(dot(back, params.sun.xyz), 0.0), 420.0);
    col += vec3f(1.0, 0.55, 0.25) * glint * 5.0;
    col = haze(col, ro, rd, t);
    depth = t / (t + 100.0);
  } else {
    col = haze(sky(rd), ro, rd, FAR);
  }

  // Mist drifting over the water.
  let top = 5.5;
  var enter = 0.0;
  var leave = min(t, 190.0);
  if (rd.y > 0.0) { leave = min(leave, max(top - ro.y, 0.0) / rd.y); }
  if (rd.y < 0.0 && ro.y > top) { enter = (top - ro.y) / rd.y; }
  if (leave > enter) {
    let stride = (leave - enter) / 12.0;
    let toward = max(dot(rd, params.sun.xyz), 0.0);
    let tone = mix(vec3f(0.17, 0.18, 0.34), vec3f(1.0, 0.46, 0.24), 0.2 + 0.7 * pow(toward, 3.0));
    var clear = 1.0;
    for (var i = 0; i < 12; i++) { if (shaderIterationBudget >= 256u) { break; } shaderIterationBudget++; 
      let p = ro + rd * (enter + (f32(i) + seed) * stride);
      let puff = slope_noise(p.xz * 0.11 + vec2f(frame.time * 0.05, p.y * 0.25)).x + 0.5 * slope_noise(p.xz * 0.31 - vec2f(frame.time * 0.07, p.y * 0.4)).x;
      let dense = smoothstep(0.0, 1.1, puff + 0.25) * exp(-max(p.y, 0.0) * 0.75) * 0.045;
      clear *= exp(-dense * stride);
    }
    col = mix(tone * 0.72, col, clear);
  }

  col += lanterns(ro, rd, t, 24);
  col = max(col, vec3f(0.0));
  // Bright light is folded into 0..1 and unfolded by the lens passes; alpha carries the distance.
  let most = max(col.r, max(col.g, col.b));
  return vec4f(col / (1.0 + most), depth);
}

// shader entry points: a fullscreen triangle, straight-alpha (shader_fs) and premultiplied
// (shader_fs_pm, for a browser canvas) outputs.
@group(0) @binding(1) var<uniform> params: Params;

@vertex
fn shader_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
  let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
  return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn shader_fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  // Keep binding 1 in WebGPU's auto layout even for a parameter-free shade.
  _ = params;
  return clamp(shade(pos.xy / frame.resolution, pos.xy), vec4f(0.0), vec4f(1.0));
}

@fragment
fn shader_fs_pm(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  // Keep binding 1 in WebGPU's auto layout even for a parameter-free shade.
  _ = params;
  let c = clamp(shade(pos.xy / frame.resolution, pos.xy), vec4f(0.0), vec4f(1.0));
  return vec4f(c.rgb * c.a, c.a);
}
