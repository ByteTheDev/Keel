<p align="center">
  <img src="docs/assets/keel-logo.png" alt="Keel logo" width="360">
</p>

# Keel
Kill us a programming language meant for the AI agent era. It’s supposed to cut down token used by a lot while being memory safe like rust builds entirely in low level C.

## Build and run

Requirements: Rust (stable), a C11 compiler (`cc`), pthreads; SQLite 3 for programs that use
`db`.

```sh
cd compiler && cargo build --release
./target/release/keel run ../examples/hello.kl ada     # compile to native code and run
./target/release/keel run ../examples/todo add milk    # a project directory (src/*.kl)
./target/release/keel test ../examples/todo            # tests + contracts from *.test.kl
./target/release/keel check --json ../examples/wc.kl   # diagnostics only, as JSON lines
./target/release/keel fmt ../examples                  # the one canonical layout
./target/release/keel audit ../examples/ffi.kl         # every unsafe block and why
./target/release/keel iface ../examples/todo           # write .kli interface files
cargo test                                             # all compiler tests
KEEL_SANITIZE=1 cargo test --test run                  # run tests under ASan + UBSan
```

### Windows

Install Rust and MSYS2. In the MSYS2 UCRT64 shell, install the C toolchain and SQLite headers
used to compile the runtime.

```sh
pacman -S --needed mingw-w64-ucrt-x86_64-gcc mingw-w64-ucrt-x86_64-sqlite3
```

From PowerShell at the repository root, adjust the MSYS2 path if needed.

```powershell
$env:Path = "C:\msys64\ucrt64\bin;$env:Path"
$env:KEEL_CC = "gcc"
Set-Location compiler
cargo build --release
.\target\release\keel.exe run ..\examples\hello.kl Ada
.\target\release\keel.exe test ..\examples\todo
```

Keep UCRT64's bin directory on PATH when running generated programs so Windows can find
Winpthreads and, for database programs, SQLite. The C backend targets MinGW-w64 GCC on
Windows. Rust itself can use the MSVC toolchain.

## Documents

* [AGENT_GUIDE.md](AGENT_GUIDE.md): everything an agent needs to write Keel, in under 1,500 tokens.
* [SPEC.md](SPEC.md): the language specification, error-code catalog and standard library API.
* [BENCHMARK.md](BENCHMARK.md): 30 tasks in Keel, Rust and Go (correctness, tokens, speed) and
  10 bug classes (where each language stops them). Run with `python3 bench/run.py` and
  `python3 bench/safety/run.py`.
* [docs/phase-reports.md](docs/phase-reports.md): what each phase built and the decisions taken.
* [docs/tokenization.md](docs/tokenization.md), [docs/rust-comparison.md](docs/rust-comparison.md):
  keyword tokenization and a side-by-side comparison with Rust.
