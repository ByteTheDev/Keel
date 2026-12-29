import type { RendrixSceneDesc, RendrixSceneEnvironmentPreset, RendrixSceneTransform } from "rendrix";

const canvas = document.getElementById("scene") as HTMLCanvasElement;
const envSelect = document.getElementById("env") as HTMLSelectElement;
const speedInput = document.getElementById("speed") as HTMLInputElement;
const readout = document.getElementById("readout") as HTMLOutputElement;
const bloomInput = document.getElementById("bloom") as HTMLInputElement;
const pickLabel = document.getElementById("pick") as HTMLSpanElement;

// Generate procedural PBR tile maps (albedo + tangent-space normal + metallicRoughness).
const floorTex = Rendrix3D.createProceduralTexture("tiles", {
  size: 256,
  cells: 4,
  colorA: [168, 176, 190],
  colorB: [42, 48, 62],
  groutWidth: 0.04,
  bumpStrength: 4.0,
});
RendrixScene.setTexture(1, floorTex.albedo, floorTex.width, floorTex.height);
RendrixScene.setTexture(2, floorTex.normal, floorTex.width, floorTex.height);
RendrixScene.setTexture(3, floorTex.metallicRoughness, floorTex.width, floorTex.height);

const metalTex = Rendrix3D.createProceduralTexture("brushedMetal", {
  size: 256,
  colorA: [242, 202, 114],
  bumpStrength: 0.55,
});
RendrixScene.setTexture(4, metalTex.albedo, metalTex.width, metalTex.height);
RendrixScene.setTexture(5, metalTex.normal, metalTex.width, metalTex.height);
RendrixScene.setTexture(6, metalTex.metallicRoughness, metalTex.width, metalTex.height);

// Register a custom WGSL holographic shader for the floating energy core.
RendrixScene.registerShader(
  1,
  `
fn fs_custom(in: VSOut, front_facing: bool) -> vec4<f32> {
    var n = normalize(in.normal);
    if (!front_facing) { n = -n; }
    let v = normalize(frame.cam_pos.xyz - in.world);
    let fresnel = pow(1.0 - max(dot(n, v), 0.0), 2.4);
    let t = frame.cam_pos.w;
    let band = 0.5 + 0.5 * sin(in.world.y * 14.0 - t * 4.0);
    let base = mesh.user_u[0].rgb;
    let rim = mesh.user_u[1].rgb;
    let col = mix(base * (0.45 + 0.55 * band), rim * 2.4, fresnel);
    return vec4<f32>(apply_fog(col, in.world), 1.0);
}
`,
);

// Build 32 instanced floating satellites drawn in a single GPU draw call.
const ORBIT_COUNT = 32;
function makeSatellites(time: number): RendrixSceneTransform[] {
  const out: RendrixSceneTransform[] = [];
  for (let i = 0; i < ORBIT_COUNT; i++) {
    const a = (i / ORBIT_COUNT) * Math.PI * 2 + time * 0.45;
    const r = 3.1 + Math.sin(i * 1.7 + time * 1.2) * 0.35;
    const y = 1.45 + Math.sin(i * 0.9 + time * 1.6) * 0.45;
    out.push({
      pos: [Math.cos(a) * r, y, Math.sin(a) * r],
      rotEulerDeg: [time * 40 + i * 23, time * 55 + i * 31, i * 17],
      scale: 0.13 + (i % 3) * 0.03,
    });
  }
  return out;
}

const desc: RendrixSceneDesc = {
  camera: { fovY: 42, near: 0.1, far: 160, position: [4.6, 2.7, 6.2], lookAt: [0, 1.0, 0] },
  environment: "daylight",
  shadows: { enabled: true, cascades: 3, mapSize: 2048, bias: 0.0012, radius: 1.8, point: true, spot: true },
  fog: { mode: "exp2", color: [0.68, 0.82, 0.96], density: 0.013 },
  post: {
    toneMapping: "aces",
    exposure: 0.94,
    msaa: 4,
    bloom: { enabled: true, threshold: 1.25, intensity: 0.36, radius: 1.15 },
    ssao: { enabled: true, radius: 0.48, intensity: 1.1, bias: 0.025 },
    vignette: 0.24,
    saturation: 1.08,
    contrast: 1.04,
  },
  lights: [
    { kind: "dir", dir: [-0.48, -0.76, -0.44], color: [1.0, 0.95, 0.86], intensity: 2.2 },
    { kind: "point", pos: [0, 1.55, 0], color: [0.25, 0.8, 1.0], intensity: 2.6, range: 9 },
    { kind: "spot", pos: [-3.8, 4.4, 3.2], dir: [0.6, -0.8, -0.5], color: [1.0, 0.76, 0.52], intensity: 1.8, range: 16, innerConeDeg: 16, outerConeDeg: 34 },
  ],
  meshes: [
    {
      name: "Tiled Plaza Floor",
      geo: { kind: "plane" },
      material: {
        color: [0.95, 0.96, 0.98, 1],
        textureId: 1,
        normalMap: 2,
        normalScale: 1.1,
        metallicRoughnessMap: 3,
        metal: 0.1,
        rough: 0.85,
        uvScale: [10, 10],
        cull: "none",
      },
      transform: { pos: [0, 0, 0], rotEulerDeg: [-90, 0, 0], scale: [28, 28, 1] },
    },
    {
      name: "Marble Pedestal",
      geo: { kind: "cylinder", radiusTop: 1.65, radiusBottom: 1.85, height: 0.36, segments: 48 },
      material: { color: [0.22, 0.25, 0.31, 1], metal: 0.15, rough: 0.28, clearcoat: 0.65, clearcoatRoughness: 0.08, cull: "back" },
      transform: { pos: [0, 0.18, 0] },
    },
    {
      name: "Centerpiece Rig",
      geo: { kind: "empty" },
      transform: { pos: [0, 1.45, 0] },
    },
    {
      name: "Brushed Gold Torus",
      parent: 2,
      geo: { kind: "torus", radius: 0.92, tube: 0.22, rings: 32, segments: 64 },
      material: {
        color: [1.0, 0.86, 0.55, 1],
        textureId: 4,
        normalMap: 5,
        normalScale: 0.8,
        metallicRoughnessMap: 6,
        metal: 1.0,
        rough: 0.24,
        cull: "back",
      },
      transform: { pos: [0, 0, 0], rotEulerDeg: [28, 0, 15] },
    },
    {
      name: "Holographic Energy Core",
      parent: 2,
      geo: { kind: "icosphere", subdivisions: 2 },
      material: {
        color: [0.45, 0.9, 1.0, 1],
        shaderId: 1,
        shaderUniforms: [
          [0.14, 0.55, 1.15, 1.0],
          [0.45, 1.35, 2.2, 1.0],
        ],
        cull: "back",
      },
      transform: { pos: [0, 0, 0], scale: 0.62 },
    },
    {
      name: "Clearcoat Crimson Sphere",
      geo: { kind: "sphere" },
      material: {
        color: [0.78, 0.09, 0.11, 1],
        metal: 0.08,
        rough: 0.22,
        clearcoat: 1.0,
        clearcoatRoughness: 0.04,
        cull: "back",
      },
      transform: { pos: [-2.15, 0.72, 1.25], scale: 1.44 },
    },
    {
      name: "Chrome Capsule Pillar",
      geo: { kind: "capsule", radius: 0.36, length: 0.9, segments: 36 },
      material: { color: [0.92, 0.94, 0.98, 1], metal: 1.0, rough: 0.06, cull: "back" },
      transform: { pos: [2.25, 0.82, -0.55], rotEulerDeg: [0, 0, -10] },
    },
    {
      name: "Refractive Crystal Orb",
      geo: { kind: "sphere" },
      material: {
        color: [0.92, 0.98, 1.0, 1],
        metal: 0.0,
        rough: 0.05,
        transmission: 0.92,
        ior: 1.52,
        thickness: 1.15,
        attenuationColor: [0.72, 0.94, 1.0],
        clearcoat: 1.0,
        clearcoatRoughness: 0.03,
        cull: "back",
      },
      transform: { pos: [1.65, 0.64, 1.75], scale: 1.28 },
    },
    {
      name: "Emerald Glass Cone",
      geo: { kind: "cone", radius: 0.58, height: 1.4, segments: 40 },
      material: {
        color: [0.14, 0.72, 0.56, 1],
        metal: 0.15,
        rough: 0.18,
        clearcoat: 0.85,
        clearcoatRoughness: 0.06,
        cull: "back",
      },
      transform: { pos: [0.25, 0.7, -2.2] },
    },
    {
      name: "Orbiting Satellites",
      geo: { kind: "box" },
      material: { color: [0.95, 0.78, 0.42, 1], metal: 0.85, rough: 0.22, emissive: [0.4, 0.25, 0.08], cull: "back" },
      instances: makeSatellites(0),
    },
  ],
};

function fit(): void {
  canvas.width = Math.round(innerWidth * devicePixelRatio);
  canvas.height = Math.round(innerHeight * devicePixelRatio);
}
fit();
addEventListener("resize", fit);

const scene = RendrixScene.createScene(canvas, desc);
const sparks = Rendrix3D.createParticleSystem(scene, {
  name: "Core Sparks",
  origin: [0, 1.35, 0],
  velocity: [0, 0.85, 0],
  gravity: [0, -0.18, 0],
  spread: 0.42,
  spawnRadius: 0.55,
  rate: 22,
  maxCount: 72,
  size: 0.055,
  lifeMin: 1.2,
  lifeMax: 2.6,
  color: [0.65, 0.95, 1.0, 1.0],
  emissive: [0.45, 1.35, 2.4],
  emissiveIntensity: 1.5,
  prewarm: 1.6,
});
const orbit = Rendrix3D.createOrbitController(scene, canvas, {
  target: [0, 1.05, 0],
  autoRotateSpeed: (14 * Math.PI) / 180,
  minDistance: 2.5,
  maxDistance: 24,
  minPitch: 0.06,
  maxPitch: 1.35,
});

const FOG_BY_ENV: Record<RendrixSceneEnvironmentPreset, [number, number, number]> = {
  daylight: [0.76, 0.85, 0.95],
  sunset: [0.9, 0.48, 0.28],
  city: [0.22, 0.11, 0.3],
  night: [0.06, 0.09, 0.18],
  studio: [0.78, 0.78, 0.79],
  none: [0.1, 0.1, 0.12],
};

envSelect.addEventListener("change", () => {
  const preset = envSelect.value as RendrixSceneEnvironmentPreset;
  scene.setEnvironment(preset);
  scene.setFog({ mode: "exp2", color: FOG_BY_ENV[preset], density: preset === "studio" ? 0.0 : 0.022 });
});

speedInput.addEventListener("input", () => {
  const deg = speedInput.valueAsNumber;
  readout.textContent = `${deg}°/s`;
  orbit.autoRotateSpeed = (deg * Math.PI) / 180;
});

bloomInput.addEventListener("change", () => {
  scene.setPost({
    ...(desc.post as object),
    bloom: { enabled: bloomInput.checked, threshold: 1.25, intensity: 0.36, radius: 1.15 },
  });
});

// Click-to-pick raycasting in Rust.
let downX = 0, downY = 0;
canvas.addEventListener("pointerdown", (e) => { downX = e.clientX; downY = e.clientY; });
canvas.addEventListener("pointerup", (e) => {
  if (Math.hypot(e.clientX - downX, e.clientY - downY) > 5) return;
  const hits = scene.raycastScreen(e.clientX, e.clientY, true);
  if (hits.length > 0) {
    const h = hits[0];
    pickLabel.textContent = `Picked: ${h.name ?? `Mesh #${h.meshIndex}`} (${h.distance.toFixed(2)}m)`;
  } else {
    pickLabel.textContent = "Picked: Sky";
  }
});

let last: number | undefined;
function frame(now: number): void {
  const dt = Math.min((now - (last ?? now)) / 1000, 0.05);
  last = now;
  const t = now / 1000;

  // Ultra-fast incremental GPU updates (zero geometry rebuild or buffer re-upload).
  orbit.update(dt);
  scene.setTime(t);
  scene.setMeshTransform(2, { pos: [0, 1.45 + Math.sin(t * 1.4) * 0.08, 0] });
  scene.setMeshTransform(3, { pos: [0, 0, 0], rotEulerDeg: [28 + Math.sin(t) * 10, t * 34, 15] });
  scene.setMeshTransform(4, { pos: [0, 0, 0], rotEulerDeg: [t * 25, -t * 50, t * 18], scale: 0.62 });
  scene.setInstances(9, makeSatellites(t));
  sparks.update(dt);

  requestAnimationFrame(frame);
}
requestAnimationFrame(frame);
