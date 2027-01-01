// The lens passes of lens.wgsl, in Metal. Blood's shader package has no textures, so these are written by hand.
#include <metal_stdlib>
using namespace metal;
struct Frame { float2 resolution; float time; float dpr; float2 pointer; float seed; float pad0; };
struct Params {
  float4 eye, right, upward, ahead;
  float4 was_eye, was_right, was_upward, was_ahead;
  float4 lens, sun;
};

static float3 unfold(float4 c) { return c.rgb / max(1.0f - max(c.r, max(c.g, c.b)), 0.004f); }

static float4 grab(constant Frame &frame, texture2d<float, access::read> src, float2 p) {
  const auto q = clamp(p, float2(0.0f), frame.resolution - 1.0f);
  return src.read(uint2(int2(q)));
}

static float3 soft(constant Frame &frame, texture2d<float, access::read> glow, float2 p) {
  const auto top = frame.resolution * 0.25f - 1.0f;
  const auto q = clamp(p * 0.25f - 0.5f, float2(0.0f), top);
  const auto c = floor(q);
  const auto f = q - c;
  const auto e = min(c + 1.0f, top);
  const auto a = mix(glow.read(uint2(int2(c))).rgb, glow.read(uint2(int2(float2(e.x, c.y)))).rgb, f.x);
  const auto b = mix(glow.read(uint2(int2(float2(c.x, e.y)))).rgb, glow.read(uint2(int2(e))).rgb, f.x);
  return mix(a, b, f.y);
}

kernel void bright(constant Frame &frame [[buffer(0)]], constant Params &params [[buffer(1)]], texture2d<float, access::read> src [[texture(0)]], texture2d<float, access::write> half_out [[texture(2)]], uint2 id [[thread_position_in_grid]]) {
  auto sum = float3(0.0f);
  for (auto y = 0; y < 4; y++) {
    for (auto x = 0; x < 4; x++) {
      const auto c = min(unfold(src.read(uint2(int2(id) * 4 + int2(x, y)))), float3(14.0f));
      const auto l = max(c.r, max(c.g, c.b));
      sum += c * max(l - 0.85f, 0.0f) / max(l, 0.001f);
    }
  }
  half_out.write(float4(sum / 16.0f, 1.0f), id);
}

static float3 smear(constant Frame &frame, texture2d<float, access::read> src, int2 id, int2 way) {
  const auto top = int2(frame.resolution * 0.25f) - 1;
  const auto reach = max(frame.resolution.y / 1080.0f, 0.5f);
  auto sum = float3(0.0f);
  auto all = 0.0f;
  for (auto i = -16; i <= 16; i++) {
    const auto x = float(i);
    const auto w = exp(-x * x / 9.0f) + 0.16f * exp(-x * x / 110.0f);
    const auto at = clamp(id + way * int(round(x * reach * 1.5f)), int2(0), top);
    sum += src.read(uint2(at)).rgb * w;
    all += w;
  }
  return sum / all;
}
kernel void blur_x(constant Frame &frame [[buffer(0)]], constant Params &params [[buffer(1)]], texture2d<float, access::read> src [[texture(0)]], texture2d<float, access::write> half_out [[texture(2)]], uint2 id [[thread_position_in_grid]]) { half_out.write(float4(smear(frame, src, int2(id), int2(1, 0)), 1.0f), id); }
kernel void blur_y(constant Frame &frame [[buffer(0)]], constant Params &params [[buffer(1)]], texture2d<float, access::read> src [[texture(0)]], texture2d<float, access::write> half_out [[texture(2)]], uint2 id [[thread_position_in_grid]]) { half_out.write(float4(smear(frame, src, int2(id), int2(0, 1)), 1.0f), id); }

// Where a direction or point, relative to the eye, lands on the screen in pixels.
static float2 land_on(constant Frame &frame, float3 v, float3 right, float3 upward, float3 ahead, float zoom) {
  const auto k = 1.0f / (max(dot(v, ahead), 0.001f) * zoom);
  return (float2(dot(v, right), -dot(v, upward)) * k * frame.resolution.y + frame.resolution) * 0.5f;
}

static float3 curve(float3 x) { return clamp((x * (2.51f * x + 0.03f)) / (x * (2.43f * x + 0.59f) + 0.14f), float3(0.0f), float3(1.0f)); }

static float dice(float2 p) { return fract(52.9829189f * fract(dot(p, float2(0.06711056f, 0.00583715f)))); }

kernel void develop(constant Frame &frame [[buffer(0)]], constant Params &params [[buffer(1)]], texture2d<float, access::read> src [[texture(0)]], texture2d<float, access::read> glow [[texture(1)]], texture2d<float, access::write> film [[texture(2)]], uint2 id [[thread_position_in_grid]]) {
  const auto size = frame.resolution;
  const auto px = float2(id) + 0.5f;
  // Barrel distortion.
  const auto c0 = (px - size * 0.5f) / size.y;
  const auto r2 = dot(c0, c0);
  const auto at = size * 0.5f + c0 * (0.965f + 0.045f * r2) * size.y;

  const auto here = grab(frame, src, at);
  const auto depth = min(here.a * 100.0f / max(1.0f - here.a, 0.0001f), 4000.0f);
  const auto ndc = float2(at.x * 2.0f - size.x, size.y - at.y * 2.0f) / size.y;
  const auto rd = normalize(params.ahead.xyz + params.eye.w * (ndc.x * params.right.xyz + ndc.y * params.upward.xyz));
  const auto spot = params.eye.xyz + rd * depth;
  const auto was = land_on(frame, spot - params.was_eye.xyz, params.was_right.xyz, params.was_upward.xyz, params.was_ahead.xyz, params.was_eye.w);
  auto smudge = (at - was) * params.lens.z;
  const auto speed = length(smudge);
  smudge *= min(1.0f, size.y * 0.035f / max(speed, 0.001f));
  const auto blur = params.lens.y * abs(1.0f / depth - 1.0f / params.lens.x) * size.y;
  const auto coc = min(blur, size.y * 0.012f);
  const auto spread = c0 * r2 * size.y * 0.010f;

  // One set of taps does motion, focus and dispersion together.
  const auto jitter = dice(px + fract(frame.time) * 61.0f);
  auto sum = float3(0.0f);
  auto all = float3(0.0f);
  for (auto i = 0; i < 28; i++) {
    const auto s = (float(i) + jitter) / 28.0f;
    const auto angle = float(i) * 2.3999632f + jitter * 6.2831853f;
    const auto disc = float2(cos(angle), sin(angle)) * sqrt(s) * coc;
    const auto tap = grab(frame, src, at + disc + smudge * (fract(s * 7.0f + 0.13f) - 0.5f) + spread * (s * 2.0f - 1.0f));
    const auto light = unfold(tap);
    const auto far = tap.a * 100.0f / max(1.0f - tap.a, 0.0001f);
    const auto keep = select(1.0f, 0.15f, far < depth * 0.6f && speed < 2.0f && coc < 1.5f);
    const auto tint = float3(smoothstep(0.35f, 0.75f, s), 1.0f - abs(s * 2.0f - 1.0f), smoothstep(0.65f, 0.25f, s)) + 0.02f;
    const auto w = tint * keep * (1.0f + min(max(light.r, light.g), 6.0f) * 0.25f * min(coc * 0.3f, 1.0f));
    sum += light * w;
    all += w;
  }
  auto col = sum / all;
  col += soft(frame, glow, at) * 0.36f;

  // Rays and flare from the sun.
  const auto sun = land_on(frame, params.sun.xyz, params.right.xyz, params.upward.xyz, params.ahead.xyz, params.eye.w);
  const auto facing = smoothstep(0.2f, 0.7f, dot(params.sun.xyz, params.ahead.xyz));
  const auto pull = (sun - at) / 20.0f;
  auto rays = float3(0.0f);
  for (auto i = 0; i < 20; i++) {
    const auto p = at + pull * (float(i) + jitter) * 0.85f;
    const auto inside = step(0.0f, p.x) * step(p.x, size.x) * step(0.0f, p.y) * step(p.y, size.y);
    rays += soft(frame, glow, clamp(p, float2(0.0f), size - 1.0f)) * inside * (1.0f - float(i) / 20.0f);
  }
  col += rays / 20.0f * float3(1.0f, 0.62f, 0.40f) * 0.42f * facing * exp(-length(sun - at) / size.y * 1.6f);
  const auto core = soft(frame, glow, clamp(sun, float2(0.0f), size - 1.0f));
  const auto heart = min(max(core.r, max(core.g, core.b)), 2.0f) * facing;
  const auto axis = (size * 0.5f - sun) / size.y;
  const auto here2 = (at - size * 0.5f) / size.y;
  const auto g1 = smoothstep(0.075f, 0.06f, length(here2 - axis * 0.55f));
  const auto g2 = smoothstep(0.035f, 0.03f, length(here2 - axis * 0.9f));
  const auto g3 = smoothstep(0.012f, 0.0f, abs(length(here2 - axis * 1.5f) - 0.16f));
  col += heart * (float3(0.10f, 0.35f, 0.30f) * g1 * 0.045f + float3(0.5f, 0.25f, 0.10f) * g2 * 0.06f + float3(0.30f, 0.22f, 0.50f) * g3 * 0.035f);
  const auto streak = exp(-abs(at.y - sun.y) / size.y * 190.0f) * exp(-abs(at.x - sun.x) / size.y * 2.4f);
  col += heart * float3(0.35f, 0.50f, 1.0f) * streak * 0.20f;

  // Film.
  col *= params.lens.w * (1.0f - 0.42f * smoothstep(0.25f, 1.05f, length(c0)));
  col = curve(col);
  const auto grey = dot(col, float3(0.2126f, 0.7152f, 0.0722f));
  col = mix(float3(grey), col, 1.10f);
  col = mix(col, col * float3(0.90f, 1.0f, 1.10f), 1.0f - smoothstep(0.0f, 0.45f, grey));
  col = pow(max(col, float3(0.0f)), float3(1.0f / 2.2f));
  col += (dice(px + fract(frame.time * 3.7f) * 97.0f) - 0.5f) * 0.022f;
  film.write(float4(col, 1.0f), id);
}
