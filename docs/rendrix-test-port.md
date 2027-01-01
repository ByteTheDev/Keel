# What became of Rendrix's tests

The Rendrix engine was imported at commit `0714b97`. Merging it into Keel removed the JavaScript
runtime, and with it a set of test files. This lists each one, where its cases went, and which
could not be ported.

Tests of the crates that stayed (`rendrix-css`, `rendrix-core`, `rendrix-gfx`, `rendrix-media`,
`rendrix-sched`) are unchanged.

## Integration tests of `rendrix-runtime`

| Original file | Now | Notes |
|---|---|---|
| `a11y.rs` | `tests/a11y.rs` | Same cases, built from view trees instead of HTML and script. |
| `devtools_protocol.rs` | `tests/devtools.rs` | Protocol cases ported. `Runtime.evaluate` now answers "method not found": there is no script engine. Overlay picking and the inspector snapshot are tested here too. |
| `dx.rs` | `tests/dx.rs`, `tests/devtools.rs` | Hot reload now rebuilds a native program, so "edit CSS/JS without restart" and "a failed update keeps the last good one" became: state survives a new build, state of removed elements is ignored, and the reload signal stays with the runner. A failed compile leaves the running program alone because nothing replaces it. |
| `graphics.rs` | `tests/graphics.rs`, `keel-frontend/src/tests.rs` | Canvas and shader cases are in `graphics.rs`; compute and render cases use the typed API in `keel-frontend`. See "GPU behavior not ported". |
| `mobile.rs` | `tests/mobile.rs` | Ported, including gamepad. |
| `platform.rs` | `tests/platform.rs`, `keel-native/src/tests.rs`, `compiler/tests/` | File drop, accessibility snapshot, several windows. WebSocket, updater and cookie cases moved to `keel-native`. |
| `present.rs` | `tests/present.rs` | All cases. |
| `regression.rs` | `tests/regression.rs` | Deterministic layout, allocation budgets, first frame, mocked dialog, accessibility tree shape. |
| `resize.rs` | `tests/resize.rs` | Ported. |
| `session.rs` | `tests/session.rs` | Input, focus, editing, scrolling, range inputs, view transitions, appearance. |
| `storage.rs` | not ported | It tested `localStorage`. Keel has no `localStorage`; applications use `fs` or `db` (SQLite), which the compiler's tests cover. See below. |
| `expansion.rs` | `keel-native`, `tests/devtools.rs` | It drove Node and web APIs from script. Compression, crypto, processes, files and window commands are tested natively. |
| `native_runtime.rs` | not ported | TypeScript, CommonJS and Node built-ins. |

## Cases with no native counterpart

These tested something that only exists with a script engine:

- `module_errors_surface_with_the_script_name`: script modules.
- `dynamic_import_end_to_end_through_session` (was `#[ignore]`): script modules.
- `stepping_a_range_from_script_is_silent`: scripts setting values. A program sets a value by
  committing a new view, which raises no event by construction.
- `timers_fetch_and_animation_frames_drive_visible_updates`: the timer and frame parts are
  `timers_and_frames_drive_updates`; `fetch` is now `net`, tested against local servers.
- `queued_draws_are_visible_to_every_synchronous_read`: drawings are committed with the view, so
  the test is `committed_draws_are_visible_to_reads_and_export`.
- XMLHttpRequest (data flow, response types, abort and timeout) and FormData multipart encoding:
  web APIs that are not part of `net`.

These were ignored or stubs already: `box_equivalence_patched_vs_full`,
`atlas_recovery_after_forced_overflow`, `child_process_body`.

## `localStorage` cases (`storage.rs`, `store.rs`)

Surviving a killed process, quotas, concurrent writers, importing a legacy JSON file and
recovering from a corrupt database were guarantees of Rendrix's own key-value store. That store
existed to back `localStorage` and was not carried over. SQLite gives durability and concurrent
access through `db`; there is no built-in quota.

## GPU behavior not ported

The typed API does not offer these WebGPU features, so their cases have nothing to test:

- error scopes and `uncapturederror` (errors are returned by the call that caused them);
- render bundles;
- requesting optional features and limits;
- an application-set memory budget;
- mapping buffers (reads are asynchronous copies).

Garbage collection of unreachable resources is replaced by ownership: dropping a value frees it.

Canvas differences: invalid drawing arguments are skipped rather than thrown, and
`canvas_write` has no dirty rectangle.

## `rendrix-js`

`src/tests.rs` had 117 tests of the script bindings. By area:

| Area | Where it is covered now |
|---|---|
| Script language, modules, promises, task budgets, source maps, garbage collection of wrappers, `console` formatting, JSX | Gone with the script engine. |
| DOM manipulation, events, forms, validation, popups, pickers, computed style | `rendrix-host/src/tests.rs`, `tests/session.rs`, `tests/a11y.rs`. |
| Canvas 2D, SVG, 3D scenes | `tests/graphics.rs` and the unchanged `rendrix-gfx` tests. |
| Audio and video elements | The unchanged `rendrix-media` tests cover decoding. The element-level playback events have no dedicated native test. |
| Workers | Keel has `spawn` and channels, covered by compiler tests. |
| `Intl` formatting | Not carried over; there is no locale formatting in Keel. |
| Crypto, compression, WebSocket, processes, cookies, updater, accelerators | `keel-native/src/tests.rs`, `rendrix-host`. |
| Notifications, tray, global shortcuts | The host backends are unchanged; the typed API has a tray menu test. Delivery to the operating system was never tested. |
| Observers (mutation, resize, intersection), custom elements, ranges, `structuredClone`, URL and encoding APIs | Web APIs without a Keel counterpart. |

The unit tests inside the other removed `rendrix-js` modules (`compress`, `crypto_ext`, `fs_ext`,
`net`, `sys`, `sys_macos`, `host`) are ported in `keel-native` for the functions that were
restored. `fs` memory mapping was not restored.

## Other removed crates and files

| File | Outcome |
|---|---|
| `rendrix-native-host/tests/bridge.rs` | Tested the versioned C ABI for plugins. Plugins are now C files linked into the program with `keel_ui.h`; `examples/native_plugin` exercises that. There is no ABI to version. |
| `rendrix-compile` tests | A TypeScript transpiler. Gone. |
| `runtime/src/bundle.rs` tests | JavaScript application bundles. Keel packages a native executable (`keel app package`). |
| `runtime/src/logging.rs` test | Ported: `logs_rotate_and_crash_reports_are_json`. |
| `runtime/benches/pipeline.rs`, `examples/isolation.rs`, `src/bench*.rs` | Benchmarks and measurement harnesses that drove the engine through scripts. Not ported; see `bench/reports/frontend-unification`. |
