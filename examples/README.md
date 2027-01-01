# Keel examples

Twenty programs that together exercise every part of the v0 specification. Run one with
`keel run examples/<name>.kl`; run a sibling test file with `keel test examples/<name>.kl`.

| # | File | Covers |
|---|------|--------|
| 1 | `hello.kl` | functions, interpolation, `os.args`, early `return`, indexed `for` |
| 2 | `wc.kl` | **CLI tool**: stdin/file input, byte scanning, Copy structs, `!Error` main |
| 3 | `grep.kl` | **CLI tool**: exit codes, `match` on results, `log`, `os.exit` |
| 4 | `json_config.kl` | **JSON parsing** into a typed struct, validation, nested patterns |
| 5 | `json_build.kl` | JSON construction, serialization, round trip, structural `==` |
| 6 | `http_hello.kl` | **HTTP server**, `Lock` counter, `view mut` on a lock |
| 7 | `http_kv.kl` | HTTP key-value store, shared state, `view` as an expression |
| 8 | `db_users.kl` | **DB access** (SQLite): schema, CRUD, `mut db` parameters, `Val` args |
| 9 | `worker_pool.kl` | **Concurrent worker pool**: channels, `spawn`, `join`, `for x in own v` |
| 10 | `parallel_sum.kl` | spawn with O(1) copy-on-write shares of immutable data |
| 11 | `bst.kl` (+ `bst.test.kl`) | **Linked data structure without lifetimes**: recursive enum, persistence, tests, contracts |
| 12 | `lru.kl` | Doubly linked list with index links, `mut self` methods, private `_` methods |
| 13 | `binparse.kl` | **Binary buffer parsing with projections** (`view h in buf[0..8]`, `[]u8` params) |
| 14 | `shapes.kl` | enums, exhaustive `match`, structural traits, bounded generics |
| 15 | `generics.kl` | generic structs and methods, `Ord` bound, function values |
| 16 | `errors.kl` | custom error enum, `?` with automatic lifting of `Error` |
| 17 | `tcp_echo.kl` | TCP server and client, resources (`Conn`, `Listener`), detached tasks |
| 18 | `log_stats.kl` | log parsing, `Map` aggregation, `view mut` into a map entry, percentiles |
| 19 | `rate_limiter.kl` (+ test) | token bucket with injected time, pure core logic, contracts |
| 20 | `ffi.kl` | C FFI: `extern "c"`, `unsafe { } reason`, `+unsafe` propagation |

Programs with a window or with files beside them:

| Example | Covers |
|---|---|
| `native_counter.kl` | the smallest window, with a button |
| `native_models.kl` | several animated glTF models, crossfades, live copies, morph targets |
| `physics_drop.kl` | `physics` without a window: bodies, a character, contacts, a ray |
| `outpost/` | a small 3D game: animator, physics, third-person camera, tests |
| `worlds/` | five 3D scenes |
| `frontend_showcase/`, `fullstack_notes/` | the whole frontend; a window with a database worker |
