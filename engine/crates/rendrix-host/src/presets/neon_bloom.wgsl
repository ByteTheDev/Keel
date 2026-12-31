// Multi-ring HDR emissive neon bloom that bleeds outside the element border box.
fn effect(in: EffectInput) -> vec4f {
  let base = sampleContent(in.uv);
  var glow = vec3f(0.0);
  var glowA = 0.0;
  let inv = vec2f(1.0) / max(in.size, vec2f(1.0));
  for (var ring = 1; ring <= 2; ring = ring + 1) {
    let rad = u.spread * f32(ring) * 0.55;
    let w = select(0.55, 0.35, ring == 2) / 8.0;
    for (var k = 0; k < 8; k = k + 1) {
      let a = f32(k) * 0.78539816 + f32(ring) * 0.39269908;
      let s = sampleContent(in.uv + vec2f(cos(a), sin(a)) * rad * inv);
      glow += s.rgb * w;
      glowA += s.a * w;
    }
  }
  let halo = mix(glow, u.color.rgb * glowA, 0.55) * u.intensity;
  let outRgb = base.rgb + halo * (1.0 - base.a * 0.35);
  return vec4f(clamp(outRgb, vec3f(0.0), vec3f(1.0)), clamp(max(base.a, glowA * u.intensity), 0.0, 1.0));
}
