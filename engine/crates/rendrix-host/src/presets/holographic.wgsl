// Iridescent prismatic titanium/foil sheen reactive to GPU-tracked pointer position.
fn rx_hash21(p: vec2f) -> f32 {
  var q = fract(p * vec2f(123.34, 456.21));
  q += dot(q, q + 45.32);
  return fract(q.x * q.y);
}
fn effect(in: EffectInput) -> vec4f {
  let base = sampleContent(in.uv);
  let halfSize = in.size * 0.5;
  let d = sdfBox(in.position - halfSize, halfSize, in.radii, in.cornerShape);
  let cursor = mix(vec2f(0.5 + 0.28 * sin(in.time * u.speed), 0.5 + 0.22 * cos(in.time * u.speed * 0.8)), clamp(in.pointerUv, vec2f(0.0), vec2f(1.0)), in.pointerInside);
  let rel = in.uv - cursor;
  let angle = dot(in.uv * u.scale, normalize(vec2f(0.8, 0.6) + rel * 1.4));
  let phase = angle + length(rel) * 1.8 + in.time * u.speed * 0.35;
  let rainbow = 0.5 + 0.5 * cos(6.2831853 * (phase + vec3f(0.0, 0.33, 0.67)));
  let sheen = exp(-dot(rel, rel) * 3.2) * 0.85 + 0.25;
  let cell = floor(in.position * 0.35);
  let spark = pow(rx_hash21(cell + floor(cursor * 14.0)), 18.0) * u.sparkle * (0.4 + sheen);
  let border = smoothstep(2.2, 0.0, abs(d + 1.0));
  let foil = rainbow * sheen * u.intensity + vec3f(spark) + rainbow * border * 0.55;
  let rgb = base.rgb + foil * base.a * 0.65;
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), base.a);
}
