# Phase reports

Each phase ends with: what was done, open questions, and the next step.

## Phase A — Specification

### Done

* `SPEC.md`: lexical structure, full EBNF grammar, type system, ownership/move rules,
  projections, effects, concurrency, errors, modules/tests/contracts, `.kli` interfaces,
  diagnostics format and the complete error-code catalog (E0xx–E5xx, each with a mechanical
  fix where one exists), runtime model, stdlib v0 API appendix.
* `examples/`: 20 programs (+2 sibling test files) covering CLI tools, JSON parsing and
  building, two HTTP servers, SQLite access, a worker pool, parallel sum, a persistent BST and
  an index-linked LRU list (linked structures without lifetimes), binary parsing with
  projections, generics, traits, error lifting, TCP, log analysis, rate limiting and C FFI.
* `docs/tokenization.md`: every keyword, operator, primitive type and stdlib name measured with
  tiktoken cl100k_base and o200k_base (`tools/tok/`).
* `docs/rust-comparison.md`: 5 programs in Keel and idiomatic Rust (Rust versions compile and
  run; `cargo fmt`-formatted). Keel uses **22% fewer tokens** overall (17–32% per program).

### Open questions (decisions taken provisionally; each is cheap to flip)

1. **Numeric type names cost 2 tokens.** `i64`, `f64`, `u8`… tokenize as `i`+`64`. The
   reference syntax mandates `f64`, so they are kept. Option (a) keep; (b) make `int` (i64),
   `float` (f64) and `byte` (u8) the canonical 1-token names and keep sized names for the rest;
   (c) accept both (not recommended: two ways to write one thing).
2. **A few stdlib names are 2 tokens** (`starts_with`, `ends_with`, `is_empty`, `sort_by`,
   `ok_or`, `is_digit`…). They were chosen because LLMs already predict them from Rust, which
   should help first-try correctness (priority 2 beats priority 3). Rename to 1-token words?
3. **`+unsafe` propagates to every caller.** Rules 7 and 12, read literally, make any function
   that calls an FFI wrapper `+unsafe` too, so unsafe code cannot be encapsulated behind a safe
   API the way Rust does. Options: (a) keep (most auditable, noisier); (b) add a `trusted`
   marker that stops propagation and is listed by `keel audit`.
4. **`+alloc` semantics.** Allocation is tracked precisely (pushes, interpolation, writes to a
   shared copy-on-write buffer), and *any other declared effect implies `+alloc`*, so only
   otherwise-pure functions write it. Alternative: no implication (more tokens, more E301s).
5. **Concurrency effects.** The fixed effect list has no `+sync`, so `spawn`, `join`, channel
   operations and lock views require `+io`. Add `+sync`?
6. **Receiver markers.** Rule 2 says callers write `mut` at the call site; for method receivers
   (`v.push(x)`) the marker is omitted, since the `.kli` signature shows `mut self`. Require
   `mut v.push(x)` instead?
7. **Semicolons** are tolerated as terminators and deleted by `keel fmt` (improves first-try
   compile rate). Make them a hard error instead?
8. **Implicit moves.** `y := x`, `return x`, struct literal fields and `Some(x)` move without an
   `own` marker; only call arguments need `own`. Require `own` everywhere a move happens?
9. **No imports, public by default** (`_name` is private). Modules are referenced by path and
   found by the compiler. Acceptable?
10. **Variadic query arguments.** The reference line `db.query(sql, id)` needs variadics and an
    implicit `i64 → Val` conversion, which rules 8/11 exclude, so Keel writes
    `db.one(sql, [Int(id)])`. Also, the whole stdlib uses one `Error` enum; `DbErr` in the
    reference is a user type.
11. **`Str` substrings share storage** (O(1), no allocation), which can keep a large buffer
    alive through a small substring.

### Next step

Phase B: the compiler in Rust (`compiler/`), targeting the examples above as its end-to-end
test suite.

## Phase B — Compiler

### Done

* **Pipeline** (`compiler/src`, Rust, no dependencies): lexer → parser with error recovery →
  name resolution → type checker (unification, literal typing from context, coercions, bounds)
  → effect checker → ownership checker (flow-sensitive moves, modes, exclusivity, views) →
  lowering to a C-level IR (monomorphization, zero-on-move drops, both calling conventions,
  `spawn` trampolines, views, `match`, contracts and the test runner) → C11 text → `cc`.
* **Runtime** (`compiler/rt`, ~2,100 lines of C11): strings, copy-on-write Vec/Map/Set,
  boxes, Lock/Chan/Task on pthreads, io/fs/os/time/fmt/math, TCP, SQLite (linked only when the
  program uses `db`), a fork-per-test runner. It is embedded in the compiler and compiled once
  per runtime version into a cache directory.
* **CLI** (minimal; Phase C completes it): `keel build|run|test|check [--json]|emit-c`.
* **Tests** (`cargo test`, 113 tests in all):
  * 70 unit tests covering every pass (lexer, parser, resolve, typeck, effects, ownck, lower,
    cgen, driver, diag) and 36 negative tests (`typeck_errors`, `ownck_errors`);
  * golden tests: one program per error code (**69/69**), compared line for line with the
    expected one-line output; a test fails if a code in the spec's catalog has no golden file;
    a JSON-shape test;
  * 18 run tests (`tests/run`): programs with expected stdout, exit code and stderr (arithmetic
    and panics, strings, Vec/Map/Set and copy-on-write, matching, results, generics, places
    and views, concurrency, contracts, an allocation stress test, common agent patterns);
  * **all 20 examples are compiled to native code and run**: 18 against golden output, and
    both HTTP servers over real sockets.
* **Memory and thread safety, checked**: the whole run suite, examples included, passes with
  zero reports under AddressSanitizer + UBSan + LeakSanitizer (`KEEL_SANITIZE=1 cargo test
  --test run`) and under ThreadSanitizer (`KEEL_SANITIZE=thread`).
* **Speed**: `keel check` on a 9,700-line program takes 73 ms (release build); building it
  natively takes 0.19 s, since only reachable instances are emitted.
* **Bugs the end-to-end and golden tests found and fixed**:
  * a `mut` argument could be passed as a copy when a later argument had side effects;
  * `main() !E` leaked its error value;
  * `Task<()>.join()` generated a call missing an argument;
  * `if n {}` with `n := 3` and `Vec<i64, i64>` were accepted without an error;
  * several diagnostics reported the wrong code or cascaded (E106, E416, E419, E012, E302).

### Decisions taken in this phase (provisional; each is cheap to flip)

1. **Syntax errors stop checking**, as in Go. Until every file parses, only E0xx codes are
   reported, so agents never see type errors caused by parser recovery. `a < b < c` recovers as
   `a < b && b < c` and offers that as the fix.
2. **A temporary `match` scrutinee is owned** by the match, so arms may move out of it
   (`match f() { Some(s) => s }`).
3. **Every check is on in every build.** Overflow, division by zero, shift range, conversion
   range and bounds checks all panic. There is no unchecked release mode.
4. **Panics in standard-library functions report the user's call site**, like Rust's
   `#[track_caller]`.
5. **Output format of `{x}`:**
   * strings print raw at the top level and quoted inside containers (`["a"]`);
   * floats print the shortest round-trip form, with `.0` added to integral values (`1.0`,
     `0.30000000000000004`, `1e+21`);
   * structs print as `P{x: 1}`, variants as `Some(1)`, maps as `{k: v}`.
6. **`json.encode` writes integral numbers without a fraction** (`1`, not `1.0`).
7. **stdout is line-buffered**, as in Rust, so a server's "listening" line shows up at once.
   `panic` and `os.exit` flush it.
8. **`extern "c"` Str arguments** are passed as temporary NUL-terminated copies, so a Str
   containing NUL is cut at that byte on the C side.
9. **`Tx.new(0)` behaves as capacity 1.** There are no rendezvous channels.

### Open questions (resolved after the report)

The first three were decided as follows and are implemented, specified and tested:

1. **Unit type: `()`** (option a). `Vec<Task<()>>` now works, and `fn f() ()` is the same as
   `fn f()`. Diagnostics print unit as `()`.
2. **Channels split into `Tx<T>` (send) and `Chan<T>` (receive)** (option b).
   * `Tx<T>.new(cap)` creates the channel and returns its first sender.
   * `tx.copy()` adds a sender; `tx.receiver()` and `ch.copy()` add receivers.
   * The channel closes when its last sender is dropped (or `tx.close()` gives one up early).
     There is no other `close`, so a producer cannot forget it.
   * `send` returns `false`, dropping the value, once every receiver is gone.
   * Why channels are created from the sender: senders can then only come from live senders,
     so closing happens exactly once. An intermediate design, `ch.sender()` made from the
     receiver, raced: a channel could close before a later sender was made. TSan caught it in
     `tests/run/concurrency.kl`.
   * Calling `send`/`close`/`new` on `Chan`, or `recv` on `Tx`, gives an E105 that names the
     right call.
3. **Lock-order checker in the runtime.**
   * Nested lock views record held→taken edges, with call sites, in a global graph.
   * Taking a lock that closes a cycle panics with
     `lock order inversion (potential deadlock): taking lock #a while holding lock #b, but lock #a was taken before lock #b at <site>`.
     This happens on the first inverted acquisition, even if that run would not have deadlocked.
   * Edges are removed when a lock is freed.
   * Unnested locking never touches the graph.
   * Tests: `tests/run/lock_order.kl` (direct A→B / B→A) and `tests/run/lock_cycle.kl`
     (A→B, B→C, C→A).

Also fixed along the way:
* **Runtime cache race.** When parallel threads of one process compiled the runtime, they
  shared a temporary directory. This was latent, and the new runtime hash exposed it under the
  sanitizers.
* **`keel check --json file.kl`** now accepts flags before the file.

4. The 44 remaining `cargo clippy` warnings are style-only and will be cleaned up during Phase C.

### Next step

Phase C: the full CLI. That means:
* `keel fmt`, the single canonical formatter;
* project mode: a `src/` tree of modules, `src/main.kl`;
* `keel check --json` over a project;
* `keel audit`, listing every `unsafe` block with its reason and its effect path;
* `keel iface`, generating `.kli` files;
* a regression test that checks 10k lines in under 1 s.

## Phase C — CLI tooling

### Done

* **Project mode.** Every command accepts a `.kl` file or a project directory (default `.`).
  * Sources live in `dir/src`, or in `dir` itself if it has no `src`.
  * A module is named by its file stem, and directories only organize files.
  * `x.test.kl` belongs to module `x`.
  * Two files with the same stem are E505.
  * `examples/todo` is a three-module project with a nested directory, tests, a contract and
    a test of a private helper.
* **`keel fmt [paths...] [--check]`** (`src/fmt.rs`): one canonical layout that keeps the
  author's line breaks.
  * It refuses files that do not parse.
  * It refuses any result that does not re-lex to exactly the same tokens and comments, so it
    cannot change meaning.
  * Every example, stdlib file and run test was already canonical (no diff).
  * A round-trip test mangles each of those ~40 files and requires `fmt` to restore it exactly
    and to be idempotent. Mangling means: no indentation, a space between every pair of tokens,
    and doubled blank lines.
* **`keel iface [--check]`** (`src/iface.rs`) writes `.kli` interface files.
  * Each file lists the public declarations with full canonical signatures and the first line
    of each doc comment.
  * Struct private fields are shown as `..`.
  * In a project, `build`/`run`/`check`/`test` keep the `.kli` files current.
  * `--check` is for CI.
* **`keel audit [--json]`** (`src/audit.rs`) lists every `unsafe` block with its reason, every
  `extern "c"` declaration, and every `+unsafe` function.
  * Each entry shows the shortest call path from `main`, built from the type checker's
    resolved calls.
  * Because `+unsafe` must be declared along that path, the path is the effect path.
* **`keel check --json`** works for projects. Flags may come before or after the path.
  `keel run [path] [args...]` passes the remaining arguments to the program.
* **Performance:** checking 10,047 generated lines takes 0.074 s in a release build and 0.31 s
  in the unoptimized test build.
  * The generated program has structs, enums, generics, matches, results, views, locks and
    `spawn`.
  * A regression test enforces under 1 s, even in debug.
  * `keel build` on the same file takes 0.22 s.
* **Quality:** `cargo clippy --all-targets` is clean (44 → 0 warnings).
* **Tests:** 129 `cargo test` tests in all. New since Phase B:
  * CLI tests (7);
  * fmt round-trip tests (2);
  * the perf test (1);
  * unit tests for fmt, iface and audit;
  * a golden file for E505.

### Found and fixed along the way

* A line ending in `+unsafe` (an `extern` declaration) got no statement terminator, so the next
  item failed to parse.
* `Option.is_some/is_none` and `Result.is_ok/is_err/err` were missing from the prelude.

### Decisions taken in this phase (provisional; each is cheap to flip)

1. **Module names are file stems.** The spec said `src/net/http_util.kl` is module
   `net.http_util`. That collides with expression syntax (`a.b.f()` is a field access, and
   `net` is already a standard module) and costs tokens at every call. Now it is
   `http_util`; directories only organize, and clashes are E505.
2. **`fmt` preserves line breaks** (as gofmt does) and never joins or splits lines.
   Statements end at newlines, so a line-breaking formatter would have to re-derive statement
   boundaries. Empty braces are written `{}`.
3. **`.kli` files are refreshed by every project build/check.** Single-file programs get them
   only from `keel iface`, so checking an example does not litter the repository.
4. **Constants are lowercase** (`limit := 10`), as the grammar already said. Uppercase names
   are type names.

### Next step

Phase D: complete the standard library v0 and the C FFI.

## Phase D — Standard library v0 and C FFI

### Done

* **Standard library v0 is complete and verified.**
  * Every function in SPEC §17 is exercised and checked by `tests/run/stdlib.kl`, about 150
    assertions. That covers Str, Vec and slices, the byte readers, Map, Set, Option/Result,
    numbers and conversions, fmt, math, fs (round-trips and error paths), time, os, io and
    json (parse, navigate, build, encode, errors).
  * All 150 passed on the first run. The only gaps found (in Phase C) were the predicates
    `Option.is_some/is_none` and `Result.is_ok/is_err/err`, now added.
* **C FFI** (SPEC §13.1):
  * `extern "c:lib"` links a C library right where its functions are declared (`-llib`). A
    zlib `crc32` call through `extern "c:z"` matches Python's `zlib.crc32`.
  * A project's `.c` files, or the sibling `x.c` of a single file, are compiled and linked
    automatically.
  * Only C-compatible types cross; anything else is the new **E506**.
  * Allowed types: numbers, `bool`, `ptr` (opaque), `Str` (a NUL-terminated copy), and
    `[]T`/`mut []T` of numbers (a pointer to the elements). A `mut` buffer is made unique by
    copy-on-write first, so C writes only memory the call owns.
  * Results may be `Str` (copied; NULL becomes `""`) and `?Str` (NULL is `None`).
* **Tests:**
  * `tests/run/ffi.kl` with its `ffi.c` covers: a C shim summing a `[]i64` (whole and as a
    sub-slice), C writing into a `mut []u8` buffer, a `?Str` returning NULL and non-NULL,
    `getenv`, an opaque counter object handled through `ptr`, and `extern "c:m"`.
  * There is a golden file for E506.
  * The run suite, now including `ffi.kl` and `stdlib.kl`, is clean under ASan + UBSan +
    LSan and TSan.

### Decisions taken in this phase (provisional; each is cheap to flip)

1. **Libraries are named in the ABI string** (`extern "c:z"`), not in a build file or a CLI
   flag. An agent then sees where a symbol comes from at its declaration, and `keel audit`
   shows it.
2. **No structs by value, callbacks or variadics in v0.** Each needs layout or calling
   convention guarantees that Keel does not make yet. The workaround (a small C shim in a `.c`
   file next to the program) is one step and keeps the unsafe surface visible.
3. A NULL `Str` result becomes `""` instead of undefined behavior. Use `?Str` to tell NULL
   apart from an empty string.

### Next step

Phase E: AGENT_GUIDE.md under 1500 tokens (done, see below).

---

## Phase E: agent guide

### What was built

* **`AGENT_GUIDE.md` is 1497 tokens in cl100k and 1498 in o200k** (after Phase F added the
  `Ok(())` habit and E210 to it). Measure it with
  `node tools/tok/tok.mjs files AGENT_GUIDE.md`. It covers, in order:
  * the check, fix, test loop;
  * one program that shows every core form: structs, enums, exhaustive match, methods,
    generics with a bound, `?T`, `!Error` with `?`, the `mut`/`own` modes at definition and
    call, interpolation and constants;
  * ownership, effects, errors, concurrency (channels, spawn, `Lock` view), tests and
    contracts, and unsafe/FFI;
  * a table of Rust/Go/TypeScript habits that fail, each with its Keel form.
* **`tests/guide.rs` keeps the guide honest.**
  * Every ` ```keel ` block in the guide is a complete program that must `keel run`
    successfully.
  * The ` ```keel-test ` block must pass `keel test` against the first program.
  * A word-count guard fails the test when the guide grows enough that its token count
    needs re-measuring.

### Findings

Running the guide's own first draft through the compiler caught a mistake in it: a function
that used string interpolation lacked `+alloc`. E301 named the fix. This is the kind of slip
the guide exists to prevent, which is why its examples are tests and not prose.

### Next step

Phase F: the 30-task benchmark (done, see below).

---

## Phase F: benchmark

### What was built

* **The task suite:**
  * [bench/tasks](../bench/tasks) holds 30 tasks, each with a spec, inputs, expected output,
    and solutions in Keel, Rust and Go (90 programs).
  * `bench/run.py` builds every solution, checks stdout and the exit status, counts tokens
    (cl100k and o200k), and times the 14 compute-heavy tasks. It writes `bench/results.json`
    and `bench/results.md`.
  * `tests/bench.rs` keeps the Keel solutions passing under `cargo test`.
* **The safety suite:** [bench/safety](../bench/safety) has 10 bug classes in all three
  languages. `bench/safety/run.py` records whether each was stopped at compile time, at run
  time, or not at all.
* **[BENCHMARK.md](../BENCHMARK.md)** reports the results with method and threats to validity;
  **[bench/attempts.md](../bench/attempts.md)** logs every first-attempt failure.

### Results

| | Keel | Rust | Go |
|---|---|---|---|
| Correct (final) | 30/30 | 30/30 | 30/30 |
| First attempt | 20/30 | 28/30 | 29/30 |
| Tokens (o200k, total) | 8,997 | 9,726 | 9,516 |
| Run time (geometric mean) | 1.61× Rust, 0.98× Go | 1 | |
| Bug classes stopped at compile time / not stopped | 6 / 0 | 4 / 4 | 0 / 7 |

### What the benchmark changed

* **Compiler bug:** `push(false)` produced `&false` in C. Literals passed by pointer now get a
  temporary (`is_c_var`), with regression test `tests/run/literal_args.kl`.
* **Performance:**
  * Inline fast paths for `Vec.push`, element writes, `Str.push`/`push_byte` and `swap`. Slow
    paths take and return the Vec by value, so Vec variables stay in registers.
  * Unshared drops skip the atomic RMW (`k_rc_release`).
  * Block-buffered stdout off a terminal, flushed before the program blocks (10× faster output
    into pipes).
  * A malloc-free held-lock stack in the lock-order checker.
  * Overall: matmul 2.0×, n-body 3.0×, primes 2.9× and base64 2.2× faster than at the start of
    the phase.
* **Diagnostics:** E003 explains that `()` is not a value (`Ok(())`).
* **Standard library:** `Error.msg()`, `fmt.zpad`, `io.flush`, integer `wrap_add` / `wrap_sub` /
  `wrap_mul`.
* **Spec:**
  * `os.args()[0]` is the program path.
  * Stdout buffering is documented (§13), along with the new functions (§17).
* **AGENT_GUIDE.md** gained the `Ok(())` habit and E210, and stays at 1,497/1,498 tokens.

### Verification

* `cargo test`: 131 tests pass, including the 30 Keel benchmark solutions.
* `KEEL_SANITIZE=1` and `KEEL_SANITIZE=thread` run tests are clean.
* All 30 benchmark Keel solutions are clean under ASan + UBSan; the three concurrent ones are
  clean under TSan.
* `cargo clippy --all-targets` reports no warnings.

### Open items (not blocking)

* **Hoisting the copy-on-write uniqueness check and the bounds checks out of loops.** This is
  where most of the remaining 1.6× gap to Rust is: matmul 3.4×, collatz 1.8×.
* **A binary heap in the standard library.** Its absence is the largest token loss: Dijkstra
  is 1.43× Rust's size.
* **Allocation-free `fmt` helpers.** hexdump is 3× Rust because `fmt.hex`/`zpad` allocate per
  byte.

## Phase G: token reduction

Phase F measured Keel solutions at only 5-7% fewer tokens than Rust and Go. This phase changed
the language where the 30 solutions spent tokens on ceremony, then rewrote the Keel solutions
(same algorithms). Result: 8,997 → 7,596 tokens (-16%); Keel is now 0.78× Rust and 0.80× Go.

### Changes

* **Implicit allocation.** `+alloc` is accepted but never required (effects.rs masks it out).
  Allocation is still tracked for contracts. `+io` and the other effects are unchanged, so the
  `hidden_effect` safety case still fails to compile.
* **`int` and `float`** are names for `i64` and `f64` (one token after a space; `i64` is two).
* **Grouped parameters and fields:** `fn f(a, b int)`, `struct P { x, y int }` (parser).
* **Positional struct construction:** `P(1, 2)` becomes `P{x: 1, y: 2}` in a desugaring pass
  before name resolution (src/desugar.rs), unless an enum variant has the same name.
* **Postfix `!`** (no space before it) is `.unwrap()`. The lexer lets a line end after it; the
  formatter keeps it attached.
* **`[x; n]`** is `Vec.fill(n, x)` (new prelude function).
* **`m[k] op= v`** on a missing map key starts from the zero value (numbers) or `""` (Str),
  using the existing `k_map_entry` insert path.
* **Implicit `Err`:** where `T !E` is expected, an `E` value that cannot be a `T` is wrapped in
  `Err` (typeck `coerce`, lower `coerce`), like the existing `Some`/`Ok` wrapping.
* **Struct ordering:** structs whose fields are all `Ord` compare field by field (generated
  `kg5_` glue); `sort()`, `<` and generic `T: Ord` work on them.
* **Library:** `input()`, `Str.words()`, `Heap<T>` (min-heap), `fmt.base64`, `Vec.fill`.

### Verification

* `cargo test` passes; new end-to-end test `tests/run/terse.kl` covers every new form.
* `KEEL_SANITIZE=1 cargo test --test run` is clean.
* All 30 benchmark tasks are correct in all three languages; the safety suite is unchanged.
* AGENT_GUIDE.md teaches the new forms and stays under 1,500 tokens.

### Costs

* A function signature no longer shows whether it allocates.
* `wc` got slower (0.013 s → 0.023 s) because `words()` builds a list where the old solution
  counted in place; other timed tasks are unchanged or within noise.

## Phase H: second token pass, Windows, installers

### Language

Result: 7,596 → 6,598 tokens over the 30 solutions (-13%); Keel is now 0.68× Rust and 0.69× Go.
[BENCHMARK.md](../BENCHMARK.md#token-reduction) lists the changes. Where they live:

* **Parser only:** top-level statements (an implicit `main`), `i++`, `if x := e`, `while x := e`,
  `??`, range comparisons, `in`, `for i in n`, `{}`, `print(a, b)`. They desugar to `match`, calls
  and assignments, so later passes know nothing about them.
* **Optional `()`:** the type checker records the places where a name resolved to a method or a
  parameterless function, and `desugar::finish` inserts the calls before the effect pass.
* **Implicit copies:** the ownership checker tries each unmarked use of plain data as a move and
  turns it into a copy when the move would be an error, repeating per function until nothing
  changes. Values with a handle or a type parameter inside keep the old rules, since copying them
  is observable (a second sender keeps a channel open) or impossible.

### Windows and installers

* The runtime builds with mingw-w64: binary stdio, UTF-8 arguments, paths and console, Winsock,
  and a test runner that re-executes itself where Linux forks.
* `keel` finds a C compiler in `KEEL_CC`, then `../toolchain/bin/gcc` next to itself, then `CC`,
  then PATH. SQLite is compiled in only for programs that use `db`.
* `installer/windows/build.ps1` builds a setup.exe (Inno Setup, per user, no administrator rights)
  with a trimmed, hash-pinned w64devkit gcc and a static SQLite. `installer/install.sh` and
  `installer/install.ps1` download a release and check its SHA-256.
  `.github/workflows/release.yml` builds, tests and publishes all of them for a `v*` tag.
