// Rendrix 3D showcase: software CPU fallback canvas + full GPU HDR PBR scene.
import type { RendrixSceneDesc } from "rendrix";

const canvas = document.getElementById("scene") as HTMLCanvasElement;
const status = document.getElementById("status") as HTMLParagraphElement;

// CPU software fallback on a plain <canvas>.
const desc: RendrixSceneDesc = Rendrix3D.createBoxScene({
  color: [0.25, 0.55, 1, 1],
  fovY: 40,
  camPos: [0, 0, 6],
  size: 2.2,
});
const scene = RendrixScene.createScene(canvas, desc);

// Full GPU HDR PBR scene on <canvas data-3d>: 4x MSAA, procedural sky + IBL,
// normal-mapped tiled floor, soft PCF shadows, clearcoat, metallic torus, and bloom.
const tiles = Rendrix3D.createProceduralTexture("tiles", {
  size: 128,
  cells: 4,
  colorA: [215, 220, 230],
  colorB: [48, 56, 72],
  bumpStrength: 4.0,
});
RendrixScene.setTexture(1, tiles.albedo, tiles.width, tiles.height);
RendrixScene.setTexture(2, tiles.normal, tiles.width, tiles.height);
RendrixScene.setTexture(3, tiles.metallicRoughness, tiles.width, tiles.height);

const gpuCanvas = document.getElementById("scene-gpu") as HTMLCanvasElement;
const gpuDesc: RendrixSceneDesc = {
  camera: { fovY: 42, position: [0, 2.3, 5.2], lookAt: [0, 0.7, 0] },
  environment: "sunset",
  shadows: { enabled: true, mapSize: 1024, radius: 1.8, point: true },
  fog: { mode: "exp2", color: [0.9, 0.48, 0.28], density: 0.025 },
  post: {
    toneMapping: "aces",
    exposure: 1.05,
    msaa: 4,
    bloom: { enabled: true, threshold: 1.0, intensity: 0.45, radius: 1.1 },
    vignette: 0.22,
  },
  meshes: [
    {
      name: "Floor",
      geo: { kind: "plane" },
      material: { color: [0.95, 0.95, 0.98, 1], textureId: 1, normalMap: 2, metallicRoughnessMap: 3, uvScale: [6, 6] },
      transform: { pos: [0, 0, 0], rotEulerDeg: [-90, 0, 0], scale: [14, 14, 1] },
    },
    {
      name: "Gold Torus",
      geo: { kind: "torus", radius: 0.7, tube: 0.2 },
      material: { color: [1.0, 0.82, 0.42, 1], metal: 1.0, rough: 0.16, cull: "back" },
      transform: { pos: [-1.05, 0.95, 0], rotEulerDeg: [35, 0, 15] },
    },
    {
      name: "Clearcoat Sphere",
      geo: { kind: "sphere" },
      material: { color: [0.82, 0.12, 0.16, 1], metal: 0.05, rough: 0.2, clearcoat: 1.0, clearcoatRoughness: 0.04, cull: "back" },
      transform: { pos: [1.05, 0.65, 0.2], scale: 1.3 },
    },
    {
      name: "Glowing Crystal",
      geo: { kind: "icosphere", subdivisions: 1 },
      material: { color: [0.4, 0.9, 1.0, 1], emissive: [0.4, 1.5, 2.8], rough: 0.15, cull: "back" },
      transform: { pos: [0, 1.35, -0.5], scale: 0.55 },
    },
  ],
  lights: [
    { kind: "dir", dir: [-0.55, -0.6, -0.58], color: [1.0, 0.78, 0.56], intensity: 2.0 },
    { kind: "point", pos: [0, 1.5, -0.5], color: [0.35, 0.85, 1.0], intensity: 2.4, range: 8 },
  ],
};
const gpuScene = RendrixScene.createScene(gpuCanvas, gpuDesc);

function frame(t: number): void {
  const angle = ((t / 1000) * 45) % 360;
  const current = scene.desc;
  const mesh = current.meshes?.[0];
  if (mesh?.transform) {
    mesh.transform.rotEulerDeg = [25, angle, 0] as [number, number, number];
    scene.update(current);
  }
  gpuScene.setMeshTransform(1, { pos: [-1.05, 0.95, 0], rotEulerDeg: [35, -angle, 15] });
  gpuScene.setMeshTransform(3, { pos: [0, 1.35 + Math.sin(t / 600) * 0.12, -0.5], rotEulerDeg: [angle * 0.5, angle, 0], scale: 0.55 });
  status.textContent = `cube ${angle.toFixed(0)}° · ${scene.desc.meshes?.length ?? 0} CPU mesh · ${gpuScene.desc.meshes?.length ?? 0} GPU HDR PBR meshes`;
  requestAnimationFrame(frame);
}

requestAnimationFrame(frame);
console.log("3d app mounted");
