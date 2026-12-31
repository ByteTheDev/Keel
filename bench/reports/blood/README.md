# Keel and Blood on macOS arm64

These results cover 12 paired native programs, 11 of them as WebAssembly, rebuilds of one
small and two generated multi-module programs, and 10 safety cases. The comparison uses [Blood 0.0.28](https://github.com/anomalyco/blood/releases/tag/v0.0.28)
with `blood build --release` and Keel with `keel build`. See the [measured medians](results.json).
The results describe this machine and these inputs. Small differences can reverse between runs.

## Native programs

| Workload | Keel ms | Blood ms | Keel peak MiB | Blood peak MiB |
|---|---:|---:|---:|---:|
| [Sparse vector](../../workloads/sparse) | 1.692 | 1.860 | 5.422 | 5.484 |
| [Prime sieve](../../workloads/sieve) | 9.410 | 9.533 | 6.188 | 6.250 |
| [Comma split](../../workloads/split) | 5.264 | 6.797 | 33.484 | 45.359 |
| [Collatz](../../workloads/collatz) | 33.560 | 33.609 | 1.391 | 1.469 |
| [Matrix multiply](../../workloads/matrix) | 3.932 | 4.604 | 2.938 | 3.031 |
| [Parallel sum](../../workloads/parallel) | 4.150 | 4.420 | 1.422 | 1.781 |
| [Signed sort](../../workloads/sort) | 6.390 | 9.866 | 4.406 | 5.500 |
| [Integer map](../../workloads/map) | 4.887 | 5.310 | 3.453 | 3.781 |
| [Line count](../../workloads/lines) | 2.574 | 4.576 | 5.438 | 19.609 |
| [Integer parsing](../../workloads/parse) | 3.988 | 4.050 | 3.000 | 12.672 |
| [Base64](../../workloads/base64) | 2.039 | 2.213 | 6.172 | 7.266 |
| [Replace](../../workloads/replace) | 6.484 | 15.100 | 9.266 | 14.047 |

Keel's median is lower on every row, but the sieve, Collatz and parsing times differ by
less than 2%, which is within run-to-run noise. Treat those as ties. Both languages check
arithmetic and array operations. Matrix multiplication uses a NEON path for checked
multiply-add loops that only exists on ARM64.
The matrix test uses a 192 × 192 integer matrix and the map test updates
50,021 keys 750,000 times. The sparse vector touches only 1,024 positions
in a 128 MiB allocation. The sieve writes densely through five million.

The runner compares stdout and exit status on every execution. It rotates
program order, measures wall time including startup and reports peak resident
memory using wait4. Runtime medians use 21 executions after warmup. Input
comes from regular files. Blood converts byte input to UTF-8 for text operations.
Keel operates on bytes. Output uses temporary files. Only ASCII text is tested
except for Base64, which processes arbitrary bytes.

## Toolchain

Geometric means of the 12 per-program medians give each program equal weight.
The last column counts strictly lower values without applying a noise threshold.

| Metric | Keel | Blood | Lower for Keel |
|---|---:|---:|---:|
| Run time (ms) | 4.91 | 6.10 | 12/12 |
| Run peak RSS (MiB) | 4.61 | 6.57 | 12/12 |
| Check (ms) | 3.21 | 4.35 | 12/12 |
| Check peak RSS (MiB) | 4.53 | 13.40 | 12/12 |
| Unchanged build (ms) | 3.96 | 8.49 | 12/12 |
| Build peak RSS (MiB) | 5.03 | 15.48 | 12/12 |
| Binary bytes | 35,784.09 | 180,368.21 | 12/12 |

Check and unchanged build numbers use three warm invocations after a warmup.
Both tools can reuse cached work. In a separate tiny program, changing a printed
literal and rebuilding took 42.0 ms in Keel and 100.4 ms in Blood, with peak RSS
of 43.0 and 80.5 MiB respectively. This is the median of seven distinct changes,
alternating build order and verifying the new output each time. No system caches
were flushed. RSS measures the OS-reported peak, not the sum across subprocesses.

The main files total 656 o200k tokens for Keel and 1,465 for Blood. These are
ordinary source files, excluding package manifests and library implementations.
They use each language's standard APIs. The result depends on the chosen tasks.

## Large projects

The project benchmark generated the same modules, functions and call graph for both
languages, changed one constant per step, then checked, rebuilt and verified the output.

| | Keel, 2,000 functions | Blood, 2,000 functions | Keel, 9,000 functions | Blood, 9,000 functions |
|---|---:|---:|---:|---:|
| Check after an edit (ms) | 22.6 | 27.5 | 89.1 | 30.1 |
| Check peak RSS (MiB) | 26.3 | 36.7 | 99.7 | 38.2 |
| Rebuild after an edit (ms) | 115.2 | 110.7 | 363.3 | 219.8 |
| Rebuild peak RSS (MiB) | 51.1 | 115.9 | 205.2 | 249.5 |
| First build (ms) | 1271.3 | 376.6 | 4808.3 | 895.3 |
| First build peak RSS (MiB) | 84.6 | 297.5 | 205.2 | 789.7 |

Blood wins first builds at both sizes, and checks and rebuilds at 9,000 functions, where its
check time barely grows with project size. Keel checks the whole program again every time. At 2,000 functions the
rebuild times are close enough to change places between runs. Keel's first build includes
compiling its C runtime into an empty cache, which happens once per installation. Blood ships
a precompiled standard library. RSS is the largest single process: Keel runs up to eight C
compilers at once, so its total during a first build is higher than shown.

## WebAssembly

The WebAssembly benchmark built WASI Preview 1 commands and ran them in Node with verified output.
Sizes are for size-optimized builds (`--size` and `--opt z`), times for speed-optimized ones
(the default and `--opt 3`), excluding Node startup and module loading.

| Workload | Keel bytes | Blood bytes | Keel ms | Blood ms |
|---|---:|---:|---:|---:|
| Sparse vector | 6,366 | 15,638 | 0.39 | 0.47 |
| Prime sieve | 6,282 | 13,596 | 22.97 | 23.54 |
| Comma split | 8,938 | 38,486 | 6.68 | 7.74 |
| Collatz | 5,103 | 15,216 | 86.04 | 85.29 |
| Matrix multiply | 7,618 | 16,702 | 23.60 | 22.53 |
| Signed sort | 7,361 | 21,750 | 5.80 | 13.28 |
| Integer map | 7,472 | 20,329 | 6.70 | 9.50 |
| Line count | 6,025 | 28,634 | 1.30 | 3.87 |
| Integer parsing | 7,502 | 33,852 | 4.52 | 4.84 |
| Base64 | 6,449 | 14,128 | 2.03 | 1.88 |
| Replace | 7,973 | 42,408 | 5.94 | 10.19 |
| Geometric mean | 6,932 | 21,821 | 5.96 | 7.90 |

Keel's modules are smaller in 11/11 cases, also after gzip, and faster in 8/11. Differences
of a few percent are noise. Keel's WASI target has no threads, locks, channels, network,
database or C libraries, so the parallel workload is excluded.

## Editors and packages

Both have a language server with diagnostics, hover, go-to-definition, document and workspace
symbols, and folding. In Blood 0.0.28's advertised capabilities there is no formatting or
quick-fix support, which `keel lsp` has. Neither completes names or finds references.

Blood is ahead on packages. It has a manifest with version requirements, a lock file, capability
limits and a catalog of its own packages. `keel pkg` copies sources from a directory or git tag
into the project, records the commit, detects local edits and checks the project before it
installs or updates anything. It resolves no versions and there is no package catalog.

## Safety

Each rejected program had to report the expected diagnostic. A generic build failure or
arbitrary nonzero exit did not pass. The [Keel programs](../../safety) are in this repository.

| Case | Keel | Blood |
|---|---|---|
| Copy then mutate | Original preserved by copy-on-write | Use after move rejected |
| Concurrent mutation | Compile error | Compile error |
| Missing map value | Compile error | Compile error |
| Ignored write error | Compile error | Compile error |
| Signed overflow | Runtime trap | Runtime trap |
| Out-of-bounds index | Runtime trap | Runtime trap |
| Missing match arm | Compile error | Compile error |
| Undeclared I/O | Compile error | Compile error |
| Reversed acquisition order | Runtime trap | Completed |
| Producer exits with a sender | Channel closes on last sender drop | Unconsumed linear sender rejected |

The lock test acquires the locks in opposite orders in two sequentially joined
tasks. No deadlock occurs. Keel detects the potential cycle. Both channel programs
exercise the producer's exit, and Keel also verifies the received sum.

## Reproduce

The Blood programs are not part of this repository, so only the Keel half can be rerun here.
Raw medians for both languages are in [results.json](results.json), [wasm.json](wasm.json),
[project.json](project.json) and [project-large.json](project-large.json).

Use macOS or Linux, Python 3.9+, Node, Rust and a C11 compiler. Set `KEEL_BEFORE` to the absolute
path of another Keel compiler to compare native programs with it.

```sh
cargo build --release --manifest-path compiler/Cargo.toml
npm ci --prefix tools/tok
python3 -B bench/workloads/native.py
python3 -B bench/workloads/project.py --modules 50 --functions 40
WASI_SDK_PATH=/path/to/wasi-sdk python3 -B bench/workloads/wasm.py
node tools/tok/tok.mjs files bench/workloads/*/main.kl
python3 -B bench/compact.py
```

Pass workload directory names or `edit` to `native.py` to select tests. Network services,
databases and editor latency are not measured.

## Compact Keel source

The [original 30 tasks](../../../BENCHMARK.md) total 6,598 o200k tokens.
Applying `keel fmt --compact` alone gives 5,580 (15.4% fewer).
Using the four [alternate sources](../../compact) with compact formatting gives
5,265 (20.2% fewer). The runner builds those 30 programs in a temporary directory
and checks their output and status against the original fixtures.

Word and line counts use `math.frequencies`, with `Str.alpha_words` for ASCII
words. Edit distance uses `Str.edit_distance`, which keeps one row along the
shorter input. N-body uses shorter decimal spellings of the same floating-point
values and `math.pi`. These totals count application code only. Library code
and compiler code are excluded, as in the original benchmark. Default formatting
and the original benchmark sources are unchanged.
