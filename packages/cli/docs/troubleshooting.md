# Troubleshooting

Start with `rendrix doctor` in the project directory. It checks the CLI, runtime, GPU and project configuration and provides remediation hints. Use `rendrix doctor --json` for a machine-readable report. `rendrix info --json` provides a broader status summary. Include the command, error output, operating system, architecture, CLI version and doctor output when reporting a problem; remove private paths or data first.

## Installation and runtime

If `rendrix` is not found, verify Node.js 18 or newer is installed and the npm global binary directory is on your PATH. Restart the terminal after changing PATH. In a checkout, use `node packages/cli/bin/rendrix.mjs` after installing workspace dependencies.

If the runtime is missing, check whether npm installed optional dependencies. The CLI searches `RENDRIX_RUNTIME`, checkout release and debug builds, the installed platform package, and `RENDRIX_HOME` in that order for the host. An old explicit `RENDRIX_RUNTIME` can select an unintended binary. Build the runtime from a checkout or point the variable at a compatible executable. See [Install](install.md) and [Quickstart](quickstart.md).

## Build and type errors

Run `rendrix check` and fix the first diagnostic, then run `rendrix build`. Check the project's `tsconfig.json` and entry script path. Imports must be resolvable ES modules: Node built-ins, remote module imports and CommonJS are not supported by the project build pipeline (`rendrix run file.ts` handles npm, CommonJS and `node:` imports). An npm package that works in a browser bundler may still depend on an unavailable API. See [Build pipeline](pipeline.md) and [Compatibility](compatibility.md).

`--no-typecheck` skips type checking for a build; it does not add missing runtime APIs or fix unresolved imports. Use it to isolate a type-checking issue, not as evidence the app works.

## Blank window or unexpected layout

Check the terminal for script and asset errors. Verify that `index.html` contains the expected root element and references the intended module and stylesheets. Use `rendrix dev --devtools` and toggle the inspector with F12 or Ctrl+Shift+I to inspect the DOM, computed styles and box model. Run `rendrix check --strict` to surface unsupported CSS declarations. Check the compatibility matrix for partial CSS and DOM support.

JSX creates DOM nodes directly: a component is called once, so changing a local variable does not automatically update the screen. Update the DOM explicitly or use a supported adapter. See [JavaScript runtime and JSX](javascript.md).

## Permissions and data

A network request or filesystem operation may be denied by the project manifest. Grant only the capabilities and directories the app needs, then restart it. A file selected by a dialog is not automatically added to filesystem permissions. Relative bundled assets are separate from network access. Consult [Safety and permissions](safety.md) for the actual gates and limitations.

If saved data appears missing, check the app name and `RENDRIX_STORAGE_DIR`: both affect where data is stored. `sessionStorage` does not survive a process restart. See [Storage](storage.md).

## Headless runs and packaging

Headless rendering still needs a GPU adapter. Create the screenshot directory before running a script, check the runtime output, and use `--inspect` or the devtools protocol to inspect state. See [Headless testing](headless.md).

Packaging for a different target needs a suitable target runtime; a host build is not a cross-compiled runtime. Packaging does not automatically make an application signed or guarantee it will run on an unverified platform. Test the artifact on the target system. See [CLI reference](cli.md), [Build pipeline](pipeline.md), and [Mobile](mobile.md).
