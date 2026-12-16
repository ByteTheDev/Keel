# Keel agent guide

Native, no GC, no null, no data races. SPEC.md is the full reference.

## Loop
1. `keel check --json`: one line per diagnostic, with a `fix`. Apply it literally.
2. `keel test` runs tests and contracts; `keel run f.kl args`.
3. `keel fmt` formats. Read `.kli` files to learn an API.

## Shape
```keel
struct Item { name Str, qty i64 }
enum Shape { Circle(f64), Rect(f64, f64) }

fn area(s Shape) f64 {
  match s {
    Circle(r) => 3.14 * r * r
    Rect(w, h) => w * h
  }
}

fn Item.total(self, price i64) i64 { self.qty * price }

fn biggest<T: Ord>(v Vec<T>) ?T {
  if v.is_empty() { return None }
  best := v[0].copy()
  for x in v { if x > best { best = x.copy() } }
  Some(best)
}

fn parse_qty(s Str) i64 !Error +alloc {
  n := s.trim().int().ok_or(Invalid("qty: {s}"))?
  if n < 0 { return Err(Invalid("negative")) }
  n
}

fn restock(mut stock Vec<Item>, own it Item) +alloc { stock.push(own it) }

fn main() !Error {
  limit := 3
  stock := Vec<Item>.new()
  restock(mut stock, Item{name: "nut", qty: parse_qty("2")?})
  for it in stock { print("{it.name}: {it.total(limit)}") }
  print(area(Rect(2.0, 3.0)))
  print(biggest([3, 9, 4]).or(0))
}
```

* No semicolons; the last expression is the value. `if`/`match` are expressions.
* `x := e` declares a local and `x = e` assigns. Locals cannot be redeclared (E102). Constants are lowercase `name := 1` at the top level.
* Uppercase names are types and variants; write `Shape.Circle(r)` only if ambiguous.
* A match must be exhaustive (`_ =>` is the fallback).
* String interpolation is `"{expr}"`; write `\{` for a literal brace.
* Numeric types never convert implicitly: write `f64(n)` or `i32(x)` (checked).
* Overflow, bad indexes and `unwrap` on `None` panic (uncatchable).

## Ownership (no lifetimes)
* Parameters are read borrows by default. `mut x T` lets the function write to `x`, and the caller writes `f(mut x)`. `own x T` takes ownership, and the caller writes `f(own x)`.
* Only numbers, bool and plain enums copy implicitly; everything else needs `.copy()` (cheap, copy-on-write).
* E204 (use after move) and E205 (implicit copy) fix as `x.copy()`.
* No stored references. Borrow part of a value with a scoped view: `view s in buf[0..4] { ... }` or `view mut c in st.counts { c += 1 }`.
* Slices (`[]T`) appear only as parameters and views.

## Effects
Signatures end with the effects they use: `+io +fs +net +db +time +alloc +unsafe`.
* No marker means pure.
* Any effect implies `+alloc`.
* `print`/`spawn`/channels need `+io`; interpolation and `push` need `+alloc`.
* E301 tells you the marker to add. `main` and tests have every effect.

## Errors
* `?T` is an Option: `Some(x)` or `None`.
* `T !E` is a Result: `Ok(x)` or `Err(e)`. `!E` alone returns nothing.
* `?` propagates. `.or(d)`, `.unwrap()`, `.ok_or(e)` and `.ok()` convert between them.
* The std error type is `Error`: `NotFound(Str) Denied(Str) Invalid(Str) Closed Timeout Other(Str)`.
* An ignored Result is E412.

## Concurrency
```keel
fn work(jobs Chan<i64>, out Tx<i64>) +io {
  for j in jobs { out.send(j * j) }
}

fn main() {
  jobs := Tx<i64>.new(8)
  out := Tx<i64>.new(8)
  res := out.receiver()
  t := spawn work(jobs.receiver(), out.copy())
  out.close()
  for i in 0..4 { jobs.send(i) }
  jobs.close()
  sum := 0
  for r in res { sum += r }
  t.join()
  total := Lock<i64>.new(0)
  view mut n in total { n += sum }
}
```
* `spawn f(args)` takes only owned or Copy arguments: `own x` or `x.copy()`.
* Shared mutable state: `Lock<T>` (via `view`) or channels.
* A channel closes when its last `Tx` drops. A nested lock order that could deadlock panics.

## Tests and contracts (`x.test.kl`, next to `x.kl`)
```keel-test
test "qty" { assert parse_qty(" 4") == Ok(4) }
parse_qty ensures result >= 0
```

## Unsafe and C
Calling C looks like this: `extern "c:z" fn crc32(c u64, b []u8, n u32) u64 +unsafe`. Call it as `unsafe { crc32(0, buf, n) } reason "zlib"`, and the enclosing fn needs `+unsafe`. `keel audit` lists every such use.

## Habits that fail
| Don't write | Write |
|---|---|
| `let x = 1;` / `var` | `x := 1` |
| `fn f(x: i32) -> i32` | `fn f(x i32) i32` |
| `&x`, `&mut x` | `x`, `mut x` |
| `x.clone()` | `x.copy()` |
| `a::b` | `a.b` |
| `impl P { fn m(&self) }` | `fn P.m(self)` |
| `println!("{}", x)` | `print("{x}")` |
| `nil`, `null` | `None` |
| `try`/`throw` | `!Error`, `?` |
| closures, tuples, shadowing | named fns, structs, new names |
| `const MAX = 3` | `max := 3` |
| `import` | nothing: call `fs.read(p)` and `mod.f()` directly |
| `x as f64` | `f64(x)` |
