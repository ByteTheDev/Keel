# Apps: a Keel backend with a Rendrix front end

Keel's user interfaces are drawn by [Rendrix](https://github.com/ByteTheDev/Rendrix), a rendering
engine and application runtime: TypeScript runs in an embedded JavaScript engine, builds a real
DOM, is styled by a real CSS engine and is painted on the GPU, with no browser, Chromium or
Electron. The Keel program is the app's native backend. It holds the data and does the work,
and the front end calls it over HTTP on `127.0.0.1`.

```text
my-app/
  src/main.kl        the backend (a Keel project: every src/*.kl, tests in *.test.kl)
  ui/rendrix.json    the front end (a Rendrix project)
  ui/index.html
  ui/styles.css
  ui/src/main.tsx
  ui/src/keel.ts     the front end's client for the backend
```

A project with `ui/rendrix.json` is an app. `keel run my-app` on an app is `keel app run my-app`.

## Getting Rendrix

```sh
keel app setup
```

This clones Rendrix at the revision this Keel was tested with into `~/.keel/rendrix` (or
`$KEEL_HOME/rendrix`), installs the Rendrix CLI's npm packages and builds the runtime with Cargo.
It needs git, Rust, and Node 18 or later or [Bun](https://bun.sh); the first build takes several
minutes. On Linux the runtime build needs the ALSA, udev and xkbcommon development packages
(`libasound2-dev libudev-dev libxkbcommon-dev` on Debian and Ubuntu). After updating Keel, run
`keel app setup` again to move to the revision the new Keel was tested with. `keel app setup
--force` starts again from a fresh download.

Rendrix is used unmodified. `keel app` passes the backend's address in the `KEEL_BACKEND`
environment variable, so every run can use a free port, and the front end reads it with
`rendrix.env`. A Rendrix without that API (0.6.6 and earlier) also works: the front end then reads
the address from `ui/keel.json`, which `keel app` writes before each build.

Keel looks for Rendrix in this order:

| | |
|---|---|
| `KEEL_RENDRIX` | a Rendrix checkout, its `packages/cli/bin/rendrix.mjs`, or a `rendrix` executable |
| `~/.keel/rendrix` | the copy `keel app setup` made |
| `rendrix` on PATH | for example from `npm install -g @renasine-studios/rendrix` |

`keel app doctor` shows which one is used and its revision, and runs `rendrix doctor`.

## Commands

| Command | Does |
|---|---|
| `keel app new <dir> [--name N]` | A new app: the todo example below, with backend tests |
| `keel app dev [dir]` | Builds the backend and starts it, opens the window and watches both halves: a change to `src/*.kl` rebuilds and restarts the backend on the same port; a change in `ui/` reloads the front end (Rendrix hot reload). A backend that does not build leaves the last good one running |
| `keel app run [dir] [rendrix flags]` | Builds both and runs once. Flags go to Rendrix: `--headless --script steps.json --screenshot out.png --size 800x600` |
| `keel app build [dir]` | `dist/<name>-backend` and `dist/<name>.rdxapp` |
| `keel app package [dir]` | A standalone app in `dist/<name>/` (below) |
| `keel app check [dir]` | `keel check` on the backend and `rendrix check` on the front end |
| `keel app setup [--force]` | Download or update Rendrix and build it |
| `keel app doctor [dir]` | Which Rendrix is used, and `rendrix doctor` |

The backend's own tests run with `keel test`, as in any Keel project.

## The backend

The `ui` standard module serves the front end:

```keel
struct Store { names Vec<Str> }

fn handle(req Req, st Lock<Store>) Resp +io {
  match req.path {
    "/api/names" => match req.method {
      "GET" => view s in st {
        a := json.arr()
        for n in s.names { a.push(Text(n.copy())) }
        ui.ok(a)
      }
      "POST" => {
        body := ui.body(req).ok() ?? return ui.error(400, "expected JSON")
        name := match body.get("name") {
          Some(Text(n)) => n
          _ => return ui.error(400, "name is missing")
        }
        view mut s in st { s.names.push(name) }
        ui.ok(Bool(true))
      }
      _ => ui.error(405, "method not allowed")
    }
    _ => ui.error(404, "no route {req.path}")
  }
}

ui.serve(Lock.new(Store([])), handle)?
```

| | |
|---|---|
| `ui.serve(own st, h)` | Serves HTTP on `127.0.0.1:ui.port()` only; other machines cannot connect. Calls `h` for every request, each on its own thread, with a copy of `st` (share mutable state through a `Lock`) |
| `ui.port()`, `ui.url()` | The port `keel app` chose (`KEEL_PORT`), else 7070 |
| `ui.ok(j)` | A 200 response with `j` encoded as JSON |
| `ui.error(status, msg)` | `{"error": msg}` with that status; the front end throws it as a `KeelError` |
| `ui.body(req)` | The request body parsed as JSON |

The backend is a plain Keel program, so `db`, `fs`, `time`, `spawn` and the rest of the standard
library are all available. `http.serve_local` and `tcp.listen_local` are the loopback-only forms
of `http.serve` and `tcp.listen`.

## The front end

`ui/src/keel.ts` finds the backend and calls it:

```tsx
import { render } from "rendrix/jsx-runtime";
import { keel, KeelError } from "./keel";

const list = (<ul></ul>) as HTMLUListElement;

async function refresh() {
  const names = await keel.get<string[]>("/api/names");
  list.replaceChildren(...names.map(n => <li>{n}</li>));
}

render(
  <main>
    <button onClick={() => keel.post("/api/names", { name: "Ada" }).then(refresh)}>Add Ada</button>
    {list}
  </main>,
  document.getElementById("root")!,
);
refresh().catch(e => console.error(e instanceof KeelError ? e.message : e));
```

`keel.get`, `keel.post`, `keel.put` and `keel.delete` send a JSON body when given one, parse a
JSON reply and throw `KeelError` (with `status` and the backend's `error` message) on a non-2xx
status. Everything else is Rendrix: see its documentation (`rendrix docs`) for the DOM, CSS and
native APIs it supports. `ui/rendrix.json` must keep two permissions: `"network": true` lets
`fetch` reach the backend, and `"env_read": ["KEEL_BACKEND"]` lets `keel.ts` read its address.

An app whose `rendrix.json` has no `env_read` (made by an earlier Keel) still runs with `keel app dev` and `keel app run`. To let its
package use another port when its own is taken, add the `env_read` permission and copy
`ui/src/keel.ts` from a new app.

## Packaging

`keel app package` writes `dist/<name>/`:

| File | |
|---|---|
| `<name>` (`.exe` on Windows) | The launcher: run this one |
| `<name>-backend` | The Keel backend, a native executable |
| `<name>-ui` | The front end: the Rendrix runtime with the app's bundle attached |

The launcher picks a port on `127.0.0.1` (the app's own fixed port when it is free, else any
free one), starts the backend, waits until it listens, opens the window and stops the backend
when the window closes. Arguments given to the launcher go to the front end, so
`dist/my-app/my-app --headless --script steps.json` tests the packaged app.

## Testing the whole app

Rendrix replays input headlessly through the same path as a real window:

```json
[
  { "type": "settle", "ms": 2000 },
  { "type": "click", "selector": "#new-todo" },
  { "type": "type", "text": "Ship it" },
  { "type": "click", "selector": "#add-btn" },
  { "type": "settle", "ms": 1000 },
  { "type": "expect", "js": "document.querySelectorAll('#todos li').length", "equals": 3 },
  { "type": "screenshot", "path": "after.png" }
]
```

```sh
mkdir shots
keel app run my-app --headless --script steps.json --screenshot shots/last.png
```

A GPU adapter is still required; on a machine without one, Mesa's software Vulkan driver
(llvmpipe, `mesa-vulkan-drivers`) works.
