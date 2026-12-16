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
