# Rust comparison

Five of the twenty example programs, written once in Keel (`examples/*.kl`) and once in
idiomatic Rust (`docs/comparison/rust/src/bin/*.rs`, formatted with `cargo fmt`, std only
except `serde_json`). Both versions print the same output. Token counts exclude comments and
blank lines and were measured with `node tools/tok/report.mjs compare` (tiktoken cl100k_base
and o200k_base).

<!-- table -->
| Program | file | lines Keel / Rust | cl100k Keel / Rust | o200k Keel / Rust | o200k saving |
|---|---|---|---|---|---|
| CLI tool: line/word/byte count | `wc` | 22 / 39 | 180 / 263 | 180 / 265 | 32% |
| JSON parsing and validation | `json_config` | 50 / 65 | 483 / 592 | 484 / 593 | 18% |
| Concurrent worker pool | `worker_pool` | 48 / 78 | 369 / 524 | 367 / 523 | 30% |
| Persistent BST (linked structure) | `bst` | 47 / 67 | 390 / 485 | 390 / 479 | 19% |
| Binary parsing with views/slices | `binparse` | 59 / 83 | 592 / 712 | 592 / 712 | 17% |
| **Total** | | | **2014 / 2576** | **2013 / 2572** | **22%** |
<!-- /table -->

## Where the savings come from

| Source of savings | Rust | Keel |
|---|---|---|
| Borrow syntax | `&x`, `&mut x`, `&[u8]`, `&str`, `*v` | nothing for reads; `mut x` for writes |
| Lifetimes and smart pointers | `Rc<Tree>`, `Rc::clone`, `Arc<Mutex<_>>` | none: recursive enums and COW values |
| Statement noise | `;`, `let`, `let mut`, `return Ok(..)`, `Ok(())` | newline, `:=`, implicit `Ok` |
| Error plumbing | `Box<dyn Error>`, `.map_err(..)`, `format!` | `!Error`, auto-lifting `?`, interpolation |
| Casts | `as usize`, `as i64`, `as u32` everywhere | `i64` lengths, explicit `u32(x)` only at real boundaries |
| Concurrency | `mpsc` + `Arc<Mutex<Receiver>>` + `move` closures | MPMC `Tx`/`Chan` (closes with its last sender), `spawn f(args)`, runtime lock-order check |
| Formatting | rustfmt puts every `if` body on its own lines | `if c { x }` stays on one line |

## Where Keel costs more

* **Sized numeric types are 2 tokens** (`i64` = `i` + `64`), same as Rust's. Rust code uses
  `usize`/`as` casts more, but Keel signatures mention `i64` often (open question Q1).
* **Explicit `.copy()`** replaces some of Rust's `&`: Keel requires `.copy()` whenever a
  non-Copy value is duplicated out of a field or element (e.g. `parts[4].copy()` in
  `log_stats.kl`), where Rust would borrow `&parts[4]`.
* **Effects** add 1–2 tokens to many signatures (`+alloc`, `+io`).
* **No closures**: `results.sort_by(by_id)` needs a named function where Rust writes
  `sort_by_key(|r| r.id)`.

## Caveat

The Keel numbers in this table were first produced from the Phase A specification, before the
compiler existed. They are re-checked in Phase B: every program in the table compiles with
`keelc` and prints the same output as its Rust twin (see `tests/examples.rs`).
