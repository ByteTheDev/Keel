// Optical Apple-style Liquid Glass: superellipse bevel refraction, RGB chromatic dispersion, Dual-Kawase frosted interior, Fresnel edge specular, and live GPU pointer caustics.
fn effect(in: EffectInput) -> vec4f {
  let halfSize = in.size * 0.5;
  let p = in.position - halfSize;
  let d = sdfBox(p, halfSize, in.radii, in.cornerShape);
  let eps = 1.5;
  let gx = sdfBox(p + vec2f(eps, 0.0), halfSize, in.radii, in.cornerShape)
         - sdfBox(p - vec2f(eps, 0.0), halfSize, in.radii, in.cornerShape);
  let gy = sdfBox(p + vec2f(0.0, eps), halfSize, in.radii, in.cornerShape)
         - sdfBox(p - vec2f(0.0, eps), halfSize, in.radii, in.cornerShape);
  let n2 = normalize(vec2f(gx, gy) + vec2f(1e-5, 0.0));

  let bevelPx = max(u.bevel, 4.0);
  let edgeDepth = clamp(-d / bevelPx, 0.0, 1.0);
  let slope = pow(1.0 - edgeDepth, 2.2);
  let refractPx = n2 * (slope * u.refraction);
  let dispPx = n2 * (slope * u.dispersion);

  let uvBase = in.uv - refractPx / max(in.size, vec2f(1.0));
  let duv = dispPx / max(in.size, vec2f(1.0));

  let sharpR = sampleBackdrop(uvBase + duv).r;
  let sharpG = sampleBackdrop(uvBase).g;
  let sharpB = sampleBackdrop(uvBase - duv).b;
  let blurR = sampleBackdropBlur(uvBase + duv * 0.7).r;
  let blurG = sampleBackdropBlur(uvBase).g;
  let blurB = sampleBackdropBlur(uvBase - duv * 0.7).b;

  let rimClarity = smoothstep(0.55, 0.0, edgeDepth) * 0.58;
  var glass = mix(vec3f(blurR, blurG, blurB), vec3f(sharpR, sharpG, sharpB), rimClarity);

  let luma = dot(glass, vec3f(0.2126, 0.7152, 0.0722));
  glass = mix(vec3f(luma), glass, u.vibrancy);
  glass = mix(glass, u.tint.rgb, u.tint.a);

  let lightDir = normalize(vec2f(-0.55, -0.83));
  let rimMask = smoothstep(bevelPx * 0.65, 0.0, -d);
  let hairline = smoothstep(2.2, 0.0, abs(d + 0.8));
  let specTop = pow(max(dot(n2, lightDir), 0.0), 2.5);
  let specBot = pow(max(dot(n2, -lightDir), 0.0), 3.0) * 0.35;
  glass += vec3f(1.0) * (rimMask * (0.06 + 0.28 * specTop + 0.14 * specBot) + hairline * (0.20 + 0.48 * specTop)) * u.specular;

  let ptrPx = in.pointer;
  let ptrDist = length(in.position - ptrPx);
  let ptrSoft = exp(-ptrDist * ptrDist / max(u.pointerRadius * u.pointerRadius, 400.0));
  let ptrRim = exp(-ptrDist / (u.pointerRadius * 0.9)) * hairline;
  let ptrActive = mix(0.25, 1.0, in.pointerInside) * (1.0 + 0.35 * in.pointerDown);
  glass += u.accent.rgb * (ptrSoft * 0.16 + ptrRim * 0.55) * ptrActive * u.specular;

  let fg = sampleContent(in.uv);
  let outRgb = fg.rgb + glass * (1.0 - fg.a);
  return vec4f(clamp(outRgb, vec3f(0.0), vec3f(1.0)), 1.0);
}
