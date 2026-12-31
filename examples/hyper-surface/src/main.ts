import { gfx } from "rendrix";

// 1. Paint a vibrant GPU Canvas 2D backdrop using CanvasPattern + ctx.filter
const bg = document.getElementById("bg") as HTMLCanvasElement;
const ctx = bg.getContext("2d")!;

// Offscreen 32x32 geometric micro-grid tile for ctx.createPattern
const tile = document.createElement("canvas");
tile.width = 32;
tile.height = 32;
const tctx = tile.getContext("2d")!;
tctx.fillStyle = "#070b14";
tctx.fillRect(0, 0, 32, 32);
tctx.strokeStyle = "rgba(148, 163, 184, 0.14)";
tctx.lineWidth = 1;
tctx.strokeRect(0.5, 0.5, 31, 31);
tctx.fillStyle = "rgba(56, 189, 248, 0.26)";
tctx.fillRect(0, 0, 2, 2);

const gridPattern = ctx.createPattern(tile, "repeat")!;

function drawBackdrop(filterSpec: string) {
  ctx.save();
  ctx.filter = "none";
  ctx.fillStyle = gridPattern;
  ctx.fillRect(0, 0, 960, 640);

  ctx.filter = filterSpec;
  const orbs: Array<[number, number, number, string, string]> = [
    [260, 240, 230, "rgba(56, 189, 248, 0.92)", "rgba(56, 189, 248, 0)"],
    [520, 390, 260, "rgba(168, 85, 247, 0.88)", "rgba(168, 85, 247, 0)"],
    [760, 170, 200, "rgba(244, 114, 182, 0.82)", "rgba(244, 114, 182, 0)"],
    [160, 500, 190, "rgba(52, 211, 153, 0.75)", "rgba(52, 211, 153, 0)"],
  ];
  for (const [x, y, r, c0, c1] of orbs) {
    const g = ctx.createRadialGradient(x, y, 10, x, y, r);
    g.addColorStop(0, c0);
    g.addColorStop(1, c1);
    ctx.fillStyle = g;
    ctx.fillRect(x - r, y - r, r * 2, r * 2);
  }

  // Crisp diagonal light beams to make chromatic backdrop refraction unmistakable
  ctx.strokeStyle = "rgba(255, 255, 255, 0.24)";
  ctx.lineWidth = 3;
  for (let i = -2; i < 9; i++) {
    ctx.beginPath();
    ctx.moveTo(i * 140, 0);
    ctx.lineTo(i * 140 + 260, 640);
    ctx.stroke();
  }
  ctx.restore();
}

const filters = [
  "saturate(1.25) brightness(1.05)",
  "hue-rotate(90deg) saturate(1.4)",
  "hue-rotate(200deg) contrast(1.15)",
  "sepia(0.6) brightness(1.1)",
];
let filterIndex = 0;
drawBackdrop(filters[filterIndex]);

// Mini Canvas 2D card showing pattern transform + ctx.filter comparison
const mini = document.getElementById("mini-canvas") as HTMLCanvasElement;
const mctx = mini.getContext("2d")!;
const checker = document.createElement("canvas");
checker.width = 16;
checker.height = 16;
const cctx = checker.getContext("2d")!;
cctx.fillStyle = "#0ea5e9";
cctx.fillRect(0, 0, 8, 8);
cctx.fillRect(8, 8, 8, 8);
cctx.fillStyle = "#6366f1";
cctx.fillRect(8, 0, 8, 8);
cctx.fillRect(0, 8, 8, 8);
const pat = mctx.createPattern(checker, "repeat")!;
pat.setTransform({ a: 1.2, b: 0.25, c: -0.25, d: 1.2, e: 0, f: 0 });
mctx.fillStyle = pat;
mctx.fillRect(0, 0, 130, 92);
mctx.save();
mctx.filter = "hue-rotate(150deg) brightness(1.15)";
mctx.fillStyle = pat;
mctx.fillRect(130, 0, 130, 92);
mctx.restore();

// 2. Hero Card: Custom WGSL Chromatic Optical Lens using sampleBackdrop(uv) + in.pointer!
const lensShader = gfx.createShader({
  label: "chromatic-optical-lens",
  uniforms: { dispersion: 0.018, tint: "#0f172a" },
  backdrop: true,
  animate: false,
  code: `
    fn effect(in: EffectInput) -> vec4f {
      let hasPtr = in.pointerUv.x > -100.0;
      let focus = select(vec2f(0.32, 0.38), in.pointerUv, hasPtr);
      let delta = in.uv - focus;
      let dist = length(delta);
      let pinch = 1.0 + in.pointerDown * 0.65;
      let bend = delta * exp(-dist * 3.2) * 0.12 * pinch;
      let disp = u.dispersion * (0.4 + dist * 1.4) * pinch;

      let r = sampleBackdrop(in.uv - bend + vec2f(disp, 0.0)).r;
      let g = sampleBackdrop(in.uv - bend).g;
      let b = sampleBackdrop(in.uv - bend - vec2f(disp, 0.0)).b;
      let glass = vec3f(r, g, b) * 0.78 + u.tint.rgb * 0.22;

      // Cursor-tracked specular glow + subtle rim
      let spec = exp(-dist * 4.5) * (0.28 + 0.18 * in.pointerDown);
      let edge = smoothstep(0.46, 0.50, max(abs(in.uv.x - 0.5), abs(in.uv.y - 0.5)));
      let bgCol = glass + vec3f(0.48, 0.82, 1.0) * (spec + edge * 0.22);

      // Composite crisp foreground DOM content over the refracted optical backdrop
      let fg = sampleContent(in.uv);
      let rgb = fg.rgb + bgCol * (1.0 - fg.a);
      return vec4f(rgb, 1.0);
    }
  `,
});

const lensCard = document.getElementById("lens-card")!;
const lensFx = lensShader.apply(lensCard);

// 3. Holographic Card: Multi-Shader Chaining (append: true)
const holoSheen = gfx.createShader({
  label: "holo-sheen",
  animate: false,
  code: `
    fn effect(in: EffectInput) -> vec4f {
      let c = sampleContent(in.uv);
      let focus = select(vec2f(0.7, 0.3), in.pointerUv, in.pointerUv.x > -100.0);
      let d = length(in.uv - focus);
      let phase = (in.uv.x + in.uv.y) * 5.0 + d * 4.0;
      let irid = 0.5 + 0.5 * cos(phase + vec3f(0.0, 2.1, 4.2));
      let glow = exp(-d * 3.0) * 0.28;
      let rgb = c.rgb + irid * glow * c.a;
      return vec4f(rgb, c.a);
    }
  `,
});

const edgeCrisp = gfx.createShader({
  label: "chromatic-rim",
  animate: false,
  code: `
    fn effect(in: EffectInput) -> vec4f {
      let c = sampleContent(in.uv);
      let border = smoothstep(0.43, 0.495, max(abs(in.uv.x - 0.5), abs(in.uv.y - 0.5)));
      let rim = vec3f(0.22, 0.75, 0.98) * border * 0.35;
      return vec4f(c.rgb + rim * c.a, c.a);
    }
  `,
});

const holoCard = document.getElementById("holo-card")!;
holoSheen.apply(holoCard);
edgeCrisp.apply(holoCard, { append: true });

// 4. Interactive Spring Dock
const buttons = Array.from(document.querySelectorAll(".dock-btn"));
for (const btn of buttons) {
  btn.addEventListener("click", () => {
    const mode = btn.getAttribute("data-mode");
    for (const b of buttons) b.classList.remove("active");
    btn.classList.add("active");
    if (mode === "normal") {
      lensFx.set({ uniforms: { dispersion: 0.01 } });
    } else if (mode === "prism") {
      lensFx.set({ uniforms: { dispersion: 0.032 } });
    } else if (mode === "spring") {
      lensCard.classList.toggle("pulsed");
    } else if (mode === "filter") {
      filterIndex = (filterIndex + 1) % filters.length;
      drawBackdrop(filters[filterIndex]);
    }
  });
}
