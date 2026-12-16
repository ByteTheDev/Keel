# Keel agent guide

Native, no GC, no null, no data races. SPEC.md is the full reference.

## Loop
1. `keel check --json`: one line per diagnostic, with a `fix`. Apply it literally.
2. `keel test` runs tests and contracts; `keel run f.kl args`.
3. `keel fmt` formats. Read `.kli` files to learn an API.

## Shape
```keel
struct Item { name Str, qty int }
enum Shape { Circle(float), Rect(float, float) }

fn area(s Shape) float {
  match s {
    Circle(r) => 3.14 * r * r
    Rect(w, h) => w * h
  }
}

fn Item.total(self, price int) int { self.qty * price }

fn biggest<T: Ord>(v Vec<T>) ?T {
  if v.is_empty() { return None }
  best := v[0].copy()
  for x in v { if x > best { best = x.copy() } }
  best
}

fn parse_qty(s Str) int !Error {
  n := s.trim().int().ok_or(Invalid("qty: {s}"))?
  if n < 0 { return Invalid("negative") }
  n
}

fn restock(mut stock Vec<Item>, own it Item) { stock.push(own it) }

fn main() !Error {
  stock := []
  restock(mut stock, Item("nut", parse_qty("2")?))
  for it in stock { print("{it.name}: {it.total(3)}") }
  print(area(Rect(2.0, 3.0)))
  print(biggest([3, 9, 4])!)
  n := Map.new()
  for w in "a b a".words() { n[w] += 1 }
}
```

* No semicolons; the last expression is the value. `if`/`match` are expressions.
* `x := e` declares, `x = e` assigns; no redeclaring (E102). Top-level constants: `name := 1`.
* `int`/`float` = `i64`/`f64`. `fn f(a, b int)`. `P(1, 2)` fills fields in order.
* Types of `[]` and `Map.new()` are inferred. `[x; n]` repeats. `m[k] += 1` starts at 0.
* `x!` unwraps. Returns wrap in `Some`/`Ok`/`Err` as needed.
* Structs compare field by field (`<`, `sort`); `Heap` pops the smallest.
* Exhaustive `match` (`_ =>` fallback). Interpolation: `"{expr}"`, `\{` for a brace.
* No implicit numeric conversion: `float(n)`, `i32(x)`. Overflow and bad indexes panic.
* `input()` is stdin; `s.words()`, `s.lines()`.

## Ownership (no lifetimes)
* Parameters are read borrows. `mut x T` (caller: `f(mut x)`) may write; `own x T` (caller: `f(own x)`) takes ownership.
* Only numbers, bool and plain enums copy implicitly; everything else needs `.copy()` (cheap, copy-on-write).
* E204, E205 and E210 (moves) fix as `.copy()`.
* No stored references; scoped views: `view mut c in st.counts { c += 1 }`.
* Slices (`[]T`) appear only as parameters and views.

## Effects
Signatures end with the effects they use: `+io +fs +net +db +time +unsafe`.
No marker means no I/O (allocation is free). `print`/`spawn`/channels need `+io`. E301 names the marker; `main` and tests have all.

## Errors
* `?T` is an Option: `Some(x)` or `None`.
* `T !E` is a Result: `Ok(x)` or `Err(e)`. `!E` alone returns nothing.
* `?` propagates. `.or(d)`, `!`, `.ok_or(e)` and `.ok()` convert between them.
* The std error type is `Error`: `NotFound(Str) Denied(Str) Invalid(Str) Closed Timeout Other(Str)`.
* An ignored Result is E412.

## Concurrency
```keel
fn work(jobs Chan<int>, out Tx<int>) +io {
  for j in jobs { out.send(j * j) }
}

fn main() {
  jobs := Tx<int>.new(8)
  out := Tx<int>.new(8)
  res := out.receiver()
  t := spawn work(jobs.receiver(), out.copy())
  out.close()
  for i in 0..4 { jobs.send(i) }
  jobs.close()
  sum := 0
  for r in res { sum += r }
  t.join()
  total := Lock.new(0)
  view mut n in total { n += sum }
}
```
* `spawn f(args)` takes only owned or Copy arguments: `own x` or `x.copy()`.
* Shared mutable state: `Lock<T>` (via `view`) or channels.
* A channel closes when its last `Tx` drops. Lock-order inversions panic.

## Tests and contracts (`x.test.kl`, next to `x.kl`)
```keel-test
test "qty" { assert parse_qty(" 4") == Ok(4) }
parse_qty ensures result >= 0
```

## Unsafe and C
`extern "c:z" fn crc32(c u64, b []u8, n u32) u64 +unsafe`, called as `unsafe { crc32(0, buf, n) } reason "zlib"` inside a `+unsafe` fn. `keel audit` lists each use.

## Habits that fail
| Don't write | Write |
|---|---|
| `let x = 1;` / `var` | `x := 1` |
| `fn f(x: int) -> int` | `fn f(x int) int` |
| `&x`, `&mut x` | `x`, `mut x` |
| `x.clone()` | `x.copy()` |
| `x.unwrap()`, `Vec<T>.new()` | `x!`, `[]` |
| `a::b` | `a.b` |
| `impl P { fn m(&self) }` | `fn P.m(self)` |
| `println!("{}", x)` | `print("{x}")` |
| `nil`, `try`/`throw` | `None`, `!Error`, `?` |
| `Ok(())`, `Err(e)` | nothing / `return e` |
| closures, tuples, shadowing | named fns, structs, new names |
| `import` | nothing: `fs.read(p)`, `mod.f()` |
