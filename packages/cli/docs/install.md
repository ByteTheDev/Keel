# Install

```sh
npm install -g @renasine-studios/rendrix
```

Node.js 18 or newer is the only requirement. npm also installs the prebuilt native runtime for your system,
so Rust, Cargo, a C++ compiler and manual downloads are not needed.

```sh
echo 'console.log("hello", rendrix.args)' > hello.js
rendrix run hello.js world      # one file, no project
rendrix init my-app             # a project with a window
cd my-app && rendrix dev
```

Other package managers:

```sh
npx @renasine-studios/rendrix run app.ts          # without installing
pnpm add -g @renasine-studios/rendrix
yarn global add @renasine-studios/rendrix          # Yarn 1
bun add -g @renasine-studios/rendrix
```

Keep optional dependencies on (the default): the runtime is one. `--omit=optional` and `--no-optional` leave it out.

## Install script

```sh
curl -fsSL https://rendrix.pages.dev/install.sh | sh      # macOS and Linux
irm https://rendrix.pages.dev/install.ps1 | iex           # Windows PowerShell
```

Both run the npm command above and then ask: **Do you want to install the MCP server?** Nothing is configured
unless you answer yes.

## Platforms

| Platform | Needs | How it is tested |
|---|---|---|
| macOS arm64 | macOS 11 or newer | Release CI, and by hand on an Apple M6 |
| macOS x64 | macOS 11 or newer | Release CI only |
| Linux x64, arm64 | glibc 2.35 or newer (Ubuntu 22.04, Debian 12), `libasound2`, `libudev1`, `libstdc++6` | Release CI only |
| Windows x64 | Windows 10 or newer | Release CI only |

Rendering also needs a GPU driver for Metal, DirectX 12 or Vulkan (on Linux without one, Mesa's software
driver `mesa-vulkan-drivers` works). Scripts that draw nothing do not.

Not supported by the prebuilt packages: Alpine and other musl systems, Windows on ARM, 32-bit and other
architectures. There, build the runtime from the repository and point `RENDRIX_RUNTIME` at it.

## If something is wrong

`rendrix doctor` checks the installed runtime against its recorded SHA-256, the GPU and the system.

| Message | Fix |
|---|---|
| The optional dependency `…rendrix-runtime-<platform>` is not installed | Reinstall without `--omit=optional`. A `node_modules` copied from another system has the wrong one |
| The runtime needs `libasound.so.2` | `sudo apt-get install libasound2` (`libasound2t64` on newer releases) |
| The runtime is damaged, or its version differs from the CLI's | Reinstall the package |

More in [Troubleshooting](troubleshooting.md). Yarn 2+ can hold back packages published in the last day (`npmMinimalAgeGate`), which includes a new runtime.

## MCP server

The server is read-only and gives an AI assistant the tools `list_docs`, `search_docs` and `read_doc`.

```sh
rendrix setup                          # asks before changing anything
rendrix mcp install --client claude    # Claude Code, no questions
rendrix mcp install --client cursor    # Cursor, no questions
```

Agents without a terminal: `rendrix setup` changes nothing and prints these instructions. Ask the person you
work for before installing. Other clients and configuration are in [Working with agents](agents.md).

## Read everything without installing

```sh
curl -L https://rendrix.pages.dev/documentation.html
```

The response contains every documentation page as Markdown. Use `-L`: the host redirects `.html` addresses.
