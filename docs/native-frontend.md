# Native Frontend API (`frontend`)

The `frontend` standard module connects compiled Keel programs directly to the internal Rendrix
GPU rendering engine (`keel_frontend` native library). All functions carry Keel's `+io` effect—no
`+unsafe` is required in application code. Thread ownership, pointer borrowing, panic isolation,
and error propagation are enforced inside the runtime bridge.

## Window lifecycle and typed events

```keel
fn main() !Error {
  css := "body { background: #0f172a; color: #f8fafc; font-family: system-ui; }"
  win := frontend.window("Hello Keel", css, 640, 400)?
  count := 0
  while true {
    match win.step()? {
      Quit => break
      Draw => win.show(render(count))?
      Event(ev) => {
        if ev.handler == 1 {
          count += 1
          win.title("Count: {count}")?
        }
      }
    }
  }
  win.close()?
}
```

- `frontend.window(title, css, width, height)` / `frontend.window_in(title, css, assets_dir, width, height)` opens a native GPU window on the calling thread.
- `win.step()` returns `Step`: `Quit`, `Draw`, or `Event(Event)`.
- `Event` carries typed fields: `handler`, `kind`, `value`, `checked`, `key`, `code`, `data`, `name`, `target`, `x`, `y`, `dx`, `dy`, `width`, `height`, `button`, `ctrl`, `shift`, `alt`, `meta`, `repeat`, `time`, `dt`, `raw`, and `ev.field(name)` for submitted form fields.
- `win.show(node)` diffs the new `Node` tree against the live document, preserving element focus, scroll offsets, running animations, and GPU resources.
- `win.close()` releases the window and all engine resources cleanly.

## Declarative UI views (`Node`)

Builders: `element(tag)`, `text(s)`, `div()`, `span(s)`, `h1(s)`, `h2(s)`, `p(s)`,
`button(label, handler)`, `input(kind, value)`, `canvas(w, h)`, `dialog(modal)`,
`audio(src, playing)`, `video(src, playing)`.

Methods: `key`, `attr`, `id`, `class`, `style`, `html` (for inline SVG/markup), `on(kind, handler)`,
`on_flags(kind, handler, flags)`, `child`, `text_child`, `shader`, `drawing`, `scene`, `scene_json`.

Full CSS support is preserved: Flexbox, Grid, `@starting-style`, CSS variables, `corner-shape`
superellipses (`squircle`, `bevel`, `scoop`, `notch`), analytical shadows, Dual-Kawase backdrop
blur, HiDPI scaling, and top-layer `<dialog>` (`::backdrop`) and `popover` UI.

## Element shaders and all 8 built-in presets (`Shader`)

Every Rendrix shader preset is compiled from real WGSL files and exposed directly in Keel:

| Keel constructor | Preset name | Effect |
|---|---|---|
| `frontend.liquid_glass()` | `liquidGlass` | Snell's-law refraction, RGB dispersion, Dual-Kawase blur, Fresnel specular |
| `frontend.holographic()` | `holographic` | Pointer-reactive iridescent prismatic foil sheen |
| `frontend.spotlight()` | `spotlight` | Cursor-tracked radial glow with illuminated superellipse border |
| `frontend.aurora()` | `aurora` | Animated domain-warped aurora borealis ribbons |
| `frontend.mesh_gradient()` | `meshGradient` | 4-point animated organic mesh gradient with film grain |
| `frontend.chromatic_ripple()` | `chromaticRipple` | Pointer-driven chromatic ripple distortion |
| `frontend.neon_bloom()` | `neonBloom` | Multi-ring HDR emissive neon bleed outside border box |
| `frontend.crt()` | `crt` | Barrel-curved CRT scanlines, RGB aberration, and vignette |

Custom WGSL element shaders use `frontend.wgsl("fn effect(in: EffectInput) -> vec4f { ... }")`.
Configure uniforms and passes with `.num(name, v)`, `.vec(name, vals)`, `.color(name, css)`,
`.blur(radius)`, `.margin(px)`, and `.animate(on)`, then attach via `node.shader(s)`.

## Canvas 2D (`Canvas2d`) and SVG

Build GPU-accelerated 2D vector drawings with `c := frontend.canvas2d()`:
`clear_rect`, `fill_rect`, `stroke_rect`, `save`, `restore`, `fill_color`, `stroke_color`,
`fill_gradient`, `line_width`, `line_cap`, `line_dash`, `dash_offset`, `shadow`, `begin_path`,
`move_to`, `line_to`, `close_path`, `arc`, `path_svg` (SVG `Path2D`), `fill`, `stroke`, attached
with `canvas_node.drawing(c)`. Inline SVGs with 4×4 SSAA attach via `node.html("<svg ...>")`.

## 3D ACES PBR scenes and raycast picking (`Scene`, `Material`)

Construct 3D PBR scenes with `s := frontend.scene()`:
`s.camera(...)`, `s.background(...)`, `s.environment(preset, intensity, skybox)`, `s.tonemap("aces")`,
`s.dir_light(...)`, and `s.mesh(name, kind, mat, px, py, pz, rx, ry, rz, scale)` with procedural
geometries (`torusKnot`, `torus`, `sphere`, `icosahedron`, `capsule`, `cone`, `cylinder`, `box`,
`plane`), metallic/roughness PBR, clearcoat, Fresnel rim glow, IBL, and shadow maps. Attach with
`el.scene(s)` on a `<rendrix-scene>` element and raycast with `hits := win.pick("#hero-scene", ev.x, ev.y)?`.

## Animations and spring physics

Trigger native Rust WAAPI animations with damped harmonic oscillator physics and CSS Easing 2:

```keel
win.animate("#orb", "transform: translateX(0px)", "transform: translateX(200px)", 920.0, "spring(bouncy)")?
win.animate("#orb", "transform: translateX(0px)", "transform: translateX(200px)", 800.0, "linear(0, 0.35 20%, 1.12 65%, 1)")?
```

## GPU resources, desktop services, and media

- **GPU compute & buffers:** `frontend.gpu_adapter()`, `frontend.gpu_device()`,
  `frontend.gpu_buffer(dev, size, usage)`, `frontend.gpu_device_destroy(dev)`, `frontend.gpu_stats()`,
  and `win.stats()` for deterministic resource lifecycle verification.
- **Desktop:** `win.title(s)`, `frontend.clipboard_read()`, `frontend.clipboard_write(s)`, and
  low-level `frontend.call(op, args_json)` for window commands, trays, shortcuts, notifications,
  and WebGPU compute pipelines.
- **Audio & video:** native `<audio>` and `<video>` elements via `frontend.audio(src, playing)` /
  `frontend.video(src, playing)` backed by `rendrix-media` (MP3, FLAC, Ogg Vorbis, AAC/MP4, WAV,
  and H.264 video decoding).
