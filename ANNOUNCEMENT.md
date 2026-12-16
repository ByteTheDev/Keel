# Introducing Keel

**A memory-safe, natively compiled systems language designed for AI agents to write.**

Keel is a small language built around one question: *what should a programming language look
like when the main author is an AI agent?* Our answer is a language that rejects whole classes
of bugs before the program runs, explains each error in one line with its fix, and fits on a
single page.

```keel
fn parse_qty(s Str) i64 !Error +alloc {
  n := s.trim().int().ok_or(Invalid("qty: {s}"))?
  if n < 0 { return Err(Invalid("negative")) }
  n
}

fn main() !Error {
  for line in io.read_all().lines() { print(parse_qty(line)? * 2) }
}
```

## What makes it different

* **Safe without a garbage collector or lifetimes.** Values have mutable value semantics, and
  collections are copy-on-write. Parameters are read-only unless marked `mut` or `own`, and the
  caller writes the same marker. There are no references to get tangled in.
* **Effects in the signature.** A function that does I/O says `+io`; one that touches files
  says `+fs`. A function with no markers is pure, and the compiler enforces it. An agent can see
  what code does without reading all of it.
* **No null, no exceptions, no silent errors.** `?T` and `T !E` with `?` propagation, and
  exhaustive `match`. An ignored error is a compile error, not a warning.
* **Concurrency you can't get wrong in the usual ways.** `spawn` only takes owned data. Shared
  state lives in `Lock<T>` or channels, and a channel closes itself when its last sender is
  gone. The runtime panics on a lock-order inversion even on runs that would not have
  deadlocked.
* **Built for the agent loop.**
  * `keel check --json` prints one diagnostic per line, each with a `fix`.
  * `keel fmt` has one canonical layout.
  * `.kli` interface files let an agent read an API without the source.
  * `keel audit` lists every `unsafe` block and why it exists.
* **Native and small.** Keel compiles to C11, then to a native binary of about 75 KB. It has
  no GC and no hidden allocation, and calls into C through `extern "c:lib"`.
* **The whole language fits in 1,500 tokens.** [AGENT_GUIDE.md](AGENT_GUIDE.md) is what an
  agent needs to start writing Keel. Its examples are compiled and run as part of the test
  suite.

## How it measures up

We wrote 30 realistic tasks in Keel, Rust and Go, plus 10 common bug classes in all three
([BENCHMARK.md](BENCHMARK.md)).

| | Keel | Rust | Go |
|---|---|---|---|
| Bug classes stopped at compile time / never stopped (of 10) | **6 / 0** | 4 / 4 | 0 / 7 |
| Tokens, all 30 solutions | **8,997** | 9,726 | 9,516 |
| Run time (geometric mean) | 1.61× Rust | 1.00 | Keel = 0.98× Go |
| Binary size | **~75 KB** | ~4.3 MB | ~2.2 MB |
| Correct on the first attempt | 20/30 | 28/30 | 29/30 |

Here is what the numbers say, read plainly:

* **Safety is the real win.** Keel stopped every bug class. Rust missed four: an ignored error,
  integer overflow in release builds, an undeclared side effect, and a latent deadlock. Go
  missed seven.
* **Token savings are modest: 5-7%.** Most of a program is names, logic and literals, which no
  syntax can shorten. We think the larger savings for agents come from fewer retries and from
  reading `.kli` interfaces instead of source, but this benchmark does not measure those yet.
* **Agents make more first-try mistakes in Keel.** Models have seen a great deal of Rust and Go
  and no Keel. Seven of Keel's ten first-attempt failures were compile errors that named their
  own fix, and every one was fixed on the next attempt.
* **Speed is Go-class, not yet Rust-class.** Checked arithmetic and copy-on-write checks cost
  the most in tight loops (matrix multiply is 3.4× Rust). Moving those checks out of loops is
  next.

One caveat on all of this: the benchmark was written by the same agent that designed the
language. Every attempt and failure is logged in [bench/attempts.md](bench/attempts.md), and
the whole benchmark can be rerun with one command.

## Status

Keel is an **early, experimental v0**, not a production language. It has:

* a compiler written in Rust with no dependencies;
* a C runtime;
* a standard library covering `io fs os time fmt math json tcp http db`;
* 131 tests, which pass clean under AddressSanitizer, UndefinedBehaviorSanitizer and
  ThreadSanitizer.

It has no package manager, no debugger and no users yet.

## Try it

```sh
cd compiler && cargo build --release
./target/release/keel run ../examples/hello.kl
./target/release/keel check --json ../examples/wc.kl
python3 bench/run.py        # the Keel vs Rust vs Go benchmark
```

Start with [AGENT_GUIDE.md](AGENT_GUIDE.md), then [SPEC.md](SPEC.md). We would love to see
agents other than the one that built it try writing Keel from the guide alone. That is the
experiment that will tell whether the idea holds up.
