// Flowing animated domain-warped aurora borealis ribbons behind element content.
fn effect(in: EffectInput) -> vec4f {
  let t = in.time * u.speed;
  let uv = in.uv;
  let w1 = sin(uv.x * 4.2 + t * 1.1 + sin(uv.y * 3.1 - t * 0.7));
  let w2 = cos(uv.x * 3.1 - t * 0.8 + sin(uv.y * 4.5 + t * 0.9));
  let ribbon1 = exp(-pow((uv.y - 0.36 - 0.16 * w1) * 4.2, 2.0));
  let ribbon2 = exp(-pow((uv.y - 0.62 - 0.18 * w2) * 3.8, 2.0));
  var bg = u.colorA.rgb * (0.8 + 0.3 * (1.0 - uv.y));
  bg += u.colorB.rgb * ribbon1 * u.intensity * 0.75;
  bg += u.colorC.rgb * ribbon2 * u.intensity * 0.80;
  let fg = sampleContent(uv);
  let rgb = fg.rgb + bg * (1.0 - fg.a);
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}
