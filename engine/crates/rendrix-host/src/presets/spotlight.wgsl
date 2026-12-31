// Cursor-tracked radial spotlight with illuminated superellipse glass border (Linear/Raycast style).
fn effect(in: EffectInput) -> vec4f {
  let base = sampleContent(in.uv);
  let halfSize = in.size * 0.5;
  let d = sdfBox(in.position - halfSize, halfSize, in.radii, in.cornerShape);
  let ptrPx = in.pointer;
  let dist = length(in.position - ptrPx);
  let r = max(u.radius, 20.0);
  let glow = exp(-dist * dist / (r * r));
  let rim = smoothstep(2.0, 0.0, abs(d + 0.9)) * exp(-dist / (r * 0.85));
  let engaged = mix(0.18, 1.0, in.pointerInside) * (1.0 + 0.25 * in.pointerDown);
  let add = u.color.rgb * (glow * u.intensity + rim * u.borderBoost) * engaged;
  let rgb = base.rgb + add * max(base.a, rim);
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), max(base.a, rim * engaged * 0.8));
}
