# Native API: the rendrix module

```ts
import rendrix, { window, clipboard, fs, dialog, shell, update, globalShortcut, tray, gfx, glass, quit } from "rendrix";
```

| Member | Signature | Permission |
|---|---|---|
| `version` | `string` | |
| `quit` | `() => void` | |
| `window` | `setTitle(title)`, `close()`, `resize(width, height)` | |
| `clipboard` | `readText(): Promise<string>`, `writeText(text): Promise<void>` | |
| `fs` | `readTextFile(path)`, `writeTextFile(path, data)`, `exists(path)`, `readDir(path)` (all promises) | `fs_read` / `fs_write` |
| `dialog` | `showOpenDialog({ title, filters, multiple, properties })`, `showSaveDialog({ title, defaultPath, filters })` → `Promise<string[] \| null>` | |
| `shell` | `openExternal(url)`: `http(s)` and `mailto:` only | |
| `update` | `check(feedUrl, version?)`, `download(url, sha256)`, `install(path)` | |
| `globalShortcut` | `register(accelerator, callback)`, `unregister(accelerator)`, `unregisterAll()`, `isRegistered(accelerator)` | `shortcuts`, desktop only |
| `tray` | `create({ tooltip, icon, menu })` → handle with `update`, `destroy`, `click` and `select` events | `tray`, desktop only |
| `gfx` | `createShader`, `createCompute`, `stats()`, `supported`, `adapter`, `memoryBudget`; see [Shaders](shaders.md) | native targets |
| `glass` | `apply(element, options)`, `css(options)`; see [Liquid glass](liquid-glass.md) | everywhere |

This table is a starting point, not the complete API. The module also exposes `sys`, `env`, `process`, `ipc`, `app`, `db`, `kv`, `preferences`, `credentials`, `net`, `http`, `ws`, `mobile`, `security`, `permissions`, `runtime`, `features`, and `store`. The window and filesystem APIs contain additional methods. See the [type declarations](https://github.com/ByteTheDev/Rendrix/blob/main/packages/types/index.d.ts) for signatures, and [Safety and permissions](safety.md) for capability gates. Platform support varies; a type declaration alone does not guarantee a working backend on every target.

Paths given to `fs` are canonicalised and must lie inside a granted directory. A file selected in a dialog does not automatically grant access to it.

## Example

```ts
import { dialog, fs } from "rendrix";

const picked = await dialog.showOpenDialog({ filters: [{ name: "Text", extensions: ["txt"] }] });
if (picked) console.log(await fs.readTextFile(picked[0]!)); // needs permissions.fs_read to cover the file
```

## 3D scenes

`RendrixScene.createScene(canvasOrSelector, desc)` returns a handle (`update`, `setCamera`, `addBox`,
`addPlane`, `remove`). `desc` has `camera`, `meshes`, `lights` and `background`. A `<rendrix-scene>` element or
`<canvas data-3d>` renders on the GPU; a plain `<canvas>` is rasterized on the CPU. `getContext("webgl")` is a
small subset only.

Several of these APIs are partial or unverified on some platforms; see [Compatibility](compatibility.md).
