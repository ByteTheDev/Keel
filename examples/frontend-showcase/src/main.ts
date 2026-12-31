import { gfx, type RendrixSceneDesc } from "rendrix";

const $ = <T extends HTMLElement>(id: string): T => document.getElementById(id) as T;

// ---------------------------------------------------------------------------
// 1. Hero ACES Filmic PBR 3D Sculpture (Clearcoat + Procedural IBL + Shadows)
// ---------------------------------------------------------------------------
type EnvMode = "studio" | "cyber" | "sunset" | "night";

const ENV_PALETTES: Record<EnvMode, { bg: string; key: [number, number, number]; fill: [number, number, number]; knotRim: [number, number, number] }> = {
  studio: { bg: "#060a18", key: [1.0, 0.96, 0.92], fill: [0.35, 0.68, 1.0], knotRim: [0.38, 0.86, 1.0] },
  cyber:  { bg: "#090418", key: [1.0, 0.28, 0.88], fill: [0.10, 0.92, 0.96], knotRim: [0.22, 1.0, 0.92] },
  sunset: { bg: "#140816", key: [1.0, 0.60, 0.32], fill: [0.55, 0.36, 0.95], knotRim: [1.0, 0.52, 0.30] },
  night:  { bg: "#030610", key: [0.58, 0.76, 1.0], fill: [0.20, 0.42, 0.90], knotRim: [0.48, 0.65, 1.0] },
};

let currentEnv: EnvMode = "studio";
let angle = 24;

function buildHeroScene(env: EnvMode, deg: number): RendrixSceneDesc {
  const pal = ENV_PALETTES[env];
  const rad = (deg * Math.PI) / 180;
  return {
    camera: { fovY: 38, near: 0.1, far: 100, position: [0, 1.15, 6.2], lookAt: [0, 0.05, 0] },
    background: pal.bg,
    environment: env,
    envIntensity: 1.25,
    tonemap: "aces",
    shadows: { size: 1024, bias: 0.002, radius: 1.6 },
    lights: [
      { kind: "dir", dir: [0.55, 0.85, 0.62], color: pal.key, intensity: 1.35 },
      { kind: "dir", dir: [-0.75, 0.35, 0.45], color: pal.fill, intensity: 0.68 },
      { kind: "point", pos: [0.0, 2.2, 2.8], color: [0.75, 0.9, 1.0], intensity: 1.1, range: 12.0 },
    ],
    meshes: [
      // Centerpiece: Brushed Titanium + Clearcoat Torus Knot
      {
        name: "Titanium TorusKnot",
        geo: { kind: "torusKnot", radius: 1.02, tube: 0.29, p: 2, q: 3, tubularSegments: 128, radialSegments: 24 },
        material: {
          color: [0.82, 0.88, 0.96, 1],
          metal: 0.92,
          rough: 0.14,
          clearcoat: 1.0,
          clearcoatRoughness: 0.05,
          rimColor: pal.knotRim,
          rimPower: 2.6,
        },
        transform: { pos: [0.05, 0.28, 0], rotEulerDeg: [deg * 0.45, deg, 12], scale: 1.0 },
      },
      // Sweeping Orbital Emerald Halo Ring (crosses behind left & right Liquid Glass cards!)
      {
        name: "Emerald Halo Torus",
        geo: { kind: "torus", radius: 2.65, tube: 0.11, radialSegments: 20, tubularSegments: 72 },
        material: {
          color: [0.18, 0.92, 0.72, 1],
          metal: 0.86,
          rough: 0.18,
          clearcoat: 0.85,
          clearcoatRoughness: 0.08,
          rimColor: [0.25, 1.0, 0.82],
          rimPower: 2.2,
        },
        transform: { pos: [-0.1, 0.18, -0.35], rotEulerDeg: [66, -18, deg * 0.35], scale: 1.0 },
      },
      // Molten Rose-Gold Faceted Icosahedron (flanks right glass card for vibrant warm refraction!)
      {
        name: "Rose-Gold Icosahedron",
        geo: { kind: "icosahedron", radius: 0.76, detail: 1 },
        material: {
          color: [1.0, 0.56, 0.42, 1],
          metal: 0.94,
          rough: 0.15,
          clearcoat: 0.95,
          clearcoatRoughness: 0.06,
          rimColor: [1.0, 0.65, 0.4],
          rimPower: 2.4,
        },
        transform: {
          pos: [2.75 + Math.cos(rad) * 0.22, 0.42 + Math.sin(rad) * 0.18, -0.4],
          rotEulerDeg: [deg * 0.6, -deg * 0.8, 18],
          scale: 1.0,
        },
      },
      // Deep Cobalt Chrome Sphere (flanks left glass card for cool electric refraction!)
      {
        name: "Cobalt Chrome Sphere",
        geo: { kind: "sphere", size: 0.82, segments: 36 },
        material: {
          color: [0.26, 0.58, 1.0, 1],
          metal: 0.88,
          rough: 0.10,
          clearcoat: 1.0,
          clearcoatRoughness: 0.04,
          rimColor: [0.55, 0.88, 1.0],
          rimPower: 2.0,
        },
        transform: {
          pos: [-2.72 + Math.sin(rad) * 0.18, 0.32 + Math.cos(rad) * 0.14, -0.25],
          rotEulerDeg: [0, deg, 0],
          scale: 1.0,
        },
      },
      // Accent Violet Capsule Satellite
      {
        name: "Violet Capsule",
        geo: { kind: "capsule", radius: 0.28, height: 0.72, segments: 24 },
        material: {
          color: [0.68, 0.38, 1.0, 1],
          metal: 0.82,
          rough: 0.20,
          clearcoat: 0.9,
          rimColor: [0.85, 0.55, 1.0],
          rimPower: 2.3,
        },
        transform: {
          pos: [-1.55, 1.48, -1.1],
          rotEulerDeg: [32, deg * 0.7, -38],
          scale: 1.0,
        },
      },
      // Accent Gold Cone Beacon
      {
        name: "Amber Prism Cone",
        geo: { kind: "cone", radius: 0.42, height: 0.92, segments: 28 },
        material: {
          color: [1.0, 0.76, 0.24, 1],
          metal: 0.90,
          rough: 0.18,
          clearcoat: 0.8,
          rimColor: [1.0, 0.88, 0.45],
          rimPower: 2.5,
        },
        transform: {
          pos: [1.72, -0.68, 0.65],
          rotEulerDeg: [14, deg * 0.9, -12],
          scale: 0.88,
        },
      },
      // Obsidian Stage Floor receiving crisp shadows
      {
        name: "Obsidian Stage Floor",
        geo: { kind: "plane", size: [18, 18] },
        material: { color: [0.015, 0.022, 0.052, 1], metal: 0.12, rough: 0.72 },
        transform: { pos: [0, -1.52, 0], rotEulerDeg: [-90, 0, 0], scale: 1 },
      },
    ],
  };
}

const sceneEl = $("hero-scene");
const sceneHandle = RendrixScene.createScene(sceneEl, buildHeroScene(currentEnv, angle));

// Interactive 3D raycast picking on click!
const pickReadout = $("pick-readout");
sceneEl.addEventListener("click", (ev) => {
  const hit = sceneHandle.pick(ev.clientX, ev.clientY);
  if (hit) {
    const [px, py, pz] = hit.point.map((v) => v.toFixed(2));
    pickReadout.textContent = `Hit: ${hit.name || `Mesh #${hit.mesh}`} @ (${px}, ${py}, ${pz})`;
    pickReadout.animate(
      [{ transform: "scale(1)" }, { transform: "scale(1.05)" }, { transform: "scale(1)" }],
      { duration: 380, easing: "spring(bouncy)" }
    );
  } else {
    pickReadout.textContent = "Missed — click any 3D mesh to raycast";
  }
});

// Environment switcher
const envTabs = $("env-tabs");
envTabs.addEventListener("click", (ev) => {
  const btn = (ev.target as HTMLElement).closest("[data-env]") as HTMLElement | null;
  if (!btn) return;
  currentEnv = btn.getAttribute("data-env") as EnvMode;
  for (const b of Array.from(envTabs.querySelectorAll(".env-btn"))) b.classList.toggle("active", b === btn);
  sceneHandle.update(buildHeroScene(currentEnv, angle));
});

// ---------------------------------------------------------------------------
// 2. Studio-Grade GPU Element Shaders (`rendrix.gfx.presets`)
// ---------------------------------------------------------------------------
const liquidHero = gfx.presets.liquidGlass({
  blur: 18,
  tint: "rgba(12, 18, 38, 0.24)",
  accent: "rgba(125, 211, 252, 1.0)",
  refraction: 22,
  dispersion: 5.5,
  bevel: 28,
  vibrancy: 1.42,
  specular: 1.15,
});

const liquidNav = gfx.presets.liquidGlass({
  blur: 14,
  tint: "rgba(10, 15, 32, 0.30)",
  accent: "rgba(167, 139, 250, 1.0)",
  refraction: 16,
  dispersion: 4.0,
  bevel: 20,
  vibrancy: 1.35,
  specular: 1.0,
});

const holoShader = gfx.presets.holographic({ intensity: 0.52, speed: 0.4, scale: 2.2, sparkle: 0.26 });
const spotShader = gfx.presets.spotlight({ color: "#60a5fa", radius: 240, intensity: 0.26, borderBoost: 0.95 });
const auroraShader = gfx.presets.aurora({ colorA: "#091026", colorB: "#10b981", colorC: "#6366f1", speed: 0.35, intensity: 0.55 });
const meshShader = gfx.presets.meshGradient({ color1: "#141132", color2: "#312e81", color3: "#0e7490", color4: "#86198f", speed: 0.28, grain: 0.022 });

const fxNav = liquidNav.apply($("glass-nav"));
const fxLeft = liquidHero.apply($("glass-left"));
const fxRight = liquidHero.apply($("glass-right"));
const fxDock = liquidNav.apply($("glass-dock"));

holoShader.apply($("card-holo"));
spotShader.apply($("card-spot"));
auroraShader.apply($("card-aurora"));
meshShader.apply($("card-mesh"));

// Live optical sliders update Liquid Glass uniforms in real time!
const ctrlRefract = $<HTMLInputElement>("ctrl-refract");
const ctrlDisp = $<HTMLInputElement>("ctrl-disp");
const valRefract = $("val-refract");
const valDisp = $("val-disp");

function updateGlassUniforms() {
  const r = Number(ctrlRefract.value);
  const d = Number(ctrlDisp.value);
  valRefract.textContent = `${r}px`;
  valDisp.textContent = `${d.toFixed(1)}px`;
  fxLeft.set({ uniforms: { refraction: r, dispersion: d } });
  fxRight.set({ uniforms: { refraction: r, dispersion: d } });
  fxNav.set({ uniforms: { refraction: r * 0.72, dispersion: d * 0.72 } });
  fxDock.set({ uniforms: { refraction: r * 0.72, dispersion: d * 0.72 } });
}
ctrlRefract.addEventListener("input", updateGlassUniforms);
ctrlDisp.addEventListener("input", updateGlassUniforms);

// ---------------------------------------------------------------------------
// 3. Native Rust WAAPI (`el.animate()`) with Physics `spring()` & `linear()`
// ---------------------------------------------------------------------------
const orbBouncy = $("orb-bouncy");
const orbSnappy = $("orb-snappy");
const orbLinear = $("orb-linear");

let forward = true;
function triggerSpringBurst() {
  const x0 = forward ? "0px" : "220px";
  const x1 = forward ? "220px" : "0px";
  forward = !forward;
  orbBouncy.animate(
    [{ transform: `translateX(${x0}) scale(0.9)` }, { transform: `translateX(${x1}) scale(1.12)` }],
    { duration: 920, easing: "spring(bouncy)", fill: "forwards" }
  );
  orbSnappy.animate(
    [{ transform: `translateX(${x0})` }, { transform: `translateX(${x1})` }],
    { duration: 680, easing: "spring(snappy)", fill: "forwards" }
  );
  orbLinear.animate(
    [{ transform: `translateX(${x0})` }, { transform: `translateX(${x1})` }],
    { duration: 800, easing: "linear(0, 0.35 20%, 1.12 65%, 0.97 85%, 1)", fill: "forwards" }
  );
}
$("btn-spring").addEventListener("click", triggerSpringBurst);
// Start the orbs at an expressive staggered pose for immediate visual energy!
orbBouncy.animate(
  [{ transform: "translateX(0px)" }, { transform: "translateX(198px)" }],
  { duration: 950, easing: "spring(bouncy)", fill: "forwards" }
);
orbSnappy.animate(
  [{ transform: "translateX(0px)" }, { transform: "translateX(156px)" }],
  { duration: 760, easing: "spring(snappy)", fill: "forwards" }
);
orbLinear.animate(
  [{ transform: "translateX(0px)" }, { transform: "translateX(218px)" }],
  { duration: 840, easing: "linear(0, 0.38 22%, 1.12 66%, 1)", fill: "forwards" }
);

// ---------------------------------------------------------------------------
// 4. GPU Canvas 2D Vector Lab (`Path2D(svg)` + `addPath` + `setLineDash`)
// ---------------------------------------------------------------------------
const vecCanvas = $<HTMLCanvasElement>("vector-canvas");
const ctx = vecCanvas.getContext("2d")!;

function drawVectorCanvas() {
  const W = vecCanvas.width;
  const H = vecCanvas.height;
  ctx.clearRect(0, 0, W, H);

  // Background rounded plate
  const bgGrad = ctx.createLinearGradient(0, 0, W, H);
  bgGrad.addColorStop(0, "rgba(15, 23, 42, 0.92)");
  bgGrad.addColorStop(1, "rgba(30, 27, 75, 0.88)");
  ctx.fillStyle = bgGrad;
  ctx.beginPath();
  ctx.roundRect(8, 8, W - 16, H - 16, 26);
  ctx.fill();

  // Dashed orbital rings (`setLineDash` + `lineDashOffset`)
  ctx.save();
  ctx.strokeStyle = "rgba(56, 189, 248, 0.65)";
  ctx.lineWidth = 3.5;
  ctx.lineCap = "round";
  ctx.setLineDash([16, 10]);
  ctx.lineDashOffset = 4;
  ctx.beginPath();
  ctx.arc(W / 2, H / 2, 78, 0, Math.PI * 2);
  ctx.stroke();

  ctx.strokeStyle = "rgba(244, 114, 182, 0.72)";
  ctx.lineWidth = 2.5;
  ctx.setLineDash([8, 8]);
  ctx.lineDashOffset = 12;
  ctx.beginPath();
  ctx.arc(W / 2, H / 2, 56, 0, Math.PI * 2);
  ctx.stroke();
  ctx.restore();

  // SVG Path2D star + diamond combined with `addPath`!
  const star = new Path2D("M116 42 L134 94 L188 94 L144 126 L160 178 L116 146 L72 178 L88 126 L44 94 L98 94 Z");
  const core = new Path2D("M116 88 A28 28 0 1 1 88 116 A28 28 0 0 1 116 88 Z");
  const emblem = new Path2D();
  emblem.addPath(star);

  const starGrad = ctx.createLinearGradient(50, 40, 180, 180);
  starGrad.addColorStop(0, "#38bdf8");
  starGrad.addColorStop(0.5, "#818cf8");
  starGrad.addColorStop(1, "#f472b6");

  ctx.save();
  ctx.shadowColor = "rgba(99, 102, 241, 0.75)";
  ctx.shadowBlur = 16;
  ctx.fillStyle = starGrad;
  ctx.fill(emblem);
  ctx.restore();

  ctx.fillStyle = "#0b1024";
  ctx.fill(core);

  ctx.strokeStyle = "#e0f2fe";
  ctx.lineWidth = 3;
  ctx.stroke(core);
}
drawVectorCanvas();

// ---------------------------------------------------------------------------
// 5. Native Top-Layer Modal `<dialog>`
// ---------------------------------------------------------------------------
const studioDialog = $<HTMLDialogElement>("studio-dialog");
$("btn-modal").addEventListener("click", () => {
  if (!studioDialog.open) studioDialog.showModal();
});
studioDialog.addEventListener("click", (ev) => {
  if (ev.target === studioDialog) studioDialog.close("backdrop");
});

// ---------------------------------------------------------------------------
// 6. Ready & Status Telemetry
// ---------------------------------------------------------------------------
const statusEl = $("status");
Promise.all([
  liquidHero.ready,
  liquidNav.ready,
  holoShader.ready,
  spotShader.ready,
  auroraShader.ready,
  meshShader.ready,
]).then(() => {
  const info = gfx.adapter;
  const backend = info ? info.backend.toUpperCase() : "GPU";
  $("gpu-badge").textContent = backend;
  statusEl.textContent = `ready · ${backend} · 0 errors`;
}).catch((err: Error) => {
  statusEl.textContent = `shader err: ${err.message}`;
});
