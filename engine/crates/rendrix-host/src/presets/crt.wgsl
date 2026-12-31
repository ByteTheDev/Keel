// Retro barrel-curved CRT display with phosphor scanlines, RGB aberration, and vignette.
fn effect(in: EffectInput) -> vec4f {
  let c = in.uv * 2.0 - vec2f(1.0);
  let r2 = dot(c, c);
  let warped = c * (1.0 + u.curvature * r2);
  let uv = warped * 0.5 + vec2f(0.5);
  if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
    return vec4f(0.02, 0.02, 0.03, 1.0);
  }
  let r = sampleContent(uv + vec2f(u.aberration, 0.0)).r;
  let g = sampleContent(uv).g;
  let b = sampleContent(uv - vec2f(u.aberration, 0.0)).b;
  let scan = 1.0 - u.scanline * (0.5 + 0.5 * sin(uv.y * in.size.y * 3.14159));
  let vig = clamp(1.0 - r2 * u.vignette, 0.2, 1.0);
  return vec4f(vec3f(r, g, b) * scan * vig, 1.0);
}
