# JavaScript runtime and JSX

## Engine

Native builds run QuickJS (ES2023, ES modules, top-level `await`, dynamic `import()`). Every Web API is
JavaScript in a prelude, built on one native entry point, `__native(op, ...args)`. The web target uses the
browser's own engine behind the same interface.

## JSX builds DOM directly

`<div class="a">hi</div>` compiles to `jsx("div", …)` from `rendrix/jsx-runtime`, which calls
`document.createElement` and returns the node.

* A function component is called **once** and returns a node. There are no hooks and no re-render.
* `render(node, container)` replaces the container's children. `node` may be a function returning a node.
* `on<Event>` props with a function become `addEventListener`; `onDoubleClick` maps to `dblclick`.
* `class` and `className` accept a string or an array; falsy array entries are dropped.
* `style` accepts a string or an object; keys starting with `--` set custom properties.
* `ref` accepts a callback or `{ current }`.
* `value`, `checked` and `selected` are set as properties.
* `false`, `null` and `undefined` attributes and children are omitted.
* `htmlFor` becomes `for`; `dangerouslySetInnerHTML={{ __html }}` sets `innerHTML`.

## Updating the UI

```tsx
const list = (<ul />) as HTMLUListElement;
const items: string[] = [];

function add(item: string) {
  items.push(item);
  list.replaceChildren(...items.map((text) => <li>{text}</li>));
}
```

For framework-managed updates, see [Framework adapters](adapters.md). Their APIs and compatibility differ from the direct-DOM JSX runtime.

## Web APIs

Available: DOM and events, `MutationObserver`, `ResizeObserver`, `IntersectionObserver`, Shadow DOM and
custom elements (minimal), timers, `requestAnimationFrame`, promises, `fetch` with `FormData` and cookies,
`WebSocket`, `URL`, `localStorage`, `AbortController`, `TextEncoder`/`TextDecoder`, `structuredClone`,
`matchMedia`, `crypto.getRandomValues` and `subtle.digest`, Canvas 2D, [WebGPU](webgpu.md), dedicated `Worker`,
`XMLHttpRequest` (asynchronous only) and durable `localStorage` (`rendrix.store` reports its quota).

Availability varies by API and target; consult the compatibility matrix rather than assuming browser parity. Node and Bun APIs are not provided.
See [Compatibility](compatibility.md) for the partial ones.

## Permissions at run time

`fetch` to `http(s)` rejects with a `TypeError` unless `permissions.network` is true. Loopback WebSockets are
always allowed.
