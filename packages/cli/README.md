# @renasine-studios/rendrix (CLI)

The `rendrix` command runs, builds and packages TypeScript applications on the Rendrix engine.

```sh
npm install -g @renasine-studios/rendrix     # Node.js 18+; no Rust or compiler needed
rendrix run app.ts                           # one .ts, .tsx, .js or .html file
rendrix init my-app && cd my-app && rendrix dev
```

A single file may read stdin and print, and nothing else, until `--allow-read`, `--allow-net` and similar grant
more. [Install and platforms](docs/install.md) · [CLI reference](docs/cli.md)

### Native SDK preview

Only run native commands on trusted projects. Inspection and type checking can execute machine
code. Set RENDRIX_ENGINE to the absolute engine source directory when using an installed CLI.
The [developer guide](../../docs/NATIVE_MODULES.md) covers permissions, signatures and linking.

```sh
rendrix native init my-module rust  # rust, c or cpp
rendrix native check my-module      # compile, validate target, load and negotiate ABI
rendrix native inspect my-module    # print export schema and SHA-256
rendrix native test my-module       # Rust library tests plus a session open/close check
rendrix native types my-module      # generate JS and d.ts
rendrix native build my-module --release
rendrix native package my-module    # npm-ready host package under dist/
```

Use nativeModules in rendrix.json to authorize each path and link mode. Run, build, dev and
package generate a matching launcher. Native development restarts the process on changes.
A dynamic deployment must include the adjacent hashed libraries.


```sh
rendrix init my-app     # new project; --template app (default) | form | list-detail | 3d | webgpu | shader-playground
rendrix dev             # build, open a native window, rebuild + restart on change
rendrix build           # type-check + compile to dist/<name>.rdxapp
rendrix run             # build and run once   (--headless --screenshot out.png --script steps.json --size WxH)
rendrix render page.html -o out.png   # headless page render: PNG, PDF (-o out.pdf), or PNG frames (-o dir/ for /video)
rendrix check           # type-check only
rendrix package         # standalone executable with the Rendrix runtime embedded
rendrix clean           # delete the project's dist/ and .rendrix/ folders
rendrix doctor [--json] # toolchain, version, GPU/backend, WebGPU, platform, deps and project checks
rendrix docs            # read the documentation (--search words, --json)
rendrix mcp             # serve the documentation to AI agents (MCP over stdio)
rendrix setup           # asks whether to add that MCP server to Claude Code or Cursor
```

The npm CLI installs the matching native `rendrix-runtime` package automatically for macOS arm64/x64,
Linux arm64/x64, and Windows x64. `rendrix package` embeds that runtime with your app bundle into the EXE or
macOS app. The CLI looks for `RENDRIX_RUNTIME`, then (in a checkout) `engine/target/{release,debug}`, then the
installed runtime package, then `$RENDRIX_HOME/runtime/<platform>-<arch>/`. In a source checkout, build it with
`cargo build --release -p rendrix-runtime --manifest-path engine/Cargo.toml`.

`rendrix build` compiles every module to ES2022 JavaScript (the runtime never sees TypeScript), resolves
imports (ESM packages from `node_modules` only), and writes a `rendrix-app/1` JSON bundle. Type errors fail
the build unless `--no-typecheck` is given. Source: `src/app/`. Tests: `npm test` in this directory.

`src/signing.mjs` and `src/installer/` are code-signing and NSIS helpers from earlier tooling; they are not
wired into any command yet.
