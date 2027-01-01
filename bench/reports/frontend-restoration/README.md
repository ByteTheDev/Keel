# Restoring Rendrix capabilities in Keel: completion report

31 December 2026. Measured on macOS 27.3.1, Apple M6, Metal.

## Restored

| Capability | What it is now | How far it is verified |
|---|---|---|
| Hot reload | `keel app dev` rebuilds and restarts; control values, focus, scrolling, window placement and `keep_state` text carry over | Tests |
| DevTools | Native overlay (F12), inspector, debugging protocol on 127.0.0.1 | Tests and a headless end-to-end run |
| Android, iOS | Window driver, surface loss, safe areas, soft keyboard, entry points, build scripts | Type-check only |
| Touch, gestures, gamepad | Pointer and touch events, inertia, long press, gamepad events | Tests with synthetic input, no physical device |
| Accessibility | AccessKit tree, focus management, live regions, `role` / `label` / `description` | Tree-level tests, no screen reader run |
| Native plugins | C files linked into the program, `keel_ui.h` to post events | `examples/native_plugin` |
| WebAssembly | `wasm` module: sandboxed modules, memory and fuel limits, no imports | Tests |
| Networking | `net`: HTTP(S), cookies and proxy via `net.Client`, WebSocket client and server, UDP, lookup | Tests against local servers |
| Crypto, compression | `crypto` (digests, HMAC, AES-GCM, PBKDF2, Ed25519, file checksums); `compress` (gzip, zlib, deflate, ZIP, TAR) | Tests |
| System services | Processes, file watching, atomic writes, single instance, IPC, trash, logs and crash reports, updater, desktop registration, memory / CPU / battery / network / disk | Tests on macOS; trash only through the Keel test; registration not exercised |

## Typed API

`frontend.call(op, json)` is gone. Owned resources cover windows, views, shaders, canvas, scenes,
materials, tray and submenus, file dialogs, and GPU device, buffer, texture, shader, pipeline,
bind group and asynchronous read. Also: window management and monitors, clipboard,
notifications, global shortcuts, `Poster`, logging, device loss and recovery. See
[docs/native-frontend.md](../../../docs/native-frontend.md) and `keel guide <module>`.

Tray menus, file dialogs and 3D scene descriptions use typed builders but still cross into the
engine as JSON.

## Tests

| | Tests |
|---|---:|
| Engine as imported (`0714b97`, with the script runtime) | 921 `#[test]` functions |
| Before this work (`HEAD`) | 632 |
| Now | 761 |
| Now, run: engine workspace | 758 passed, 0 failed, 0 ignored |
| Now, run: compiler | 162 passed, 0 failed, 0 ignored |

Every removed test file, and every case that could not be ported, is listed in
[docs/rendrix-test-port.md](../../../docs/rendrix-test-port.md).

## Performance

Showcase at 1440x900, release engines, median of 7 runs after a warm-up. `rendrix-ts` is Rendrix
at `59113fb` running the TypeScript showcase (types stripped with Node, script otherwise
unchanged). `HEAD` is Keel before this work.

| Workload | Build | Wall | CPU | Peak RSS |
|---|---|---:|---:|---:|
| Startup and one frame | rendrix-ts | 2110 ms | 440 ms | 101.1 MiB |
| | HEAD | 60 ms | 60 ms | 94.4 MiB |
| | now | 60 ms | 70 ms | 94.8 MiB |
| Startup and 201 captures | rendrix-ts | 4260 ms | 2150 ms | 107.5 MiB |
| | HEAD | 2230 ms | 1880 ms | 97.9 MiB |
| | now | 1870 ms | 1610 ms | 96.7 MiB |
| Startup, then 3 s waiting | rendrix-ts | 5160 ms | 1160 ms | 101.0 MiB |
| | HEAD | 3120 ms | 260 ms | 95.4 MiB |
| | now | 3120 ms | 230 ms | 95.8 MiB |

Engine library: 16,014,944 bytes at `HEAD`, 16,402,384 now (+2.4%).

A capture is a rendered frame read back and written as PNG, so it is not a frame time. Frame
times in a live window were not measured. The machine was in ordinary use (load average 3 to 4).

## Rendering against the original

Compared with the [original captures](../frontend-unification/README.md#visual-comparison-1440900-offscreen-metal)
on macOS (Metal). The earlier unification report said the states were captured identically; that
was wrong.

### The darker 3D floor: cause and fix

- **Colour pipeline.** The original renderer used authored colours as they were and gamma-encoded
  only the output. The newer one also decodes them from sRGB when a scene is tone mapped, which
  takes the floor's albedo of about 0.02 down to about 0.002. `post.srgb: false` was no way back:
  it drops the output encoding too, so the floor stayed darker. `post.decodeColors: false` now
  turns off only the decoding. It follows `post.srgb` when unset, so other scenes do not change.
- **Background.** The original ignored the scene's `background`, so the page's gradient showed
  behind the 3D scene. The newer renderer paints it. The showcase no longer sets it.

In the studio state, a floor sample went from (49, 51, 57) to (73, 82, 111); the original is
(70, 86, 135). The edge of the sky now matches exactly.

### Differences that remain

| Difference | Why it remains |
|---|---|
| Floor is less blue, and darker toward the right; metals are paler | The newer renderer's `studio` environment is close to neutral; the original's was a blue-tinted one written into the shader, and its lighting model differs too. Overriding the environment colours traded floor brightness for object colour, so the preset is used as it is. |
| Cyber floor is darker, without the magenta side | The original environment drew directional neon strips, which the current environment settings cannot express. |
| Sunset and night states | Not compared: there are no original captures. |
| Borders are fainter | The stylesheet asks for `rgba(255,255,255,0.12)`; the original drew them much brighter. Left following the stylesheet. |
| Fonts differ, including headings the original drew monospace | Same font stack, different face chosen. Left following the stylesheet. |
| In the hero paragraph, the text after `<code>` starts a new line | Markup and stylesheet are identical to the original's. Text is wider in the current face; why the run after the inline element does not break partway has not been investigated. |

## Platforms

| Platform | Result |
|---|---|
| macOS (Metal) | Built, tested, run |
| Linux x86_64 | `cargo check` of the native libraries with stand-in C tools |
| Windows x86_64 MSVC | Same. DX12 not run |
| Android arm64 | Same, including the app entry point |
| iOS arm64 | Same, including the app entry point |

Nothing outside macOS was linked or run. No Android NDK or iOS SDK was available, so the mobile
build scripts have only been syntax checked. CI jobs for Linux dependencies, Android and iOS were
added and have not run.

## Not restored, and limits

| Item | Why |
|---|---|
| Browser target | Needs JavaScript to reach the DOM and WebGPU |
| `Intl`, `localStorage`, web-only APIs (XMLHttpRequest, observers, custom elements) | Belonged to the script bindings; use `db` or `fs` for storage |
| Plugins loaded at run time | Plugins are linked at build time; no stable ABI |
| Error scopes, render bundles, query sets, samplers, vertex buffers, optional features and limits, memory budget | Not in the typed GPU API; needs further work, not blocked |
| `fs` memory mapping | Not ported |
| IPC on Windows, registration outside Linux, trash on Windows | The original did not have them either |
| Haptics, sensors, biometrics, share sheet, idle time, keep awake | Stubs in the original |
| `canvas_write` dirty rectangle; thrown errors for bad canvas arguments | Behaviour differs |
| Hot reload | Restarts the process; in-memory application state needs `keep_state` |

Other things worth knowing:

- Applications link the **debug** engine unless `KEEL_FRONTEND_PROFILE=release`, including at
  `HEAD`.
- `position: fixed` boxes are sized against their parent rather than the viewport. This predates
  this work and is not fixed.
- Type-checking the other targets added the rustup targets `aarch64-apple-ios`,
  `aarch64-linux-android`, `x86_64-unknown-linux-gnu` and `x86_64-pc-windows-msvc` to this machine.
