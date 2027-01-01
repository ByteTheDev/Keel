# Native Keel Applications

Keel builds both backend services and native GPU-accelerated desktop applications from one
language and one toolchain. Its internal rendering engine (**Rendrix**) runs natively on wgpu
(Metal, Vulkan, DX12) without Node.js, npm, TypeScript, QuickJS, or Chromium.

> **TypeScript support discontinued:** Rendrix is no longer a standalone TypeScript/JavaScript
> renderer. QuickJS, `rendrix-js`, `rendrix-compile`, npm packages, and `.tsx` templates have been
> removed. Keel is the exclusively supported language.

## Quick start

```sh
keel app new my-app
keel app check my-app
keel app test my-app
keel app run my-app
keel app build my-app
keel app package my-app
```

`keel app new` creates:

- `keel-app.json` — application manifest (`{"name": "my-app"}`).
- `src/main.kl` — native GPU window using `frontend.window`, typed `Step` / `Event`, and Liquid Glass.
- `src/main.test.kl` — native Keel unit tests for application state.
- `.gitignore` — ignores local build outputs and `/dist/`.

Standard `keel check`, `keel test`, `keel fmt`, `keel audit`, `keel build`, and `keel run` also
work directly on native app directories.

## Offscreen scripted rendering and E2E testing

Use `keel app render` to execute any native Keel app against a headless GPU target with a JSON
interaction script (`wait`, `click`, `screenshot`, `expect_text`, `expect_attr`, `expect_visible`,
`expect_no_errors`):

```sh
keel app render examples/frontend_showcase --script examples/frontend_showcase/e2e.json
keel app render examples/fullstack_notes --script examples/fullstack_notes/e2e.json
```

The showcase also has golden images. They depend on system fonts and the GPU, and were made on
macOS (Apple silicon), so the comparison is opt-in:

```sh
cd compiler
KEEL_SHOWCASE_GOLDEN=1 cargo test --release --test showcase_golden
```

After an intended visual change, add `KEEL_BLESS=1` to rewrite them.

## Full-stack architecture

Because frontend and backend code are both native Keel:

- **In-process concurrency:** spawn background Keel workers (`spawn worker(tx, rx)`) with typed
  channels (`Tx<T>` / `Chan<T>`), `Lock<T>`, and SQLite (`db.open`) in the same compiled binary
  (see [examples/fullstack_notes/](../examples/fullstack_notes/)).
- **Local HTTP APIs:** use `ui.serve(own state, handler)` and `http.get` / `http.post` when you
  want a separate HTTP service process.

## Zero overhead for backend-only programs

The compiler only locates or builds `libkeel_frontend` when a program references the `frontend`
module. CLI tools, servers, and libraries that do not use `frontend` never compile, link, or load
the graphics engine.

## Packaging and distribution

`keel app package <dir>` builds a relocatable directory in `dist/<name>/` containing the native
executable and its adjacent `libkeel_frontend` shared library (`@loader_path` on macOS, `$ORIGIN`
on Linux). Set `KEEL_FRONTEND_PROFILE=release` for LTO-optimized release engine libraries, or
`KEEL_FRONTEND_LIB_DIR` to link against a prebuilt library directory.

See [native-frontend.md](native-frontend.md) for the complete `frontend` API reference.
