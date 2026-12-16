# Keel
Kill us a programming language meant for the AI agent era. It’s supposed to cut down token used by a lot while being memory safe like rust builds entirely in low level C.

## Build and run

Requirements: Rust (stable), a C11 compiler (`cc`), pthreads; SQLite 3 for programs that use
`db`.

```sh
cd compiler && cargo build --release
./target/release/keel run ../examples/hello.kl ada     # compile to native code and run
./target/release/keel test ../examples/bst.kl          # run bst.test.kl (tests + contracts)
./target/release/keel check ../examples/wc.kl --json   # diagnostics only
cargo test                                             # all compiler tests
KEEL_SANITIZE=1 cargo test --test run                  # run tests under ASan + UBSan
```

`SPEC.md` is the language specification; `docs/phase-reports.md` tracks progress.
