import type { RendrixSceneDesc } from "rendrix";

const canvas = document.getElementById("scene") as HTMLCanvasElement;
const speed = document.getElementById("speed") as HTMLInputElement;
const readout = document.getElementById("readout") as HTMLOutputElement;

type Colour = [number, number, number, number];
type Vector = [number, number, number];
const RED: Colour = [0.78, 0.16, 0.12, 1], YELLOW: Colour = [0.95, 0.68, 0.12, 1], BLUE: Colour = [0.12, 0.3, 0.6, 1], GREEN: Colour = [0.16, 0.45, 0.3, 1], WOOD: Colour = [0.8, 0.66, 0.48, 1];

const block = (color: Colour, position: Vector, scale: Vector, turn = 0) => ({
  geo: { kind: "box" as const, size: 1 },
  material: { color, metal: 0, rough: 0.7, cull: "back" as const },
  transform: { pos: position, scale, rotEulerDeg: [0, turn, 0] as Vector },
});

const desc: RendrixSceneDesc = {
  background: [0.91, 0.886, 0.84, 1],
  camera: { fovY: 32, position: [0, 3, 8], lookAt: [0, 0.75, 0] },
  meshes: [
    block(WOOD, [0, -0.1, 0], [4.4, 0.2, 3.2]),
    block(BLUE, [-0.9, 0.6, 0], [0.7, 1.2, 0.7]),
    block(BLUE, [0.9, 0.6, 0], [0.7, 1.2, 0.7]),
    block(RED, [0, 1.4, 0], [2.7, 0.4, 0.8]),
    block(YELLOW, [0, 1.95, 0], [0.7, 0.7, 0.7], 32),
    block(GREEN, [-1.5, 0.25, 1.05], [0.5, 0.5, 0.5], 18),
    { geo: { kind: "sphere", size: 0.4 }, material: { color: YELLOW, metal: 0, rough: 0.35 }, transform: { pos: [0.7, 0.4, 1.05] } },
  ],
  lights: [
    { kind: "dir", dir: [-0.5, -1, -0.6], color: [1, 0.97, 0.9], intensity: 0.75 },
    { kind: "ambient", color: [0.55, 0.57, 0.62], intensity: 0.7 },
  ],
};

function fit(): void {
  canvas.width = Math.round(innerWidth * devicePixelRatio);
  canvas.height = Math.round(innerHeight * devicePixelRatio);
}
fit();
addEventListener("resize", fit);
const scene = RendrixScene.createScene(canvas, desc);

speed.addEventListener("input", () => { readout.textContent = `${speed.value}°/s`; });

let angle = 35;
let dragging = false;
canvas.addEventListener("pointerdown", () => { dragging = true; });
addEventListener("pointerup", () => { dragging = false; });
addEventListener("pointermove", (event) => { if (dragging) angle -= event.movementX * 0.4; });

let last: number | undefined;
function frame(now: number): void {
  if (!dragging) angle += ((now - (last ?? now)) / 1000) * speed.valueAsNumber;
  last = now;
  const turn = (angle * Math.PI) / 180;
  scene.desc.camera = { ...desc.camera, position: [Math.sin(turn) * 8, 3.2, Math.cos(turn) * 8] };
  scene.update(scene.desc);
  requestAnimationFrame(frame);
}
requestAnimationFrame(frame);
