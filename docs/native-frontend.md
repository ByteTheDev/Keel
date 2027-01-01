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
`fill_linear_gradient` / `fill_radial_gradient` with `color_stop`, `line_width`, `line_cap`, `line_dash`, `shadow`, `begin_path`,
`move_to`, `line_to`, `close_path`, `arc`, `path_svg` (SVG `Path2D`), `fill`, `stroke`, attached
with `canvas_node.drawing(c)`. Inline SVGs with 4×4 SSAA attach via `node.html("<svg ...>")`.

## 3D scenes (`Scene`, `Mesh`, `Material`)

Build a scene, attach it with `el.scene(s)` to a `<rendrix-scene>` element, and put ordinary
elements over it: page content painted after the scene covers it.

```keel
s := frontend.scene()
s.camera(38.0, 0.0, 1.6, 8.0, 0.0, 1.0, 0.0)      // field of view, position, looked-at point
s.environment("goldenhour", 1.0, true)            // sky, clouds, sun and the light they give
s.orbit(4.0)                                      // drag to turn, scroll to zoom, 4 degrees a second
s.shadows(true)

glass := frontend.material_css("#ffffff")
glass.pbr(0.0, 0.0)
glass.glass(2.1, 0.7, 2.0)                        // refraction, thickness, dispersion
gem := frontend.mesh("gem")
gem.name("Diamond")
gem.material(glass)
gem.at(0.0, 1.0, 0.0)
gem.spin(0.0, 24.0, 0.0)
s.add(gem)

s.tonemap("agx")
s.bloom(0.35, 1.1, 6)
```

**Meshes.** `frontend.mesh(kind)` takes `box`, `roundedBox`, `sphere`, `icosphere`, `icosahedron`, `torus`,
`torusKnot`, `capsule`, `cone`, `cylinder`, `plane`, `gem`, `ocean` or `terrain`;
`frontend.text3d(words, size, depth)` makes solid letters. Place one with `at`, `turn` and `scale`, and shape it with
`size([..])` and `geo(key, number)`. `copy_at` adds instances, drawn in one call. The older
`s.mesh(name, kind, mat, px, py, pz, rx, ry, rz, scale)` does the common case in one line.

**Motion.** `spin`, `float`, `sway`, `pulse`, `orbit` and `phase` run in the engine. The program does
nothing per frame. Water, clouds, particles and a turning camera move the same way. All of it
stops when the scene is hidden, or when the system asks for reduced motion.

**Materials.** `pbr(metal, rough)`, `clearcoat`, `rim`, `emissive`, `transmission`, `glass`,
`iridescence` (oil and soap film), `sheen` (velvet), `subsurface` (wax and skin), `anisotropy`
(brushed metal), `mirror` (reflects the rest of the scene), and the moving or procedural surfaces
`water`, `wet` and `snowline`. `num(key, v)` and `texture(slot, file)` set anything else.

**Sky.** The presets `atmosphere`, `cloudy`, `goldenhour`, `aurora` and `starfield` are computed, with no image
files. Adjust them with `sun(elevation, azimuth)`, `sunlight`, `clouds(amount, speed)`, `stars` and `aurora`.
The sun lights the scene unless `sunlight(0.0)` turns that off.

**Camera.** `orbit(degrees)` lets people drag, scroll and pinch, with inertia; `orbit_within` adds limits for
distance and angle. `camera_sway` drifts slowly, `view_distance` sets how far you see.

**Air and particles.** `light_shafts(density, intensity, color)` makes light visible in the air.
`particles(name)` takes `dust`, `embers`, `fireflies`, `snow`, `rain`, `sparks` or `galaxy`, and
`emitter(spec)` sets `count`, `pos`, `extent`, `velocity`, `gravity`, `size`, `lifetime`, `turbulence`, `color` and more.

**Lens.** `bloom`, `depth_of_field(blur, focus)`, `lens(flare, aberration, grain)`,
`grade(exposure, contrast, saturation)` and `ambient_occlusion`.

**Live changes.** Showing a new view updates what changed and keeps the scene's clock and the angle the
user chose. For changes outside the view use `win.set_camera`, `set_mesh_transform`,
`set_mesh_material`, `set_mesh_motion`, `set_light`, `set_environment`, `set_post`, `set_fog`,
`set_volumetrics`, `set_particles` and `add_shape`.

Raycast with `hits := win.pick("#hero-scene", ev.x, ev.y)?`. A misspelt preset, or an unknown setting of
motion, particles, light shafts or camera controls, is reported by `win.errors()`.

Reflections (`mirror`, `wet`) show only what is on the screen, and fall back to the sky elsewhere.
On very dense displays, scenes with these effects are drawn at up to about two million pixels and scaled up.

[examples/worlds](../examples/worlds/) uses nearly all of this.

## Animations and spring physics

Trigger native Rust WAAPI animations with damped harmonic oscillator physics and CSS Easing 2:

```keel
win.animate("#orb", "transform: translateX(0px)", "transform: translateX(200px)", 920.0, "spring(bouncy)")?
win.animate("#orb", "transform: translateX(0px)", "transform: translateX(200px)", 800.0, "linear(0, 0.35 20%, 1.12 65%, 1)")?
```

## GPU compute and rendering

Objects are owned values: dropping one frees it. A window has to be open.

```keel
dev := frontend.gpu_device()?
data := dev.buffer(16, frontend.usage_storage | frontend.usage_copy_src | frontend.usage_copy_dst)?
dev.write(data, 0, input)?
shader := dev.shader(wgsl)?                       // a WGSL error is the Error
pipeline := dev.compute_pipeline(shader, "main")?
b := pipeline.bindings(0)?
b.buffer(0, data)?
dev.dispatch(pipeline, dev.bind_group(b)?, 4, 1, 1)?
out := Vec<u8>.fill(16, 0)
dev.read(data, 0, mut out)?                       // or read_async, then ready / wait / into
```

- Rendering: `render_pipeline`, `texture`, `write_texture`, `copy_texture_to_buffer`, `render`,
  and `configure_canvas` / `canvas_texture` to draw into a `<canvas>` of the page.
- Loss and recovery: `dev.alive()` turns false when the device is lost. The engine makes a new one
  and raises a `gpu` event with `data` "restored"; create your objects again.
- `gpu_adapter(key)` and `win.stat("gpu.memory.bytes")` report on the adapter and live resources.

## Windows, desktop services and media

On Windows, building the engine from a checkout needs `rustup target add x86_64-pc-windows-gnu`
(Keel links with MinGW), and each program gets the engine DLLs copied beside it.

- **Window:** `title`, `resize`, `min_size`, `max_size`, `position`, `center`, `fullscreen`,
  `minimize`, `maximize`, `unmaximize`, `focus`, `always_on_top`, `decorations`, `resizable`,
  `click_through`, `badge`, `progress`, `request_close`, `info`, `monitors`.
- **Desktop:** `clipboard_read` / `clipboard_write`, `open_url`, `notify` / `notify_with` /
  `close_notification`, `register_shortcut` / `unregister_shortcut`, `tray` with items,
  checkboxes and nested `submenu`s, and `file_dialog` (answers as a `signal` event).
- **Audio and video:** `frontend.audio(src, playing)` and `frontend.video(src, playing)`
  (MP3, FLAC, Ogg Vorbis, AAC, WAV and H.264).

Archives, processes, IPC, logs, updates and machine information are in the `system` and
`compress` modules; HTTP, WebSockets and UDP in `net`; `crypto` and `wasm` are separate modules.
These work without a window.

## Other tasks and plugins

`win.poster()` returns a copyable `Poster`; `post(name, data)` from any task wakes the window and
arrives as a `signal` event. C code does the same with `keel_ui_post` from
[`keel_ui.h`](../engine/crates/keel-frontend/include/keel_ui.h); add `.c` files to the project and
declare them with `extern` (see [`examples/native_plugin`](../examples/native_plugin/)).

## Developing

- `keel app dev [dir]` rebuilds when files change and restarts the program. Control values,
  focus, scrolling and window placement carry over; keep your own state with
  `win.keep_state(text)` and read it back with `win.saved_state()`.
- `keel app run --devtools` adds an in-app inspector (F12 or Ctrl/Cmd+Shift+I).
  `--devtools=PORT` also serves a subset of the Chrome DevTools protocol on 127.0.0.1: DOM, CSS,
  input, screenshots and the overlay. There is no `Runtime.evaluate`: there is no script engine.
- `win.log(level, message)` writes to standard error and the inspector's console.

## Accessibility, touch and gamepads

The document is published to the platform's accessibility services through AccessKit. Name and
describe elements with `role`, `label` and `description`, or `aria-*` attributes. Touch input
produces pointer and click events with inertial scrolling and long press; gamepads raise
`gamepadconnected` and related events.

## Platforms

macOS is built and tested. Linux, Windows, Android and iOS type-check, but no binary for them has
been linked or run as part of this work. `tools/mobile/build-android.sh` and `build-ios.sh`
package an application for a phone; they have not been run against the SDKs.

## Not provided

There is no web (browser) target, no locale formatting (`Intl`), and no error scopes, render
bundles, query sets, custom samplers or vertex buffers in the typed GPU API.
