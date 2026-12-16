# Keel vs Rust vs Go: 30-task benchmark

Phase F of the Keel project. Thirty small but realistic programs were each written in Keel,
Rust and Go. Every program is checked for correctness, measured in tokens, and (for the
compute-heavy ones) timed. Ten common bug classes were also written in all three languages to
see where each language stops them. Everything here is reproducible with two commands (see
[Reproduce](#reproduce)).

## Results at a glance

| Axis | Keel | Rust | Go |
|---|---|---|---|
| Correct solutions (final) | 30/30 | 30/30 | 30/30 |
| Passed on the first attempt (build and output) | 20/30 | 28/30 | 29/30 |
| Failures caught before running | 7 of 10 (one more was a compiler bug) | 0 of 2 | 0 of 1 |
| Tokens, all 30 solutions (o200k) | **8,997** | 9,726 (Keel = 0.93×) | 9,516 (Keel = 0.95×) |
| Fewer tokens than the other language in | | 24 of 30 tasks | 22 of 30 tasks |
| Run time, geometric mean over 14 timed tasks | 1.61× Rust | 1.00 | Keel = 0.98× Go |
| Binary size (typical) | 75 KB | 4.3 MB | 2.2 MB |
| Bug classes stopped at compile time (of 10) | **6** | 4 | 0 |
| Bug classes not stopped at all (of 10) | **0** | 4 | 7 |

The short version:

* **Safety:** Keel stopped every one of the ten bug classes: six at compile time, three at run
  time, and one (an unclosed channel) cannot be written. Rust missed four (ignored error,
  integer overflow in release builds, an undeclared side effect, a lock-order inversion). Go
  missed seven.
* **Correctness for an agent:** Keel had more first-attempt failures than Rust or Go. This is
  expected for a language with no training data, written from a 1,500-token guide. But 7 of
  its 10 failures were compile-time diagnostics that named the fix, and each was fixed in
  one more attempt. The wrong outputs that compiled cleanly were spread across languages:
  one in Rust, one in Keel, one shared by all three.
* **Tokens:** Keel solutions are 5-7% smaller. The gain is smaller than the keyword-level
  analysis in [docs/tokenization.md](docs/tokenization.md) suggests. Program text is dominated
  by names, literals and logic, which no syntax can shorten.
* **Performance:** Keel is on par with Go and 1.6× slower than Rust on average, with no GC and
  binaries 30-55× smaller. The gap to Rust comes from checks Rust does not make in release
  builds (see [Performance](#performance)).

## Method

* **Tasks** ([bench/tasks](bench/tasks)): text processing (word counts, CSV, columns,
  INI, hex dump, base64, RLE), algorithms (sieve, Collatz, matrix multiply, n-body, binary
  trees, BFS, Dijkstra, topological sort, edit distance), parsing and error handling (bracket
  checker, RPN and infix calculators, a bank ledger, a transactional key-value store, Roman
  numerals), files and process status, generics, and concurrency (parallel sum, a channel
  worker pool, a lock-protected shared map). Each `task.md` is the specification.
* **Rules:** standard library only; idiomatic code a reviewer would accept; no comments; each
  language's formatter style; the same algorithm in all three. Rust is built with `rustc -O`
  (edition 2021) and Go with `go build`. Keel uses `keel build`, which runs `cc -O2`.
* **Correctness:** every program reads `input.txt` (and `args.txt`). Its stdout and exit status
  must match `expected.txt` / `expected_status.txt`. The expected files were produced only when
  all three independent implementations agreed, and every output was then reviewed by hand.
  That review caught one misreading shared by all three (Roman numeral `MMMM`). Base64 was
  also checked against Python's encoder.
* **Tokens:** counted with `tools/tok` (js-tiktoken) for both cl100k and o200k.
* **Timing:** tasks with a `perf.txt` input are run three times per language, and the best
  wall time is kept. All three outputs must agree on the perf input too, and they do. The
  machine has 4 cores (Linux x86-64, gcc, rustc 1.97, go 1.24).
* **Safety cases** ([bench/safety](bench/safety)): one program per bug class per language.
  Each prints `BUG` if the bad behavior goes unnoticed. The runner records whether compilation
  failed, the program stopped at run time, it hung, or the bug went through.
* **Who wrote the code:** every solution in all three languages was written by the same AI
  agent (Claude), which also designed Keel. Rust and Go benefit from large amounts of training
  data; Keel was written from [AGENT_GUIDE.md](AGENT_GUIDE.md) and [SPEC.md](SPEC.md). Every
  first-attempt failure is logged in [bench/attempts.md](bench/attempts.md).

## Tokens

| # | Task | Keel tok | Rust tok | Go tok | Keel/Rust | Keel/Go | Correct (K/R/G) |
|---|------|---:|---:|---:|---:|---:|:---:|
| 1 | word_freq | 225 | 189 | 275 | 1.19 | 0.82 | ✓/✓/✓ |
| 2 | csv_dept | 221 | 248 | 283 | 0.89 | 0.78 | ✓/✓/✓ |
| 3 | wc | 110 | 135 | 132 | 0.81 | 0.83 | ✓/✓/✓ |
| 4 | columns | 225 | 236 | 205 | 0.95 | 1.10 | ✓/✓/✓ |
| 5 | uniq_count | 141 | 159 | 159 | 0.89 | 0.89 | ✓/✓/✓ |
| 6 | primes | 123 | 159 | 112 | 0.77 | 1.10 | ✓/✓/✓ |
| 7 | collatz | 143 | 182 | 139 | 0.79 | 1.03 | ✓/✓/✓ |
| 8 | matmul | 226 | 279 | 253 | 0.81 | 0.89 | ✓/✓/✓ |
| 9 | nbody | 1108 | 1176 | 1002 | 0.94 | 1.11 | ✓/✓/✓ |
| 10 | binary_trees | 220 | 288 | 237 | 0.76 | 0.93 | ✓/✓/✓ |
| 11 | brackets | 219 | 251 | 231 | 0.87 | 0.95 | ✓/✓/✓ |
| 12 | rpn | 255 | 262 | 344 | 0.97 | 0.74 | ✓/✓/✓ |
| 13 | infix | 575 | 622 | 702 | 0.92 | 0.82 | ✓/✓/✓ |
| 14 | ledger | 547 | 521 | 676 | 1.05 | 0.81 | ✓/✓/✓ |
| 15 | kv_txn | 243 | 265 | 287 | 0.92 | 0.85 | ✓/✓/✓ |
| 16 | maze_bfs | 409 | 560 | 414 | 0.73 | 0.99 | ✓/✓/✓ |
| 17 | dijkstra | 599 | 420 | 505 | 1.43 | 1.19 | ✓/✓/✓ |
| 18 | topo_sort | 322 | 307 | 381 | 1.05 | 0.85 | ✓/✓/✓ |
| 19 | rot13 | 119 | 153 | 119 | 0.78 | 1.00 | ✓/✓/✓ |
| 20 | rle | 299 | 351 | 368 | 0.85 | 0.81 | ✓/✓/✓ |
| 21 | base64 | 259 | 303 | 103 | 0.85 | 2.51 | ✓/✓/✓ |
| 22 | hexdump | 186 | 219 | 209 | 0.85 | 0.89 | ✓/✓/✓ |
| 23 | roman | 420 | 372 | 371 | 1.13 | 1.13 | ✓/✓/✓ |
| 24 | parallel_sum | 166 | 214 | 191 | 0.78 | 0.87 | ✓/✓/✓ |
| 25 | worker_pool | 338 | 457 | 370 | 0.74 | 0.91 | ✓/✓/✓ |
| 26 | shared_counter | 210 | 259 | 227 | 0.81 | 0.93 | ✓/✓/✓ |
| 27 | file_report | 230 | 242 | 272 | 0.95 | 0.85 | ✓/✓/✓ |
| 28 | ini | 238 | 286 | 295 | 0.83 | 0.81 | ✓/✓/✓ |
| 29 | generic_stack | 400 | 378 | 414 | 1.06 | 0.97 | ✓/✓/✓ |
| 30 | levenshtein | 221 | 233 | 240 | 0.95 | 0.92 | ✓/✓/✓ |
| | **Total (o200k)** | **8997** | **9726** | **9516** | **0.93** | **0.95** | |
| | Total (cl100k) | 8999 | 9667 | 9402 | 0.93 | 0.96 | |

Where Keel is larger, the reason is the library, not the syntax:

* **base64:** Go's standard library has a base64 encoder.
* **dijkstra:** Rust and Go have a binary heap.
* **roman:** Rust's constant array of pairs is shorter than a Keel struct literal per entry.

Where Keel is smaller, the savings come from four places:

* No `let`/`mut` ceremony or `&` borrows (`maze_bfs`, `binary_trees`).
* No `if err != nil` blocks (`rpn`, `ledger` against Go).
* `?` with `ok_or` instead of `map_err`/`ok_or_else` closures.
* Channels and `spawn` without `Arc`/`Mutex`/`move` (`worker_pool`, `parallel_sum`).

## Performance

| Task | Keel s | Rust s | Go s | Keel KB | Rust KB | Go KB |
|---|---:|---:|---:|---:|---:|---:|
| wc | 0.013 | 0.011 | 0.045 | 71 | 4267 | 2172 |
| primes | 0.357 | 0.303 | 0.269 | 75 | 4269 | 2301 |
| collatz | 1.010 | 0.564 | 0.906 | 71 | 4269 | 2301 |
| matmul | 0.406 | 0.119 | 0.238 | 75 | 4271 | 2305 |
| nbody | 0.476 | 0.196 | 0.432 | 75 | 4298 | 2319 |
| binary_trees | 4.213 | 2.634 | 2.075 | 75 | 4271 | 2318 |
| dijkstra | 0.846 | 0.399 | 1.584 | 80 | 4278 | 2323 |
| rot13 | 0.017 | 0.012 | 0.028 | 71 | 4266 | 1848 |
| base64 | 0.216 | 0.169 | 0.472 | 75 | 4265 | 1868 |
| hexdump | 0.432 | 0.153 | 0.444 | 75 | 4268 | 2190 |
| parallel_sum | 0.400 | 0.370 | 0.399 | 75 | 4301 | 2307 |
| worker_pool | 0.438 | 0.439 | 0.353 | 75 | 4398 | 2203 |
| shared_counter | 0.645 | 0.314 | 0.254 | 76 | 4318 | 2211 |
| levenshtein | 0.332 | 0.330 | 0.327 | 75 | 4268 | 2185 |
(Best of three wall-clock runs on the `perf.txt` input; KB is the binary size.)

Keel is within 1% of Rust on `levenshtein` and `worker_pool`, and is on par with Go overall (geometric mean 0.98×). The remaining gap to Rust (1.61× geometric mean)
comes from three places:

* **Checked arithmetic.** Every `+ - *` on integers panics on overflow in Keel. Release Rust
  and Go wrap silently, which is the `integer_overflow` bug class below. The checks cost the
  most in index arithmetic (`matmul`: 3.4×) and in `collatz` (1.8×, which also uses signed
  `i64` where the Rust version uses `u64`).
* **Copy-on-write writes.** Every `v[i] = x` checks that the buffer is unshared (one load and
  compare) and is bounds-checked. Hoisting that check out of loops is the obvious next
  optimization.
* **Allocation-heavy recursion.** `binary_trees` (1.6×) pays for atomic reference counts on
  each box, where Rust's `Box` has none.

### Performance work done during this phase

The benchmark found real problems, which were fixed before the numbers above were taken. All
of them are covered by the existing test suite, ASan/UBSan, and TSan.

| Change | Effect |
|---|---|
| Inline fast paths for `Vec.push`, element writes, `Str.push`/`push_byte` and `swap`; slow paths take the Vec by value so Vec variables stay in registers | matmul 0.83 s → 0.41 s, n-body 1.45 s → 0.48 s, primes 1.03 s → 0.36 s, base64 0.47 s → 0.22 s |
| Dropping an unshared Box/Vec/Str/Map skips the atomic decrement | binary_trees: within run-to-run noise (4.2-4.7 s) |
| stdout is block-buffered when it is not a terminal, and flushed before the program blocks (stdin, network, sleep, channel waits, join) | printing 2M lines into a pipe: 1.94 s → 0.19 s |
| The lock-order checker's held-lock stack no longer mallocs per lock | shared_counter 0.81 s → 0.65 s |

## Safety

| Case | Keel | Rust (`-O`) | Go |
|---|---|---|---|
| aliased_mutation | 🟢 compile | 🟢 compile | 🔴 missed |
| data_race | 🟢 compile | 🟢 compile | 🔴 missed |
| missing_value | 🟢 compile | 🟢 compile | 🟡 runtime |
| ignored_error | 🟢 compile | 🔴 missed | 🔴 missed |
| integer_overflow | 🟡 runtime | 🔴 missed | 🔴 missed |
| out_of_bounds | 🟡 runtime | 🟡 runtime | 🟡 runtime |
| unhandled_case | 🟢 compile | 🟢 compile | 🔴 missed |
| hidden_effect | 🟢 compile | 🔴 missed | 🔴 missed |
| lock_order | 🟡 runtime | 🔴 missed | 🔴 missed |
| unclosed_channel | 🟢 n/a (correct) | 🟢 n/a (correct) | 🟡 runtime |

The first diagnostic or message for every cell is in
[bench/safety/results.md](bench/safety/results.md). Notes:

* **data_race:** Keel rejects `spawn inc(mut n)` (E211: spawn arguments must be owned) and Rust
  rejects two mutable borrows. Go compiles it and loses updates (`go run -race` would catch
  it, but only when the race actually happens during that run).
* **ignored_error:** Rust warns (`unused Result`) but builds and runs. Keel's E412 is an error.
* **hidden_effect:** only Keel tracks effects. A function without `+io` cannot print (E301).
* **lock_order:** the two code paths run one after the other, so no run deadlocks. Keel's
  runtime still panics with `lock order inversion (potential deadlock)` and names both sites.
  Rust and Go run on with a latent deadlock.
* **out_of_bounds** is a run-time panic in all three, and **integer_overflow** a run-time panic
  in Keel only. These are the cases a type system cannot decide.

## Correctness for agents

From [bench/attempts.md](bench/attempts.md):

* **Keel, 10 first-attempt failures:**
  * 7 were diagnostics with a one-line fix: E102 ×1, E210 ×2, E206 ×1, E301 ×1, E003 ×1, E105 ×1.
  * 1 was a compiler bug (`push(false)` generated invalid C), now fixed with a regression test.
  * 2 were wrong outputs: `os.args()` includes the program path, which the spec did not say
    (now documented), and the Roman numeral misreading shared by all three languages.
* **Rust, 2 first-attempt failures:** one wrong output (a stale balance on a self-transfer in
  `ledger`, which compiled cleanly) and the shared Roman numeral error.
* **Go, 1 first-attempt failure:** the shared Roman numeral error.

The recurring Keel slips were Rust habits: `Ok(())`, binding `x := v[i]` of a non-Copy element,
and writing to an element without `+alloc`. The benchmark changed the language tooling in
response:

* E003 now explains that `()` is not a value and says to delete `Ok(())`.
* AGENT_GUIDE.md gained the `Ok(())` and E210 entries and stays under 1,500 tokens.
* The standard library gained what the tasks needed: `Error.msg()`, `fmt.zpad`, `io.flush`,
  and integer `wrap_add` / `wrap_sub` / `wrap_mul` (for hashes and PRNGs; plain operators
  still panic on overflow).

## Threats to validity

* **Author bias:** one agent wrote all 90 programs and designed Keel. The attempt log is
  complete, but a different author would write different code, and Rust/Go have a large
  training-data advantage that this cannot remove.
* **Program size:** the programs are small (30-120 lines). Token and correctness differences in
  large codebases (module boundaries, `.kli` interfaces, refactors) are not measured here.
* **Timing:** the timings are single-machine wall clock, best of three. Differences under about
  10% are noise.
* **Library differences:** "standard library only" favors Go (base64, heap) and Rust (heap) on
  some tasks. Keel's standard library is a v0.

## Reproduce

```sh
cd compiler && cargo build --release && cd ..
python3 bench/run.py          # all tasks: builds, checks, tokens, timing; writes bench/results.*
python3 bench/safety/run.py   # bug classes; writes bench/safety/results.md
```

`python3 bench/run.py 17 25` runs selected tasks, `--no-perf` skips timing, and `--bless`
rewrites expected outputs (only when all three languages agree).
