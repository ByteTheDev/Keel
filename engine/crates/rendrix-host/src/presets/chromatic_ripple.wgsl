// Interactive chromatic ripple distorting backdrop & content from the live pointer position.
fn effect(in: EffectInput) -> vec4f {
  let center = mix(vec2f(0.5, 0.5), clamp(in.pointerUv, vec2f(0.0), vec2f(1.0)), in.pointerInside);
  let aspect = vec2f(in.size.x / max(in.size.y, 1.0), 1.0);
  let delta = (in.uv - center) * aspect;
  let dist = length(delta);
  let dir = delta / max(dist, 1e-4) / aspect;
  let boost = 1.0 + 0.85 * in.pointerDown;
  let wave = sin(dist * u.frequency - in.time * u.speed) * exp(-dist * 3.5);
  let off = dir * (wave * u.amplitude * boost);
  let chr = dir * (u.aberration * boost * (0.4 + abs(wave) * 2.0));
  let r = sampleContent(in.uv + off + chr);
  let g = sampleContent(in.uv + off);
  let b = sampleContent(in.uv + off - chr);
  return vec4f(r.r, g.g, b.b, max(max(r.a, g.a), b.a));
}
