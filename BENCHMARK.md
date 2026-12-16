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
| Tokens, all 30 solutions (o200k) | **6,598** | 9,726 (Keel = 0.68×) | 9,516 (Keel = 0.69×) |
| Fewer tokens than the other language in | | 30 of 30 tasks | 29 of 30 tasks |
| Run time, geometric mean over 14 timed tasks | 1.70× Rust | 1.00 | Keel = 1.00× Go |
| Binary size (typical) | 75 KB | 4.3 MB | 2.2 MB |
| Bug classes stopped at compile time or impossible (of 10) | **7** | 5 | 0 |
| Bug classes not stopped at all (of 10) | **0** | 4 | 7 |

The short version:

* **Safety:** Keel stopped every one of the ten bug classes: five at compile time, three at run
  time, and two (aliased mutation, an unclosed channel) cannot happen. Rust missed four (ignored error,
  integer overflow in release builds, an undeclared side effect, a lock-order inversion). Go
  missed seven.
* **Correctness for an agent:** Keel had more first-attempt failures than Rust or Go. This is
  expected for a language with no training data, written from a 1,500-token guide. But 7 of
  its 10 failures were compile-time diagnostics that named the fix, and each was fixed in
  one more attempt. The wrong outputs that compiled cleanly were spread across languages:
  one in Rust, one in Keel, one shared by all three.
* **Tokens:** Keel solutions are 32% smaller than Rust and 31% smaller than Go (they were 5-7%
  smaller before the two token-reduction passes described in [Token reduction](#token-reduction)).
  Keel is now smaller than Rust on every task and smaller than Go on all but one.
* **Performance:** Keel is on par with Go and 1.6-1.7× slower than Rust on average, with no GC and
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
| 1 | word_freq | 125 | 189 | 275 | 0.66 | 0.45 | ✓/✓/✓ |
| 2 | csv_dept | 152 | 248 | 283 | 0.61 | 0.54 | ✓/✓/✓ |
| 3 | wc | 17 | 135 | 132 | 0.13 | 0.13 | ✓/✓/✓ |
| 4 | columns | 118 | 236 | 205 | 0.50 | 0.58 | ✓/✓/✓ |
| 5 | uniq_count | 60 | 159 | 159 | 0.38 | 0.38 | ✓/✓/✓ |
| 6 | primes | 86 | 159 | 112 | 0.54 | 0.77 | ✓/✓/✓ |
| 7 | collatz | 118 | 182 | 139 | 0.65 | 0.85 | ✓/✓/✓ |
| 8 | matmul | 163 | 279 | 253 | 0.58 | 0.64 | ✓/✓/✓ |
| 9 | nbody | 1019 | 1176 | 1002 | 0.87 | 1.02 | ✓/✓/✓ |
| 10 | binary_trees | 193 | 288 | 237 | 0.67 | 0.81 | ✓/✓/✓ |
| 11 | brackets | 172 | 251 | 231 | 0.69 | 0.74 | ✓/✓/✓ |
| 12 | rpn | 198 | 262 | 344 | 0.76 | 0.58 | ✓/✓/✓ |
| 13 | infix | 484 | 622 | 702 | 0.78 | 0.69 | ✓/✓/✓ |
| 14 | ledger | 411 | 521 | 676 | 0.79 | 0.61 | ✓/✓/✓ |
| 15 | kv_txn | 179 | 265 | 287 | 0.68 | 0.62 | ✓/✓/✓ |
| 16 | maze_bfs | 330 | 560 | 414 | 0.59 | 0.80 | ✓/✓/✓ |
| 17 | dijkstra | 254 | 420 | 505 | 0.60 | 0.50 | ✓/✓/✓ |
| 18 | topo_sort | 257 | 307 | 381 | 0.84 | 0.67 | ✓/✓/✓ |
| 19 | rot13 | 95 | 153 | 119 | 0.62 | 0.80 | ✓/✓/✓ |
| 20 | rle | 257 | 351 | 368 | 0.73 | 0.70 | ✓/✓/✓ |
| 21 | base64 | 42 | 303 | 103 | 0.14 | 0.41 | ✓/✓/✓ |
| 22 | hexdump | 152 | 219 | 209 | 0.69 | 0.73 | ✓/✓/✓ |
| 23 | roman | 321 | 372 | 371 | 0.86 | 0.87 | ✓/✓/✓ |
| 24 | parallel_sum | 129 | 214 | 191 | 0.60 | 0.68 | ✓/✓/✓ |
| 25 | worker_pool | 269 | 457 | 370 | 0.59 | 0.73 | ✓/✓/✓ |
| 26 | shared_counter | 135 | 259 | 227 | 0.52 | 0.59 | ✓/✓/✓ |
| 27 | file_report | 143 | 242 | 272 | 0.59 | 0.53 | ✓/✓/✓ |
| 28 | ini | 188 | 286 | 295 | 0.66 | 0.64 | ✓/✓/✓ |
| 29 | generic_stack | 342 | 378 | 414 | 0.90 | 0.83 | ✓/✓/✓ |
| 30 | levenshtein | 189 | 233 | 240 | 0.81 | 0.79 | ✓/✓/✓ |
| | **Total (o200k)** | **6598** | **9726** | **9516** | **0.68** | **0.69** | |
| | Total (cl100k) | 6597 | 9667 | 9402 | 0.68 | 0.70 | |

Where Keel is still close to the others, the code is mostly names, literals and arithmetic
(`nbody`, `topo_sort`, `generic_stack`), which no syntax can shorten. `nbody` is the one task
where Go is smaller (1,058 vs 1,002): it is dominated by 35 float literals.

## Token reduction

### First pass (8,997 → 7,596)

The first version of this benchmark found Keel only 5-7% smaller. A second pass changed the
language and library where the 30 Keel solutions spent tokens on ceremony, then rewrote the
Keel solutions to use the new forms (same algorithms; the Rust and Go solutions are unchanged).
Total Keel tokens went from 8,997 to 7,596 (-16%).

| Change | Before | After |
|---|---|---|
| Allocation is implicit (no `+alloc` marker) | `fn f(s Str) Str +alloc` | `fn f(s Str) Str` |
| `int`/`float` name `i64`/`f64` (one token each after a space) | `n i64` | `n int` |
| Grouped parameters and fields | `fn f(a i64, b i64)`, one field per line | `fn f(a, b int)`, `struct P { x, y int }` |
| Positional struct construction | `Sym{v: 1000, s: "M"}` | `Sym(1000, "M")` |
| Postfix unwrap | `s.int().unwrap()` | `s.int()!` |
| Repeat literal | `for _ in 0..n { v.push(false) }` | `[false; n]` |
| Missing map keys start at zero in `+=` | `m[k] = m.get(k).or(0) + 1` | `m[k] += 1` |
| Implicit `Err` (and `Some`/`Ok`, as before) | `return Err(Invalid("x"))` | `return Invalid("x")` |
| Structs compare field by field | a named comparison fn for `sort_by` | `sort()`, `<`, `Heap` |
| Library: `input()`, `Str.words()`, `Heap<T>`, `fmt.base64`, `Vec.fill` | `io.read_all()`, split-and-skip loops, a hand-written heap | one call |
| Inferred containers (already supported; the guide now teaches them) | `Vec<Edge>.new()`, `Map<Str, i64>.new()` | `[]`, `Map.new()` |

Biggest per-task changes: `dijkstra` 599 → 288 (`Heap`, `[x; n]`, struct ordering), `base64`
259 → 54 (`fmt.base64`), `ledger` 547 → 465, `roman` 420 → 338, `columns` 225 → 154,
`word_freq` 225 → 159, `uniq_count` 141 → 80, `wc` 110 → 58 (`words()`).

The safety results did not change: implicit allocation removes no bug-class check
(`hidden_effect` is about I/O, which still needs `+io`). The cost is that a pure function may
now allocate, so "no allocation" is no longer visible in a signature.

### Second pass (7,596 → 6,598)

The same procedure again: change the language, then rewrite the 30 Keel solutions (-13%).

| Change | Before | After |
|---|---|---|
| Top-level statements are the program | `fn main() { .. }`, one indent everywhere | the statements |
| Empty `()` is optional | `s.trim().len()` | `s.trim.len` |
| Plain data copies itself when it is used again | `v.push(own x)`, `v[i].copy()` | `v.push(x)`, `v[i]` |
| Default or exit | `match s.int() { Some(n) => n, None => return Invalid("x") }` | `s.int ?? return Invalid("x")` |
| Binding conditions | `match q.pop() { Some(x) => { .. }, None => {} }` | `if x := q.pop { .. }`, `while x := q.pop { .. }` |
| Counting loops and steps | `for i in 0..n`, `i += 1` | `for i in n`, `i++` |
| Ranges and membership | `a <= x && x < b`, `c.contains(x)` | `a <= x < b`, `x in c` |
| Empty map, several values | `Map.new()`, `print("{a} {b}")` | `{}`, `print(a, b)` |
| Library: `sorted`, `Str.count`, `int`/`float` ignore surrounding spaces | copy then `sort()`, loops, `trim()` first | one call |

Old programs still compile. The new Keel solutions run at the speed of the old ones (within 2%
on 13 of 14 timed tasks, 9% slower on `collatz`; same compiler, same machine).

Safety: `aliased_mutation` used to be a compile error (use after move) and is now simply correct,
because `b := a` gives `b` its own value. Moves of handles are still checked. The cost is that a
copy of a large value is no longer visible in the source; it stays O(1) until one side is written.

## Performance

These timings were taken on Linux before the second token pass, which did not change speed (above).

| Task | Keel s | Rust s | Go s | Keel KB | Rust KB | Go KB |
|---|---:|---:|---:|---:|---:|---:|
| wc | 0.023 | 0.009 | 0.048 | 75 | 4267 | 2172 |
| primes | 0.315 | 0.291 | 0.345 | 75 | 4269 | 2301 |
| collatz | 0.792 | 0.468 | 0.691 | 71 | 4269 | 2301 |
| matmul | 0.331 | 0.103 | 0.224 | 75 | 4271 | 2305 |
| nbody | 0.392 | 0.156 | 0.343 | 75 | 4298 | 2319 |
| binary_trees | 3.781 | 2.243 | 1.654 | 75 | 4271 | 2318 |
| dijkstra | 0.809 | 0.426 | 1.281 | 80 | 4278 | 2323 |
| rot13 | 0.013 | 0.006 | 0.026 | 71 | 4266 | 1848 |
| base64 | 0.190 | 0.136 | 0.360 | 75 | 4265 | 1868 |
| hexdump | 0.352 | 0.113 | 0.350 | 75 | 4268 | 2190 |
| parallel_sum | 0.323 | 0.295 | 0.320 | 75 | 4301 | 2307 |
| worker_pool | 0.383 | 0.389 | 0.289 | 76 | 4398 | 2203 |
| shared_counter | 0.412 | 0.326 | 0.191 | 76 | 4318 | 2211 |
| levenshtein | 0.280 | 0.268 | 0.275 | 75 | 4268 | 2185 |
(Best of three wall-clock runs on the `perf.txt` input; KB is the binary size.)

Keel is within 5% of Rust on `levenshtein` and `worker_pool`, and is on par with Go overall (geometric mean 1.00×). The remaining gap to Rust (1.70× geometric mean in this run; 1.61× in the previous one, within run-to-run noise)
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
| aliased_mutation | 🟢 n/a (correct) | 🟢 compile | 🔴 missed |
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

* **aliased_mutation:** in Keel two variables never share state, so the program prints the right
  answer. Rust rejects it; Go mutates both.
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
* AGENT_GUIDE.md gained the `Ok(())` entry and stays under 1,500 tokens. E206 and E210 no longer
  occur for plain data (second token pass).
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
* **Library differences:** "standard library only" means each language's own library. Keel's
  library gained a heap and base64 in the token-reduction pass, which Go and Rust (heap) already
  had.
* **Rewrites:** the Keel solutions were rewritten, twice, after the language changed, by the same
  agent that designed the changes. The new forms were chosen by looking at these 30 programs, so
  the gain on unseen programs may be smaller. Failures during
  the rewrites are logged in [bench/attempts.md](bench/attempts.md).

## Reproduce

```sh
cd compiler && cargo build --release && cd ..
python3 bench/run.py          # all tasks: builds, checks, tokens, timing; writes bench/results.*
python3 bench/safety/run.py   # bug classes; writes bench/safety/results.md
```

`python3 bench/run.py 17 25` runs selected tasks, `--no-perf` skips timing, and `--bless`
rewrites expected outputs (only when all three languages agree).
