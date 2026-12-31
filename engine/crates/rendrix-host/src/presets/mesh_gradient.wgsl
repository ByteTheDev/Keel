// Smooth animated 4-point organic mesh gradient with subtle film-grain anti-banding.
fn effect(in: EffectInput) -> vec4f {
  let t = in.time * u.speed;
  let uv = in.uv;
  let p1 = vec2f(0.22 + 0.16 * sin(t * 0.9), 0.25 + 0.14 * cos(t * 0.7));
  let p2 = vec2f(0.78 + 0.14 * cos(t * 0.8), 0.24 + 0.16 * sin(t * 1.1));
  let p3 = vec2f(0.25 + 0.15 * cos(t * 1.0), 0.78 + 0.13 * sin(t * 0.6));
  let p4 = vec2f(0.76 + 0.16 * sin(t * 0.7), 0.76 + 0.15 * cos(t * 0.9));
  let w1 = exp(-dot(uv - p1, uv - p1) * 3.0);
  let w2 = exp(-dot(uv - p2, uv - p2) * 3.0);
  let w3 = exp(-dot(uv - p3, uv - p3) * 3.0);
  let w4 = exp(-dot(uv - p4, uv - p4) * 3.0);
  let sum = max(w1 + w2 + w3 + w4, 1e-4);
  var bg = (u.color1.rgb * w1 + u.color2.rgb * w2 + u.color3.rgb * w3 + u.color4.rgb * w4) / sum;
  let n = fract(sin(dot(in.position, vec2f(12.9898, 78.233))) * 43758.5453) - 0.5;
  bg += vec3f(n * u.grain);
  let fg = sampleContent(uv);
  let rgb = fg.rgb + bg * (1.0 - fg.a);
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}
