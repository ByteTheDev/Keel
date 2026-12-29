# CLI reference

`[dir]` defaults to the current directory.

| Command | Does |
|---|---|
| `rendrix init <dir> [--name N] [--template T] [--theme X]` | New project. Templates: `app`, `form`, `list-detail`, `3d`, `webgpu`, `shader-playground`, and designed apps `dashboard`, `notes`, `music`, `chat`, `kanban`, `console`, `settings` (each with its own [design](design.md) theme). `--theme` installs the design kit with that theme. The folder must be empty or new. |
| `rendrix dev [dir] [--no-hot] [--devtools] [--devtools-port P]` | Build, open a window, rebuild on change. Runs until Ctrl+C. |
| `rendrix build [dir] [--out file] [--no-typecheck] [--check-js]` | Write `dist/<name>.rdxapp`. |
| `rendrix check [dir] [--check-js] [--strict]` | Type-check, then list CSS declarations the engine ignores (`file:line` and a fix). `--strict` makes those an error. |
| `rendrix ui themes [--json]` | List the design kit's themes. |
| `rendrix ui add [dir] --theme X` | Copy the design kit (tokens, components, theme, its fonts) into `ui/` and link it from `index.html`. |
| `rendrix ui theme <name> [dir]` | Switch the project's theme. |
| `rendrix run <file> [options] [args]` | Run one `.ts`, `.tsx`, `.js` or `.html` file. See [below](#running-a-single-file). |
| `rendrix run [dir] [--headless] [--screenshot png] [--script json] [--size WxH] [--scale S] [--devtools] [--devtools-port P] [--inspect json]` | Build and run once. |
| `rendrix render <page.html\|dir> -o out.png\|out.pdf\|frames/` | Headless render of a page. Also `--size`, `--scale`, `--frames`, `--frame-ms`, `--script`. Default size 1280x720. No type-check. |
| `rendrix package [dir]` | Standalone app. Options: `--out`, `--runtime`, `--target`, `--icon`, `--installer none\|nsis\|zip\|tarball`, `--sign`, `--manifest`, `--manifest-key`, `--publish-url`, `--app-version`. |
| `rendrix clean [dir]` | Delete `dist/` and `.rendrix/` (only inside a project). |
| `rendrix doctor [dir] [--json]` | Check Node, TypeScript, runtime and CLI version compatibility, GPU adapter/backend, native WebGPU availability, platform capabilities, system dependencies, and project config (including `tsconfig.json`), with remediation hints. `--json` prints a machine-readable report. Non-zero exit on errors. |
| `rendrix docs [page] [--search words] [--json]` | Read these docs in the terminal. |
| `rendrix mcp` | Serve these docs to agents over the Model Context Protocol (stdio). |
| `rendrix setup` | Ask whether to add the MCP server to Claude Code or Cursor. `--yes` adds it to every one found. |
| `rendrix mcp install [--client claude\|cursor] [--yes]` | The same; `--client` installs into that one without asking. |
| `rendrix version`, `rendrix help` | |

## Running a single file

```sh
rendrix run script.ts one two          # also .js, .mjs, .mts
rendrix run app.tsx                    # opens a window
rendrix run index.html --headless --screenshot shot.png
```

No `rendrix.json`, `tsconfig.json` or `node_modules` is needed, and nothing is written beside the file.

A script runs without a window, a GPU or font loading. A window is used for `.html`, `.tsx`, `.jsx` and code that
refers to `document`, `window` or the UI parts of `rendrix`. `--headless` and `--window` override this.

Everything after the file name belongs to the program, except the options below. Put `--` before an argument
that Rendrix would otherwise take.

| Option | Effect |
|---|---|
| `--headless`, `--window` | Force either |
| `--typecheck` | Type-check first. Off by default, as types are not needed to run |
| `--allow-read[=paths]`, `--allow-write[=paths]` | Files. Without a list: the working directory |
| `--allow-net[=hosts]`, `--allow-env[=names]`, `--allow-run[=programs]` | Network, environment variables, processes |
| `-A`, `--allow-all` | All of the above |
| `--screenshot png`, `--script json`, `--size WxH`, `--scale S` | As for a project |
| `--no-cache` | Compile again |

**Nothing is allowed by default.** Standard input, output, arguments and the exit code need no permission.
`localStorage` lasts only as long as a script runs.

The program ends when it has nothing left to wait for. It exits with `rendrix.exitCode` (default 0), the value
given to `rendrix.exit()`, or 1 after an error nothing caught. `SIGINT`, `SIGTERM` and `SIGHUP` end it unless it
listens with `rendrix.onSignal`. On macOS and Linux with Node 22.15 or newer the runtime replaces the Node
process, so only one process is left.

A project takes its permissions from `rendrix.json`, so `--allow-*` is refused there. It receives arguments
after `--`: `rendrix run my-app -- --verbose`.

## Targets

`win32-x64`, `win32-arm64`, `win32-x86`, `darwin-x64`, `darwin-arm64`, `linux-x64`, `linux-x86`,
`linux-arm64`, `linux-armv7`, `linux-riscv64`, plus `android-arm64`, `android-x64`, `android-armv7`,
`ios-arm64`, `ios-sim-arm64`, `ios-sim-x64`. Rust triples also work. Cross-packaging needs `--runtime` or
`RENDRIX_HOME`; a local `engine/target` build is used only for the host. Only Windows x64 is verified on
hardware.

## Exit codes

`0` success. `1` build, type or runtime error, printed to stderr. `2` unknown command. A single file exits with
its own code.

## Environment variables

| Variable | Effect |
|---|---|
| `RENDRIX_RUNTIME` | Path to the runtime executable |
| `RENDRIX_CLI` | Path to `rendrix` / `rendrix.mjs` used when `rendrix-runtime <dir>` delegates TS/JSX/bare-specifier directories to `rendrix build` |
| `RENDRIX_HOME` | Directory holding `runtime/<platform>-<arch>/` |
| `RENDRIX_CACHE_DIR` | Where compiled single files are kept |
| `RENDRIX_NO_EXEC=1` | Start the runtime as a child process instead of replacing Node with it |
| `RENDRIX_DUMP_FRAME=file.png` | Write the frame the window presents |
| `RENDRIX_TRACE_EVENTS=1` | Log window events |
| `RENDRIX_REDUCED_MOTION=1`, `RENDRIX_CONTRAST_MORE=1`, `RENDRIX_REDUCED_TRANSPARENCY=1` | Answer those media queries |
