<p align="center">
  <img src="docs/assets/keel-logo.png" alt="Keel logo" width="360">
</p>

# Keel
Keel compiles to native code through C. Its syntax is designed to keep programs short
for AI agents. Use `keel fmt --compact` on a copy to reduce prompt size.
Run `keel guide` for examples, `keel guide list` for modules and `keel guide fmt` for the formatting API.
See the [token measurements and Blood comparison](bench/reports/blood/README.md).

```keel
seen := {}
for w in input.words { seen[w.lower] += 1 }
for w, n in seen { if n > 1 { print(w, n) } }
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

Then `keel run hello.kl`.

**Releasing:** push a tag `vX.Y.Z` that matches `compiler/Cargo.toml`. To build the Windows setup
program locally: `pwsh installer/windows/build.ps1` (writes `dist/`).

## Apps with a front end

Keel draws user interfaces with [Rendrix](https://github.com/ByteTheDev/Rendrix): the Keel
program is the native backend, and a TypeScript/TSX front end runs on Rendrix's own DOM, CSS
engine and GPU renderer (no browser, no Electron). An app is a Keel project with a Rendrix
project in `ui/`.

```sh
keel app setup                 # once: download Rendrix and build it (~/.keel/rendrix)
keel app new my-app && cd my-app
keel app dev                   # opens the window; edits to src/*.kl or ui/ reload
keel app package               # dist/my-app/: one launcher, the backend and the front end
```

```keel
fn handle(req Req, n i64) Resp +io {
  match req.path {
    "/api/hello" => ui.ok(Text("hello from Keel #{n}"))
    _ => ui.error(404, "no route")
  }
}
ui.serve(1, handle)?
```

```tsx
import { keel } from "./keel";
const msg = await keel.get<string>("/api/hello");
```

See [docs/apps.md](docs/apps.md).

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

Keel uses the gcc on PATH; set `KEEL_CC` to choose another. Generated programs are linked
statically, so they run without UCRT64 on PATH. The C backend targets MinGW-w64 GCC on Windows.
Rust itself can use the MSVC toolchain.

## Documents

* [AGENT_GUIDE.md](AGENT_GUIDE.md): everything an agent needs to write Keel, in under 1,500 tokens.
* [docs/apps.md](docs/apps.md): apps with a Rendrix front end (`keel app`).
* [SPEC.md](SPEC.md): the language specification, error-code catalog and standard library API.
* [BENCHMARK.md](BENCHMARK.md): 30 tasks in Keel, Rust and Go (correctness, tokens, speed) and
  10 bug classes (where each language stops them). Run with `python3 bench/run.py` and
  `python3 bench/safety/run.py`.
* [docs/phase-reports.md](docs/phase-reports.md): what each phase built and the decisions taken.
* [docs/tokenization.md](docs/tokenization.md), [docs/rust-comparison.md](docs/rust-comparison.md):
  keyword tokenization and a side-by-side comparison with Rust.
