// The lens: bloom, then motion blur, depth of field, dispersion, sun rays, flare and film.
struct Frame { resolution: vec2f, time: f32, dpr: f32, pointer: vec2f, seed: f32, pad0: f32 }
struct Params {
  eye: vec4f, right: vec4f, upward: vec4f, ahead: vec4f,
  was_eye: vec4f, was_right: vec4f, was_upward: vec4f, was_ahead: vec4f,
  lens: vec4f, sun: vec4f,
}
@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> params: Params;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var glow: texture_2d<f32>;
@group(0) @binding(4) var half_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var film: texture_storage_2d<rgba8unorm, write>;

fn unfold(c: vec4f) -> vec3f { return c.rgb / max(1.0 - max(c.r, max(c.g, c.b)), 0.004); }

fn grab(p: vec2f) -> vec4f {
  let q = clamp(p, vec2f(0.0), frame.resolution - 1.0);
  return textureLoad(src, vec2i(q), 0);
}

fn soft(p: vec2f) -> vec3f {
  let top = frame.resolution * 0.25 - 1.0;
  let q = clamp(p * 0.25 - 0.5, vec2f(0.0), top);
  let c = floor(q);
  let f = q - c;
  let e = min(c + 1.0, top);
  let a = mix(textureLoad(glow, vec2i(c), 0).rgb, textureLoad(glow, vec2i(vec2f(e.x, c.y)), 0).rgb, f.x);
  let b = mix(textureLoad(glow, vec2i(vec2f(c.x, e.y)), 0).rgb, textureLoad(glow, vec2i(e), 0).rgb, f.x);
  return mix(a, b, f.y);
}

@compute @workgroup_size(8, 8)
fn bright(@builtin(global_invocation_id) id: vec3u) {
  var sum = vec3f(0.0);
  for (var y = 0; y < 4; y++) {
    for (var x = 0; x < 4; x++) {
      let c = min(unfold(textureLoad(src, vec2i(id.xy) * 4 + vec2i(x, y), 0)), vec3f(14.0));
      let l = max(c.r, max(c.g, c.b));
      sum += c * max(l - 0.85, 0.0) / max(l, 0.001);
    }
  }
  textureStore(half_out, vec2i(id.xy), vec4f(sum / 16.0, 1.0));
}

fn smear(id: vec2i, way: vec2i) -> vec3f {
  let top = vec2i(frame.resolution * 0.25) - 1;
  let reach = max(frame.resolution.y / 1080.0, 0.5);
  var sum = vec3f(0.0);
  var all = 0.0;
  for (var i = -16; i <= 16; i++) {
    let x = f32(i);
    let w = exp(-x * x / 9.0) + 0.16 * exp(-x * x / 110.0);
    let at = clamp(id + way * i32(round(x * reach * 1.5)), vec2i(0), top);
    sum += textureLoad(src, at, 0).rgb * w;
    all += w;
  }
  return sum / all;
}
@compute @workgroup_size(8, 8)
fn blur_x(@builtin(global_invocation_id) id: vec3u) { textureStore(half_out, vec2i(id.xy), vec4f(smear(vec2i(id.xy), vec2i(1, 0)), 1.0)); }
@compute @workgroup_size(8, 8)
fn blur_y(@builtin(global_invocation_id) id: vec3u) { textureStore(half_out, vec2i(id.xy), vec4f(smear(vec2i(id.xy), vec2i(0, 1)), 1.0)); }

// Where a direction or point, relative to the eye, lands on the screen in pixels.
fn land_on(v: vec3f, right: vec3f, upward: vec3f, ahead: vec3f, zoom: f32) -> vec2f {
  let k = 1.0 / (max(dot(v, ahead), 0.001) * zoom);
  return (vec2f(dot(v, right), -dot(v, upward)) * k * frame.resolution.y + frame.resolution) * 0.5;
}

fn curve(x: vec3f) -> vec3f { return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0)); }

fn dice(p: vec2f) -> f32 { return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715)))); }

@compute @workgroup_size(8, 8)
fn develop(@builtin(global_invocation_id) id: vec3u) {
  let size = frame.resolution;
  let px = vec2f(id.xy) + 0.5;
  // Barrel distortion.
  let c0 = (px - size * 0.5) / size.y;
  let r2 = dot(c0, c0);
  let at = size * 0.5 + c0 * (0.965 + 0.045 * r2) * size.y;

  let here = grab(at);
  let depth = min(here.a * 100.0 / max(1.0 - here.a, 0.0001), 4000.0);
  let ndc = vec2f(at.x * 2.0 - size.x, size.y - at.y * 2.0) / size.y;
  let rd = normalize(params.ahead.xyz + params.eye.w * (ndc.x * params.right.xyz + ndc.y * params.upward.xyz));
  let spot = params.eye.xyz + rd * depth;
  let was = land_on(spot - params.was_eye.xyz, params.was_right.xyz, params.was_upward.xyz, params.was_ahead.xyz, params.was_eye.w);
  var smudge = (at - was) * params.lens.z;
  let speed = length(smudge);
  smudge *= min(1.0, size.y * 0.035 / max(speed, 0.001));
  let blur = params.lens.y * abs(1.0 / depth - 1.0 / params.lens.x) * size.y;
  let coc = min(blur, size.y * 0.012);
  let spread = c0 * r2 * size.y * 0.010;

  // One set of taps does motion, focus and dispersion together.
  let jitter = dice(px + fract(frame.time) * 61.0);
  var sum = vec3f(0.0);
  var all = vec3f(0.0);
  for (var i = 0; i < 28; i++) {
    let s = (f32(i) + jitter) / 28.0;
    let angle = f32(i) * 2.3999632 + jitter * 6.2831853;
    let disc = vec2f(cos(angle), sin(angle)) * sqrt(s) * coc;
    let tap = grab(at + disc + smudge * (fract(s * 7.0 + 0.13) - 0.5) + spread * (s * 2.0 - 1.0));
    let light = unfold(tap);
    let far = tap.a * 100.0 / max(1.0 - tap.a, 0.0001);
    let keep = select(1.0, 0.15, far < depth * 0.6 && speed < 2.0 && coc < 1.5);
    let tint = vec3f(smoothstep(0.35, 0.75, s), 1.0 - abs(s * 2.0 - 1.0), smoothstep(0.65, 0.25, s)) + 0.02;
    let w = tint * keep * (1.0 + min(max(light.r, light.g), 6.0) * 0.25 * min(coc * 0.3, 1.0));
    sum += light * w;
    all += w;
  }
  var col = sum / all;
  col += soft(at) * 0.36;

  // Rays and flare from the sun.
  let sun = land_on(params.sun.xyz, params.right.xyz, params.upward.xyz, params.ahead.xyz, params.eye.w);
  let facing = smoothstep(0.2, 0.7, dot(params.sun.xyz, params.ahead.xyz));
  let pull = (sun - at) / 20.0;
  var rays = vec3f(0.0);
  for (var i = 0; i < 20; i++) {
    let p = at + pull * (f32(i) + jitter) * 0.85;
    let inside = step(0.0, p.x) * step(p.x, size.x) * step(0.0, p.y) * step(p.y, size.y);
    rays += soft(clamp(p, vec2f(0.0), size - 1.0)) * inside * (1.0 - f32(i) / 20.0);
  }
  col += rays / 20.0 * vec3f(1.0, 0.62, 0.40) * 0.42 * facing * exp(-length(sun - at) / size.y * 1.6);
  let core = soft(clamp(sun, vec2f(0.0), size - 1.0));
  let heart = min(max(core.r, max(core.g, core.b)), 2.0) * facing;
  let axis = (size * 0.5 - sun) / size.y;
  let here2 = (at - size * 0.5) / size.y;
  let g1 = smoothstep(0.075, 0.06, length(here2 - axis * 0.55));
  let g2 = smoothstep(0.035, 0.03, length(here2 - axis * 0.9));
  let g3 = smoothstep(0.012, 0.0, abs(length(here2 - axis * 1.5) - 0.16));
  col += heart * (vec3f(0.10, 0.35, 0.30) * g1 * 0.045 + vec3f(0.5, 0.25, 0.10) * g2 * 0.06 + vec3f(0.30, 0.22, 0.50) * g3 * 0.035);
  let streak = exp(-abs(at.y - sun.y) / size.y * 190.0) * exp(-abs(at.x - sun.x) / size.y * 2.4);
  col += heart * vec3f(0.35, 0.50, 1.0) * streak * 0.20;

  // Film.
  col *= params.lens.w * (1.0 - 0.42 * smoothstep(0.25, 1.05, length(c0)));
  col = curve(col);
  let grey = dot(col, vec3f(0.2126, 0.7152, 0.0722));
  col = mix(vec3f(grey), col, 1.10);
  col = mix(col, col * vec3f(0.90, 1.0, 1.10), 1.0 - smoothstep(0.0, 0.45, grey));
  col = pow(max(col, vec3f(0.0)), vec3f(1.0 / 2.2));
  col += (dice(px + fract(frame.time * 3.7) * 97.0) - 0.5) * 0.022;
  textureStore(film, vec2i(id.xy), vec4f(col, 1.0));
}
