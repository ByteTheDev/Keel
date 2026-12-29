# Framework adapters

Rendrix's default JSX runtime creates DOM nodes directly and does not provide framework state or automatic re-rendering. Optional adapters let React, Solid and Vue drive the Rendrix DOM; they do not add a browser or make unsupported Web APIs available.

## Choose an adapter

The repository includes `packages/react-adapter`, `packages/solid-adapter`, and `packages/vue-adapter`, with corresponding contact applications in `examples/`. React and Solid have adapter test suites; Vue is experimental. Check the [framework adapter compatibility matrix](compatibility.md) and each adapter's README for current limitations and pinned framework versions before adopting one.

## Run an example from a checkout

```sh
npm install
npm run runtime
node packages/cli/bin/rendrix.mjs dev examples/react-contacts
```

The runtime needs a supported GPU environment. To exercise an example headlessly, use its `e2e.json` with `rendrix run --headless --script`; see [Headless testing](headless.md). Adapter tests may skip when no runtime is available, so check their output rather than assuming a skipped test exercised the engine.

## JSX and updates

The build defaults to `rendrix` as its JSX import source. A React adapter file can opt in with a leading `/** @jsxImportSource rendrix-react-adapter */` comment and import its render and state APIs from the adapter. Configure the project's TypeScript JSX settings consistently so type checking agrees with the build. The Solid example uses `h` directly; its dynamic props follow Solid's rules, rather than the direct-DOM JSX rules.

See the [adapter guide in the repository](https://github.com/ByteTheDev/Rendrix/blob/main/docs/ADAPTERS.md) and the example projects for complete setup and framework-specific patterns.
