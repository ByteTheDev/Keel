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
interaction script (`wait`, `click`, `key_down`, `key_up`, `screenshot`, `expect_text`, `expect_attr`,
`expect_visible`, `expect_no_errors`):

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

## HTTP servers

`http.serve(port, own state, handler)` and `http.serve_local(port, own state, handler)` keep their
HTTP/1.1 defaults: keep-alive is on, a fixed pool of four workers handles connections from a
bounded queue, request heads and bodies are limited, and sockets have read/write and idle
timeouts. `http.options()` builds an `Options` value for `http.serve_with(opts, own state, handler)`:

```keel
fn hello(req Req, st Lock<i64>) Resp +io {
  n := view mut v in st { v += 1; v }
  http.text(200, "hello {n}\n").header("X-Server", "keel")
}

fn user(req Req, st Lock<i64>) Resp +io {
  id := req.param("id").or("?")
  http.text(200, "user {id}\n")
}

fn main() !Error {
  r := http.router(Lock.new(0))
  r.get("/hello", hello)
  r.get("/users/:id", user)
  opts := http.options()
    .with_port(8080)
    .with_local(true)
    .with_workers(8)
    .with_backlog(64)
    .with_max_header(16384)
    .with_max_body(1048576)
    .with_read_timeout(5000)
    .with_write_timeout(5000)
    .with_idle_timeout(5000)
  r.serve_with(opts)
}
```

- **Keep-alive:** HTTP/1.1 connections stay open unless the request or response says
  `Connection: close`; an idle connection closes after `idle_timeout_ms`. HTTP/1.0 needs an
  explicit `Connection: keep-alive`.
- **Worker pool and limits:** `workers` threads take accepted connections from a queue of
  `backlog` waiting connections; connections beyond that get `503 Service Unavailable`. Request
  heads over `max_header` get `431`, bodies over `max_body` get `413`, and a client that stalls
  past `read_timeout_ms` gets `408 Request Timeout`. Writes use `write_timeout_ms`.
- **Router:** `http.router(own state)` registers handlers with `get`, `post`, `put`, `patch`,
  `delete`, `head`, `any`, or `route(method, path, handler)`. Path segments beginning with `:`
  capture parameters, available as `req.param("id")`. Unmatched paths return `404`; a matching
  path with the wrong method returns `405` with an `Allow` header.
- **Responses:** `http.text`, `http.json`, `http.empty`, and `http.chunked(status, chunks)` build
  responses. Chain `.header(name, value)`, `.cookie(name, value)`, or
  `.cookie_with(name, value, attrs)` for custom headers and `Set-Cookie`; `http.redirect(url)`
  and `http.redirect_to(status, url)` add `Location`.
- **Requests:** `req.header(name)` reads a header case-insensitively, `req.cookies()` /
  `req.cookie(name)` parse cookies, `req.form()` / `req.form_value(name)` parse
  `application/x-www-form-urlencoded` bodies, and `req.raw_body()` returns the body bytes.
  `req.query` holds query values and `req.body` holds the body.
- **TLS:** the Keel runtime currently provides plain TCP only, so `http.serve_tls` and
  `http.serve_tls_with` return a clear `Other` error. Terminate TLS in a reverse proxy in front
  of the server.
- **Effects:** handlers keep the type `fn(Req, S) Resp +io +fs +net +db +time`. That list is a
  ceiling: handlers that only use some effects (for example only `+io`) are accepted, and
  `serve` must declare the union because it calls the handler. Narrowing the signature would
  reject existing handlers that use the removed effects, so it is left unchanged.

`http.get(url)` and `http.post(url, body)` are still available for simple clients and decode
`Content-Length` and chunked responses.

## Zero overhead for backend-only programs

The compiler only locates or builds `libkeel_frontend` when a program references the `frontend`
module. CLI tools, servers, and libraries that do not use `frontend` never compile, link, or load
the graphics engine.

## Packaging and distribution

`keel app package <dir>` builds a relocatable directory in `dist/<name>/` containing the native
executable and its adjacent `libkeel_frontend` shared library (`@loader_path` on macOS, `$ORIGIN`
on Linux). A program that uses `physics` gets `libkeel_physics` as well, and an `assets/` folder in the
project is copied beside the executable. Set `KEEL_FRONTEND_PROFILE=release` for LTO-optimized release engine libraries, or
`KEEL_FRONTEND_LIB_DIR` to link against a prebuilt library directory.

See [native-frontend.md](native-frontend.md) for the complete `frontend` API reference.
