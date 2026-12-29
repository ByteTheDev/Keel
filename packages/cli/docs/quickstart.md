# Quickstart

## Requirements

* Node.js 18 or newer.
* A GPU driver for Vulkan, Metal or DirectX 12, to draw.

```sh
npm install -g @renasine-studios/rendrix
rendrix doctor
```

That includes the native runtime; see [Install](install.md) for supported platforms.

## Run a file

```sh
echo 'console.log("hello", ...rendrix.args)' > hello.js
rendrix run hello.js world
```

## Work on Rendrix itself (from a repository checkout)

This needs Rust (stable) and a C/C++ toolchain.

```sh
git clone https://github.com/ByteTheDev/Rendrix
cd Rendrix
npm install
npm run runtime                                  # cargo build --release -p rendrix-runtime
node packages/cli/bin/rendrix.mjs doctor
```

The CLI looks for the runtime in `RENDRIX_RUNTIME`, then (in a checkout) `engine/target/{release,debug}`, then
the installed platform package, then `$RENDRIX_HOME/runtime/<platform>-<arch>/`.

## Create an app

```sh
rendrix init my-app              # --template app (default) | form | list-detail | 3d | webgpu | shader-playground
cd my-app
rendrix dev                      # native window; rebuilds and hot-swaps on change
```

Inside a checkout, `rendrix` means `node <repo>/packages/cli/bin/rendrix.mjs`.

## A complete app

```tsx
import { render } from "rendrix/jsx-runtime";

let clicks = 0;
const label = (<p id="label">No clicks yet.</p>) as HTMLParagraphElement;

render(
  <main>
    <h1>Hello, Rendrix</h1>
    {label}
    <button id="go" onClick={() => { label.textContent = `Clicked ${++clicks} times.`; }}>Click me</button>
  </main>,
  document.getElementById("root")!,
);
```

## Check, build, ship

```sh
rendrix check                    # type-check and report unsupported CSS
rendrix build                    # dist/my-app.rdxapp
rendrix run                      # build and run once
rendrix package                  # one standalone executable, no Node or browser needed
```
