<p align="center">
  <img src="docs/assets/keel-logo.png" alt="Keel logo" width="360">
</p>

# Keel

> **Rendrix is now Keel.** Rendrix has been permanently merged into Keel as its internal
> native GPU rendering engine (zero JavaScript, zero QuickJS, zero Node.js, zero Chromium).
> Standalone TypeScript/npm support is discontinued; Keel is the single unified language and repo.

Keel is a unified native programming language for both **backend** and **GPU-accelerated frontend**
applications. It compiles directly to native code through C—no garbage collector, no null, no data
races—and powers native desktop UI through its internal **Rendrix** GPU rendering engine (wgpu,
Metal/Vulkan/DX12, ACES Filmic PBR 3D, Liquid Glass & element shaders, CSS layout, Canvas 2D, SVG,
and spring physics) with **zero JavaScript, zero QuickJS, zero Node.js, and zero Chromium**.

Its syntax is designed to stay concise for both humans and AI agents. Use `keel fmt --compact` on a
copy to reduce prompt size. Run `keel guide` for examples, `keel guide list` for modules, and
`keel guide frontend` for the native frontend API. See the
[token measurements and Blood comparison](bench/reports/blood/README.md) and the
[frontend unification report](bench/reports/frontend-unification/README.md).

```keel
// Backend or CLI: zero graphics dependencies
seen := {}
for w in input.words { seen[w.lower] += 1 }
for w, n in seen { if n > 1 { print(w, n) } }
```

```keel
// Native GPU frontend: typed views, shaders, and events (+io, zero unsafe)
win := frontend.window("Counter", css, 480, 300)?
count := 0
while true {
  match win.step()? {
    Quit => break
    Draw => win.show(render(count))?
    Event(ev) => if ev.handler == 1 { count += 1 }
  }
}
win.close()?
```

## Install

**Windows:** run `keel-windows-x64-setup.exe` from the
[latest release](https://github.com/ByteTheDev/Keel/releases/latest), or in PowerShell:

```powershell
irm https://raw.githubusercontent.com/ByteTheDev/Keel/main/installer/install.ps1 | iex
```

It needs no administrator rights and brings its own C compiler and SQLite. Uninstall it from
Settings > Apps.

**Linux and macOS** (a C compiler must be installed; SQLite 3 for programs that use `db`):

```sh
curl -fsSL https://raw.githubusercontent.com/ByteTheDev/Keel/main/installer/install.sh | sh
curl -fsSL https://raw.githubusercontent.com/ByteTheDev/Keel/main/installer/install.sh | sh -s -- --uninstall
```

Then `keel run hello.kl` or `keel app new my-app && keel app run my-app`.

**Releasing:** push a tag `vX.Y.Z` that matches `compiler/Cargo.toml`. To build the Windows setup
program locally: `pwsh installer/windows/build.ps1` (writes `dist/`).

## Native frontend and full-stack applications

Rendrix is permanently integrated into Keel as its internal rendering engine. Standalone TypeScript,
QuickJS, and npm distribution have been discontinued: **Keel is the exclusively supported language**.

Create, check, test, run, render offscreen, build, and package native applications with `keel app`:

```sh
keel app new my-app
keel app check my-app
keel app test my-app
keel app run my-app        # --devtools[=PORT] for the inspector
keel app dev my-app        # rebuild and reload on change
keel app render examples/frontend_showcase --script examples/frontend_showcase/e2e.json
keel app build my-app
keel app package my-app    # bundles executable + libkeel_frontend in dist/<name>/
```

Backend-only and CLI programs never build, link, or load the rendering engine—they incur zero
graphics compilation cost, binary size, or runtime overhead.

The standard library also has `net` (HTTP(S), WebSockets, UDP), `crypto`, `compress` (including ZIP
and TAR), `wasm` (sandboxed WebAssembly), `system` (processes, file watching, IPC, logging,
updates, machine information) and [`physics`](docs/physics.md) (3D rigid bodies and characters). Each is linked only into programs that use it.

Platforms: macOS is built and tested. Linux, Windows, Android and iOS type-check but have not been
linked or run; see [docs/native-frontend.md](docs/native-frontend.md#platforms).

Included native frontend examples:

* [examples/native_counter.kl](examples/native_counter.kl): minimal Liquid Glass native counter.
* [examples/fullstack_notes/](examples/fullstack_notes/): native frontend + concurrent Keel backend worker (`spawn` + channels).
* [examples/worlds/](examples/worlds/): five real-time 3D scenes (a diamond on a wet floor, an open sea with a
  sun you can move, mountains under an aurora, sunlight in a cathedral, a galaxy of 120,000 particles).
* [examples/outpost/](examples/outpost/): a small 3D game: animated characters, physics, third-person camera.
* [examples/native_models.kl](examples/native_models.kl): animated glTF models, crossfades and live copies.
* [examples/frontend_showcase/](examples/frontend_showcase/): full Keel Studio showcase (ACES PBR 3D,
  3D raycast picking, Dual-Kawase Liquid Glass, Holographic, Spotlight, Aurora, Mesh Gradient,
  superellipse `corner-shape`, WAAPI `spring()` physics, 4×4 SSAA SVG & Canvas 2D `Path2D`,
  native top-layer `<dialog>` and `popover`).

See [docs/apps.md](docs/apps.md) and [docs/native-frontend.md](docs/native-frontend.md) for the full
API reference (including all 8 built-in shader presets, custom WGSL, Canvas 2D, 3D PBR, audio/video,
and WebGPU-derived compute and rendering APIs).

## Build from source

Requirements: Rust (stable), a C11 compiler (`cc`; on Windows mingw-w64 gcc), pthreads; SQLite 3
for programs that use `db`.

```sh
cd compiler && cargo build --release
./target/release/keel run ../examples/hello.kl ada     # compile to native code and run
./target/release/keel build ../examples/hello.kl --size -o hello  # favor a smaller executable
./target/release/keel run ../examples/todo add milk    # a project directory (src/*.kl)
./target/release/keel test ../examples/todo            # tests + contracts from *.test.kl
./target/release/keel check --json ../examples/wc.kl   # diagnostics only, as JSON lines
./target/release/keel fmt ../examples                  # the one canonical layout
./target/release/keel audit ../examples/ffi.kl         # every unsafe block and why
./target/release/keel iface ../examples/todo           # write .kli interface files
cargo test                                             # all compiler tests
KEEL_SANITIZE=1 cargo test --test run                  # run tests under ASan + UBSan

# Engine workspace tests (rendering, CSS, layout, host, native runtime, FFI bridge)
cd ../engine && cargo test --workspace
```

### Faster repeat runs and smaller builds

`keel run` checks the source on every invocation and reuses the native executable when the
generated C, runtime and toolchain match. Arguments, stdin and environment variables still
reach the program on every run. Keel keeps one entry per program in `~/.keel/cache/run`
or `$KEEL_CACHE/run`. Set `KEEL_NO_CACHE=1` to force recompilation. Programs with external
C sources, C libraries or SQLite, and runs with sanitizers, bypass this executable cache.

`keel build --size` uses `-Os` for the program and runtime and strips local symbols where
supported. The default build uses `-O2`. Both retain bounds and arithmetic checks.

### Building on Windows

Install Rust and MSYS2. In the MSYS2 UCRT64 shell, install the C toolchain and SQLite headers
used to compile the runtime.

```sh
pacman -S --needed mingw-w64-ucrt-x86_64-gcc mingw-w64-ucrt-x86_64-sqlite3
```

From PowerShell at the repository root, adjust the MSYS2 path if needed.

```powershell
$env:Path = "C:\msys64\ucrt64\bin;$env:Path"
Set-Location compiler
cargo build --release
.\target\release\keel.exe run ..\examples\hello.kl Ada
.\target\release\keel.exe test ..\examples\todo
```

Keel uses the gcc on PATH; set `KEEL_CC` to choose another. Backend programs are linked
statically, so they run without UCRT64 on PATH. The C backend targets MinGW-w64 GCC on Windows.
Rust itself can use the MSVC toolchain.

## Documents

* [AGENT_GUIDE.md](AGENT_GUIDE.md): everything an agent needs to write Keel, in under 1,500 tokens.
* [docs/apps.md](docs/apps.md): native frontend and full-stack applications (`keel app`).
* [docs/native-frontend.md](docs/native-frontend.md): native `frontend` module API, shaders, 3D PBR, Canvas 2D, and GPU operations.
* [docs/physics.md](docs/physics.md): the `physics` module: bodies, characters, contacts and rays.
* [bench/reports/3d-physics/README.md](bench/reports/3d-physics/README.md): 3D models and physics measured against v0.0.3.
* [bench/reports/frontend-unification/README.md](bench/reports/frontend-unification/README.md): benchmarks and visual comparison against the original TypeScript/QuickJS baseline.
* [bench/reports/frontend-restoration/README.md](bench/reports/frontend-restoration/README.md): what was restored, tests, performance, platforms and limits.
* [SPEC.md](SPEC.md): the language specification, error-code catalog and standard library API.
* [BENCHMARK.md](BENCHMARK.md): 30 tasks in Keel, Rust and Go (correctness, tokens, speed) and
  10 bug classes (where each language stops them). Run with `python3 bench/run.py` and
  `python3 bench/safety/run.py`.
* [docs/phase-reports.md](docs/phase-reports.md): what each phase built and the decisions taken.
* [docs/tokenization.md](docs/tokenization.md), [docs/rust-comparison.md](docs/rust-comparison.md):
  keyword tokenization and a side-by-side comparison with Rust.
