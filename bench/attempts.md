# Attempt log

One row per solution that did not build and pass on the first try. Each row gives the
diagnostic or wrong output and the fix applied. Solutions not listed passed on the first build.
Fixes were applied from the diagnostic's `fix` field where it had one.

| Task | Lang | Attempt | Problem | Fix |
|------|------|---|---------|-----|
| 01_word_freq | keel | 1 | E102 `i` already declared (reused a loop variable name) | renamed to `k` |
| 02_csv_dept | keel | 1 | E210 cannot move out of element `lines[i]` | `lines[i].copy()` (the fix field) |
| 04_columns | keel | 1 | E206 missing `own` for `Vec.push` | `out.push(own t)` (the fix field) |
| 06_primes | keel | 1 | **compiler bug**: `push(false)` generated `&false` in C (cc error) | fixed in `lower.rs` (`is_c_var`); regression test `tests/run/literal_args.kl` |
| 09_nbody | keel | 1 | E301 writing into a copy-on-write value needs `+alloc` (in `advance`) | added `+alloc` (the fix field) |
| 14_ledger | keel | 1 | E003 at `Ok(())`: a Rust habit; Keel `!E` functions succeed by reaching their end. The message was a generic "expected an expression" | deleted `Ok(())`. **Diagnostic improved**: E003 now says "`()` is not a value ... (delete `Ok(())`)" |
| 14_ledger | rust | 1 | **wrong output**: stale balance on a self-transfer (`transfer ann ann 5` read `to`'s balance before debiting `from`) | re-read the balance after the debit |
| 15_kv_txn | keel | 1 | E210 cannot move out of element `f[0]`, `f[2]` (2 sites) | `.copy()` (the fix field) |
| 23_roman | all three | 1 | **wrong output, same in every language**: `MMMM` accepted as 4000 (the spec says error). The cross-language check cannot catch a misreading shared by all three; manual review did | added `n > 3999` to the canonical check |
| 27_file_report | keel | 1 | **wrong output**: assumed `os.args()` excludes the program path (it includes it, like C/Rust/Go; the spec did not say) | iterate from index 1; SPEC §17 now documents `args()[0]` |
| 30_levenshtein | keel | 1 | E105 `[]i64 has no method 'swap_with'` (an invented API) | swap the two rows with three moves through a temporary |

## Token-reduction rewrite

The Keel solutions were rewritten to use the new forms (implicit allocation, `int`, grouped
parameters, positional struct construction, `x!`, `[x; n]`, `m[k] += 1`, implicit `Err`, struct
ordering, `Heap`, `words()`, `input()`, `fmt.base64`). Rust and Go were not touched.

| Task | Lang | Attempt | Problem | Fix |
|------|------|---|---------|-----|
| 27_file_report | keel | 1 | **wrong output**: counted lines with `s.lines().len()`, which differs from counting `\n` bytes when the file does not end in a newline | count `\n` bytes as before |

## Second token-reduction rewrite

The Keel solutions were rewritten again for top-level statements, optional `()`, implicit copies,
`??`, `if x := e`, `for i in n`, `i++`, range comparisons, `in`, `{}` and `print(a, b)`. Two
rewrites failed to build at first, both because of compiler bugs in the new features.

| Task | Lang | Attempt | Problem | Fix |
|------|------|---|---------|-----|
| 26_shared_counter | keel | 1 | **compiler bug**: `lines := input.lines` was taken for a constant (E301) | dotted names are constant only for `math.` (`parser.rs`) |
| 27_file_report | keel | 1 | **compiler bug**: `for i, a in os.args` was "not iterable" (E419) | loop heads call parameterless functions too (`typeck.rs`) |
