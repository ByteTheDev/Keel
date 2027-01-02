# Keel Language Specification (v0)

Keel is a natively compiled, memory-safe systems language whose primary users are AI coding
agents. Every rule below is judged, in order, on **safety**, **agent correctness** (compiles and
works on the first try) and **token efficiency**, while keeping performance in the class of C and
Rust (native code, no GC, no hidden allocations).

Contents

1. Overview and design principles
2. Lexical structure
3. Grammar (EBNF)
4. Types
5. Values, ownership and moves
6. Projections (`view`)
7. Effects
8. Concurrency
9. Errors, options and panics
10. Modules, projects, tests and contracts
11. Interfaces (`.kli`) and tooling contract
12. Diagnostics and the error-code catalog
13. Runtime model (how the rules are implemented)
14. Keyword and name tokenization report
15. Rust comparison
16. Open questions
17. Appendix: standard library v0 API

---

## 1. Overview and design principles

```keel
enum Shape { Circle(f64), Rect(f64, f64) }

fn area(s Shape) f64 {
  match s {
    Circle(r) => 3.14159 * r * r
    Rect(w, h) => w * h
  }
}

fn load_user(id i64, mut db Db) User !Error +db {
  row := db.one("SELECT * FROM users WHERE id=?", [Int(id)])?
  User.from_row(own row)
}
```

* **Mutable value semantics.** Every variable owns an independent value. There are no references
  inside values, so there are no lifetimes, no dangling pointers, no garbage collector.
* **Three parameter modes.** `x T` borrows read-only (default, zero tokens), `mut x T` borrows
  exclusively for in-place mutation, `own x T` takes ownership. The caller repeats `mut`
  when it passes a named place, so every mutation is visible at the call site.
* **Data copies itself, handles do not.** Using a value of plain data where ownership is needed
  moves it on its last use and copies it otherwise (§5.3). `Vec`, `Str`, `Map` and `Set` are
  copy-on-write, so a copy is O(1). Handles (`Tx`, `Chan`, `Lock`, `Task`, `Conn`, `Db`) and
  values of a type parameter are moved with `own x` or copied with `.copy()`, always visibly.
* **Explicit signatures, local inference.** Parameter, return, error and effect types are always
  written. Locals use `:=` and are inferred.
* **Pure by default.** Side effects are declared with `+io +fs +net +db +time +alloc +unsafe`.
* **Safe defaults cost zero tokens.** Only deviations (mutation, moves, effects, unsafe) are
  marked.
* **Small core.** No macros, no operator overloading, no implicit numeric conversion, no
  exceptions, no inheritance, no closures, no null, no references stored in data.

---

## 2. Lexical structure

**Encoding.** Source files are UTF-8. File extensions: `.kl` (source), `.test.kl` (tests and
contracts), `.kli` (generated interface).

**Comments.** `//` to end of line. A comment block directly above an item is its doc comment;
the first line is copied into the `.kli` interface.

**Identifiers.**

| Class   | Form                 | Used for |
|---------|----------------------|----------|
| `IDENT` | `[a-z_][A-Za-z0-9_]*` | variables, parameters, functions, fields, constants, modules |
| `TNAME` | `[A-Z][A-Za-z0-9_]*`  | types, type parameters, traits, enum variants |

The case of the first letter is part of the grammar (it is what makes `Vec<i64>.new()` and
`a < b` unambiguous) and is enforced (E107). Primitive type names (`i64`, `f64`, `bool`, ...)
are the only lowercase type names.

**Keywords (28).**

```
fn struct enum trait type match if else while for in break continue return
mut own view spawn unsafe reason extern test assert requires ensures true false self
```

`Some None Ok Err` are prelude variant names, not keywords. `result` is an ordinary name that is
bound only inside `ensures` contracts.

**Literals.**

* Integers: `42`, `1_000_000`, `0xff`, `0b1010`, `0o17`. Untyped until context fixes the type
  (default `i64`). A literal that does not fit its type is error E401.
* Floats: `1.5`, `2.0e-3`, `1e9`. Default `f64`.
* Bytes: `'a'`, `'\n'`, `'\x00'` — a `u8` value (ASCII only).
* Strings: `"text {expr} more"`. `{expr}` interpolates any `Show` value (§4.6). Escapes:
  `\n \t \r \0 \\ \" \{ \} \xNN \u{NNNN}`. An interpolated string allocates (`+alloc`); a plain
  one is static.
* Raw strings: `` `anything "here" {not interpolated}` `` — no escapes, may span lines. Use them
  for JSON and SQL.
* `true`, `false`.

**Newlines are terminators.** A newline ends a statement when the previous token can end an
expression (identifier, literal, `)`, `]`, `}`, `?`, `_`, `break`, `continue`, `return`,
`true`, `false`, `self`, `++`, `--`, and `>`/`>>`, which may close type arguments) and the next line does not start with `.`, `&&`, `||` or `else`.
Newlines inside `(...)` and `[...]` are ignored. A newline after a binary operator or `,`
continues the expression. Semicolons are accepted as terminators and deleted by `keel fmt`
(they are never needed). Where a `;` separates two statements on one line, `keel fmt` puts them on
lines of their own, and breaks the braces around them; `keel fmt --compact` only breaks at the `;`.

---

## 3. Grammar (EBNF)

Notation: `{x}` zero or more, `[x]` optional, `|` alternative, `NL` statement terminator.
`sep` is `","`, `NL`, or both.

```ebnf
file        = { NL } { ( item | stmt ) NL { NL } } ;          (* statements: §10, entry point *)
item        = fn_decl | struct_decl | enum_decl | trait_decl | type_decl
            | const_decl | extern_decl | test_decl | contract ;

(* ---- items ---- *)
fn_decl     = fn_sig block ;
fn_sig      = "fn" fn_name [ gparams ] "(" [ params ] ")" [ ret ] { effect } ;
fn_name     = IDENT | TNAME [ gparams ] "." IDENT ;          (* plain fn | method/static fn *)
gparams     = "<" gparam { "," gparam } ">" ;
gparam      = TNAME [ ":" bound { "+" bound } ] ;
bound       = TNAME ;
params      = param { "," param } [ "," ] ;
param       = [ "mut" | "own" ] ( "self" | IDENT { "," [ "mut" | "own" ] IDENT } type ) ;
                                                             (* `a, b int`: one type for several *)
ret         = type [ "!" type ] | "!" type ;                 (* T, T !E, or !E *)
effect      = "+" IDENT ;                                    (* io fs net db time alloc unsafe *)

struct_decl = "struct" TNAME [ gparams ] "{" [ field { sep field } [ sep ] ] "}" ;
field       = IDENT { "," IDENT } type ;                        (* `x, y int` *)
enum_decl   = "enum" TNAME [ gparams ] "{" [ variant { sep variant } [ sep ] ] "}" ;
variant     = TNAME [ "(" type { "," type } ")" ] ;
trait_decl  = "trait" TNAME "{" { NL } { fn_sig NL { NL } } "}" ;
type_decl   = "type" TNAME [ gparams ] "=" type ;
const_decl  = IDENT ":=" expr ;                              (* constant expression *)
extern_decl = "extern" STRING fn_sig ;                       (* STRING is "c" *)
test_decl   = "test" STRING block ;                          (* only in *.test.kl *)
contract    = qname ( "requires" | "ensures" ) expr ;        (* only in *.test.kl *)
qname       = IDENT | TNAME "." IDENT ;

(* ---- types ---- *)
type        = "(" ")"                                        (* unit *)
            | "?" type                                       (* option *)
            | "[" "]" type                                   (* slice view, second-class *)
            | "fn" "(" [ ptype { "," ptype } ] ")" [ ret ] { effect }
            | [ IDENT "." ] TNAME [ "<" type { "," type } ">" ]   (* named, maybe module-qualified *)
            | PRIM ;
ptype       = [ "mut" | "own" ] type ;
PRIM        = "i8"|"i16"|"i32"|"i64"|"u8"|"u16"|"u32"|"u64"|"f32"|"f64"|"bool"|"ptr" ;

(* ---- statements ---- *)
block       = "{" { NL } { stmt NL { NL } } [ expr { NL } ] "}" ;
stmt        = IDENT ":=" expr                                (* declare local *)
            | place asgn_op expr                             (* assign *)
            | place ( "++" | "--" )                          (* place += 1, place -= 1 *)
            | "while" cond block
            | "for" bind [ "," bind ] "in" [ "own" ] expr_ns block
            | "assert" expr
            | expr ;
bind        = IDENT | "_" ;
cond        = expr_ns | IDENT ":=" expr_ns ;                 (* runs when the option/result has a value *)
asgn_op     = "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" ;
place       = ( IDENT | "self" ) { "." IDENT | "[" expr "]" } ;

(* ---- expressions (lowest to highest precedence) ---- *)
expr        = range { "??" range } ;                         (* `a ?? b`: value of a, or else b *)
range       = or_e [ ".." or_e ] ;                           (* ranges: for, view, index only *)
or_e        = and_e { "||" and_e } ;
and_e       = cmp_e { "&&" cmp_e } ;
cmp_e       = bor_e [ ( "==" | "!=" | "<" | "<=" | ">" | ">=" | "in" ) bor_e ]
            | bor_e ( "<" | "<=" ) bor_e ( "<" | "<=" ) bor_e   (* a <= x < b *)
            | bor_e ( ">" | ">=" ) bor_e ( ">" | ">=" ) bor_e ;
bor_e       = bxor_e { "|" bxor_e } ;
bxor_e      = band_e { "^" band_e } ;
band_e      = shift_e { "&" shift_e } ;
shift_e     = add_e { ( "<<" | ">>" ) add_e } ;
add_e       = mul_e { ( "+" | "-" ) mul_e } ;
mul_e       = unary { ( "*" | "/" | "%" ) unary } ;
unary       = ( "-" | "!" ) unary | postfix ;
postfix     = primary { "." IDENT [ args ] | args | "[" index "]" | "?" | "!" } ;
                                                             (* `x!` (no space before `!`) is x.unwrap() *)
index       = expr | [ or_e ] ".." [ or_e ] ;                (* v[i], s[a..b], s[a..], s[..b] *)
args        = "(" [ arg { "," arg } [ "," ] ] ")" ;
arg         = [ "mut" | "own" ] expr ;
primary     = INT | FLOAT | BYTE | STRING | RAWSTRING | "true" | "false" | "self"
            | IDENT
            | tpath [ struct_lit ]                           (* type, variant, struct literal *)
            | "(" expr ")"
            | "[" [ expr { "," expr } [ "," ] ] "]"          (* Vec literal *)
            | "[" expr ";" expr "]"                          (* [x; n]: Vec.fill(n, x) *)
            | "{" "}"                                        (* empty Map, where a value is expected *)
            | block
            | "if" cond block [ "else" ( if_tail | block ) ]
            | "match" [ "own" ] expr_ns "{" { NL } { arm sep } "}"
            | "view" [ "mut" ] IDENT "in" expr_ns block      (* value of the block *)
            | "spawn" postfix                                (* must be a call *)
            | "unsafe" block "reason" STRING
            | "return" [ expr ] | "break" | "continue" ;     (* type: never *)
if_tail     = "if" cond block [ "else" ( if_tail | block ) ] ;
tpath       = [ IDENT "." ] TNAME [ "<" type { "," type } ">" ] [ "." TNAME ] ;
struct_lit  = "{" { NL } [ finit { sep finit } [ sep ] ] "}" ;
finit       = IDENT [ ":" expr ] ;                           (* `name` alone = `name: name` *)
arm         = pattern [ "if" expr ] "=>" ( expr | place asgn_op expr | place ( "++" | "--" ) ) ;
pattern     = pat1 { "|" pat1 } ;
pat1        = "_" | INT | "-" INT | BYTE | STRING | "true" | "false"
            | IDENT                                          (* binding *)
            | [ TNAME "." ] TNAME [ "(" pattern { "," pattern } ")" ] ;  (* variant *)

(* expr_ns: an expr in which a struct literal may not appear at top level
   (the `{` after an if/while/for/match/view head always opens the block).
   Wrap a struct literal in parentheses to use it there. *)
```

**Disambiguation rules.**

1. In expression position `TNAME <` always opens type arguments (`Vec<i64>.new()`); `IDENT <`
   is always a comparison. Generic *functions* never take explicit type arguments; their type
   parameters are inferred from arguments or the expected type (E405 if impossible).
2. `TNAME {` opens a struct literal except directly in an `if`/`while`/`for`/`match`/`view` head.
3. In patterns, `IDENT` binds and `TNAME` names a variant.
4. A `..` range is legal only as a `for` iterable, a `view` source, or inside `[ ]` indexing
   (where either bound may be omitted).
5. `return`, `break` and `continue` are expressions of type *never*, so they can end a match
   arm (`None => return Err(e)`); a never-typed branch unifies with any type.
6. `for x in v` borrows each element of `v` (read-only). `for x in own v` consumes `v` and
   binds each element as owned (needed e.g. to `join()` a `Vec<Task<T>>`). Elements received
   from a channel (`for x in ch`) are always owned.
7. `for i in n` with an integer `n` counts `0..n`.
8. `a <= x < b` means `a <= x && x < b` and evaluates `x` once. Only two comparisons in the
   same direction chain; anything else is E012.
9. `x in c` is `c.contains(x)`: an element of a `Vec`, slice or `Set`, a key of a `Map`, or a
   substring or byte of a `Str`.

---

## 4. Types

### 4.1 Primitive types

| Type | Meaning | Copy |
|------|---------|------|
| `i8 i16 i32 i64` | signed integers (`i64` is the default; `int` is another name for it) | yes |
| `u8 u16 u32 u64` | unsigned integers (`u8` is a byte) | yes |
| `f32 f64` | IEEE-754 floats (`f64` default; `float` is another name for it) | yes |
| `bool` | `true` / `false` | yes |
| `ptr` | opaque C pointer; usable only in `unsafe` | yes |
| `()` | unit: the result of a function with no return type (`Task<()>`, `Vec<Task<()>>`) | yes |

Lengths, indices and counts are `i64` everywhere (no `usize` casts).

### 4.2 Built-in generic types (prelude)

| Type | Meaning | Copy | `.copy()` |
|------|---------|------|-----------|
| `Str` | immutable-by-default UTF-8 text, copy-on-write | no | O(1) share |
| `Vec<T>` | growable array, copy-on-write | no | O(1) share |
| `Map<K, V>` | insertion-ordered hash map (`K: Hash`), copy-on-write | no | O(1) share |
| `Set<T>` | insertion-ordered hash set (`T: Hash`), copy-on-write | no | O(1) share |
| `?T` | option: `Some(x)` or `None` | if `T` is | yes |
| `T !E` | result: `Ok(x)` or `Err(e)`; only written as a return type | if both are | yes |
| `[]T` | read-only (or `mut`) view of contiguous elements; second-class (§6) | — | → `Vec<T>` |
| `Lock<T>` | mutex-protected shared value (handle) | no | aliases the handle |
| `Tx<T>` | sending end of a channel (handle) | no | adds a sender |
| `Chan<T>` | receiving end of a channel (handle) | no | adds a receiver |
| `Task<T>` | running thread; `join()` yields `T` | no | not copyable |
| `fn(A, mut B) R !E +eff` | non-capturing function value | yes | — |

Prelude enums: `Error` (the standard error type, §9), `Json`, `Val` (stdlib, §D).

### 4.3 User types

```keel
struct User { id i64, name Str, tags Vec<Str> }
enum Shape { Circle(f64), Rect(f64, f64), Empty }
struct Stack<T> { items Vec<T> }
type UserId = i64                    // transparent alias
trait Show { fn str(self) Str }      // structural: any type with these methods satisfies it
```

* Struct literals name every field: `User{id: 1, name: n, tags: []}`; `User{id, name, tags}` is
  shorthand when locals have the field names. A missing field is E410.
* **Positional construction:** `User(1, n, [])` is the same literal with the fields in
  declaration order (when no enum variant has the struct's name).
* Fields of one type can share it: `struct P { x, y int }`.
* Variants are written unqualified when the expected type or a unique name determines them
  (`Circle(1.0)`), otherwise qualified (`Shape.Circle(1.0)`).
* **Recursive types need no `Box`.** A struct/enum field whose type cycles back to the
  containing type without passing through `Vec`/`Map`/`Set` is stored behind a copy-on-write
  heap cell automatically (constructing one is an allocation, so it needs `+alloc`).
* No inheritance. Behaviour is shared through structural traits and generics.

### 4.4 Generics and traits

```keel
fn max<T: Ord>(a T, b T) T { if a > b { a } else { b } }
fn Stack<T>.push(mut self, own x T) +alloc { self.items.push(own x) }
```

* Type parameters are `TNAME`s with optional bounds `T: A + B`.
* Generic bodies are checked once, against their bounds; code is monomorphized.
* Built-in traits are derived automatically: **`Copy`** (all fields Copy), **`Eq`** (no fn,
  handle or `ptr` fields), **`Hash`** (Eq and no floats), **`Ord`** (integers, floats, `u8`,
  `Str`, and structs whose fields are all `Ord`, compared field by field in declaration order), **`Show`** (everything except handles, fns and `ptr`).
* Plain data (numbers, `bool`, `Str`, `Vec`, `Map`, `Set`, `?T`, `T !E` and structs and enums
  made of these; no handles, fns, slices, `ptr`, `Error` or type parameters) has `x.to_state()
  Str` and `x.restored(text Str)`, which returns `x` with the text loaded into it (E422
  otherwise). Struct fields are matched by name; one that is missing or no longer fits keeps the
  value it has in `x`. Every other value is replaced whole or left alone. The text format is
  internal: use `json` to exchange data. A type's own method of the same name wins.
* A user trait is satisfied by any type that has methods with the same names and signatures.
  There are no trait objects: use an `enum` for heterogeneous collections.

### 4.5 Functions and methods

```keel
fn name(a A, mut b B, own c C) R !E +io { ... }          // free function
fn add(a, b int) int { a + b }                           // a and b share the type
fn Point.len(self) f64 { ... }                           // method: first param is self
fn Point.new(x f64, y f64) Point { ... }                 // static fn: no self
```

* Methods are called `p.len()`; static fns `Point.new(1.0, 2.0)`; functions in other modules
  `geo.dist(a, b)`.
* **Empty argument lists are optional** after a method name and on a parameterless function that
  is indexed, iterated or followed by `.`: `v.len`, `s.trim.lower`, `input.lines`, `os.args[1]`,
  `for a in os.args`. A struct field of the same name wins. `f` alone is the function value.
* The receiver mode (`self`, `mut self`, `own self`) is not repeated at the call site.
* No return type means the function returns nothing (the unit type `()`, which can also be
  written: `fn f() ()` is the same signature). The last expression of the body is the return
  value; `return` is only for early exit.
* Overloading does not exist; names are unique per scope.

### 4.6 Typing rules (summary)

* **Expected types flow inward.** Literals, `[]`, `None`, `Some(x)`, `Ok(x)`, `Err(e)`,
  unqualified variants, `if`/`match` branches and blocks take their type from context.
* **Option/result wrapping.** Where `?T` is expected, a `T` value is accepted (wrapped in
  `Some`). Where `T !E` is expected (function result), a `T` value is `Ok`, and an `E` value
  that cannot be a `T` is `Err`: `return Invalid("bad")`.
* **No implicit numeric conversion.** Both operands of arithmetic/comparison have the same type
  (E408 otherwise). Convert with the type name: `i64(x)`, `u8(n)`, `f64(i)`. Widening is exact;
  narrowing and float→int conversion panic if the value does not fit (never truncate silently).
* **Operators.** `+ - * / %` on numbers (`+` also concatenates `Str`, which allocates);
  `& | ^ << >> ` on integers; `&& || !` on `bool`; `== !=` on `Eq` types (and `x == None` on any
  option); `< <= > >=` on `Ord` types.
* **Conditions are `bool`** (E419: no truthiness).
* **`if` without `else`** has no value (E409 if one is used).
* **Discarding a result is an error** (E412): handle it with `?`, `match` or `.or(...)`.
* **`?`** on `?T` requires the function to return an option; on `T !E1` requires `!E2` where
  `E1 == E2` or `E2` has exactly one variant whose payload is `E1` (it is wrapped automatically;
  E411 otherwise).
* **Interpolation `{x}`** requires `x: Show`. Strings print raw at top level and quoted inside
  containers.

---

## 5. Values, ownership and moves

### 5.1 Places and roots

A *place* is a local, parameter, `self`, view binding, or a field/index path from one
(`u.name`, `v[i].x`, `m["k"]`). Its *root* is the variable it starts from. Every root has a
mode:

| Root | Mode |
|------|------|
| local declared with `:=`, `own` param, binding of `match own`/a temporary scrutinee | **owned** |
| default param, `self`, `view x`, `for` element, binding of a matched place | **read** |
| `mut` param, `mut self`, `view mut x` | **mut** |

Locals are always reassignable and mutable.

### 5.2 Operations

| Operation | Allowed when | Else |
|-----------|--------------|------|
| read / borrow a place | root is live | E204 |
| mutate (`=`, `op=`, pass as `mut`, call a `mut self` method) | root is owned or mut | E202 |
| move (see 5.3) a non-Copy value | the place is a whole owned root | E201 (borrowed root), E210 (field/index) |
| implicitly copy a non-Copy value | it is *plain data*: no handle and no type parameter inside (§5.3) | E205 — write `.copy()` |
| `.copy()` | type is not a resource (`Task`, `tcp.Conn`, `tcp.Listener`, `Db`) | E413 |

### 5.3 Where moves happen

A non-Copy value is **consumed** when a place is used as:

1. an argument to an `own` parameter;
2. the initializer of `:=`, the right side of `=`, a field in a struct literal, an element of a
   `[...]` literal, a variant payload `Some(x)`;
3. the returned value of a function (tail expression or `return x`);
4. the receiver of an `own self` method;
5. the scrutinee of `match own x` or the iterable of `for x in own v`;
6. an argument of `spawn`.

Consuming **plain data** (a type with no handle and no type parameter anywhere inside) needs no
marker. The place is moved if that is legal and it is not used again; otherwise it is copied
(O(1), copy-on-write). So `names.push(line)`, `first := v[0]` and `spawn work(data)` are always
valid, and no such use can cause E201, E204, E205, E206, E210 or E211.

Consuming **anything else** (`Tx`, `Chan`, `Lock`, `Task`, `Conn`, `Db`, a `T`, or a type that
contains one) is always a move, because a copy would be observable or impossible. As an argument
in 1 and 6 it must be written `own x` (E206, E211) or `x.copy()`. An explicit `own x` is a move
for every type, plain data included.

Temporaries (calls, literals, `.copy()` results) are owned and need no marker. Copy values are
copied, never moved. After a move the root is **dead** until reassigned; using it is E204, whose
fix replaces the move with `.copy()`. Moves are tracked flow-sensitively: a move in one branch
makes the root dead after the branch; a move inside a loop of a root declared outside the loop
is E204 unless the root is reassigned before the next iteration.

```keel
row := db.one(q, [])?
u := User.from_row(own row)
print(row.text("name"))      // `own` forced a move: E204 src/user.kl:3:7 moved 'row' used again | fix: row.copy()
```

### 5.4 Call-site rules

* Read params accept any expression; a place is borrowed (no copy, no marker).
* `mut` params require a mutable place written `mut p` (E203 if missing, E215 if not a place).
* `own` params require `own p` for a place that is not plain data (§5.3); everything else needs
  nothing.
* A marker on a parameter that does not have that mode is E212.
* **Exclusivity:** a place passed as `mut` (including a `mut self` receiver) may not overlap any
  other non-Copy argument of the same call (E207). Places overlap when one is a prefix of the
  other; any index `[i]` overlaps its whole base. Copy-typed arguments are evaluated into
  temporaries first and never conflict (`v.push(v[0])` is fine for `Vec<i64>`).

### 5.5 Drops

When an owned root goes out of scope it is dropped (refcounts released, memory freed, handles
closed). Dropping is automatic, deterministic and never observable except for resources. There
are no user destructors.

### 5.6 Why this is memory safe

* Values never contain references, so nothing can dangle; the only borrows are parameters and
  views, which cannot outlive the call or block that created them (they cannot be stored,
  returned, moved or captured — §6).
* While a place is lent as `mut`, nothing else in the same call can observe it (5.4), and while
  it is viewed it cannot be modified (§6). Hence no aliasing mutable access.
* Every local is initialized at declaration; there is no null; enum access goes through
  exhaustive `match`.
* Index, slice, conversion, overflow, division and shift checks panic instead of invoking UB.
* `unsafe` is the only way to call C or touch `ptr`, and it is visible in signatures (§7).

---

## 6. Projections (`view`)

A projection gives a scoped name to part of a value without copying it:

```keel
view hdr in buf[0..16] { ver := hdr[0]; len := hdr.u32le(4) }   // hdr: []u8, read-only
view mut c in state.stats.counters { c.hits += 1 }               // alias of a nested place
view mut m in shared { m["k"] = 1 }                               // shared: Lock<Map<Str,i64>>
```

| Source | Binding type | Effect |
|--------|--------------|--------|
| `v[a..b]` or `v` where `v: Vec<T>` | `[]T` | bounds checked on entry; `mut` makes `v` unique first (`+alloc`) |
| any other place `p` of type `T` | `T` | — |
| a `Lock<T>` value | `T` | acquires the lock for the block (`+io`) |

Rules:

1. **No escape.** The binding is a read (or mut) root (§5.1). It cannot be moved, returned,
   stored, assigned to an outer variable, passed as `own`, or given to `spawn`; copying it out
   requires `.copy()` (for `[]T`, `.copy()` yields a `Vec<T>`). Violations: E209 (slice) or
   E201/E205.
2. **Freezing.** During a read view the root of the source cannot be mutated or moved; during a
   `mut` view the root cannot be used at all (E208). Lock views do not freeze anything: the lock
   itself provides exclusion. Re-locking a lock already held by the same thread panics.
   **Lock order.** The runtime records the order of nested lock views (lock A held while
   taking lock B) and panics with `lock order inversion (potential deadlock)` the first time
   any thread takes two locks in an order that closes a cycle (B then A; or A→B, B→C, C→A),
   naming the site that recorded the opposite order. The inversion is caught even on runs that
   would not have deadlocked. Unnested lock views pay nothing for this.
3. **Slices are second-class.** `[]T` may appear only as the type of a read/`mut` parameter or a
   view binding. Passing `v`, `v[a..b]` or another slice to a `[]T` parameter creates a
   temporary view for the duration of the call. `[]T` in a field, payload, return type, generic
   argument or `:=` is E209.
4. `[]T` supports `len`, `[i]`, `[a..b]` (as an argument or view source), `for`, `contains`,
   `copy`, and on `[]u8`: `u16le u16be u32le u32be u64le u64be` (bounds-checked reads at a byte
   offset) and `text()` (`?Str`, validates UTF-8, allocates).

---

## 7. Effects

Effects: `+io` (console, process, environment, threads, locks, channels), `+fs`
(files), `+net` (sockets, HTTP), `+db` (database), `+time` (clock, sleep), `+unsafe` (C calls,
raw pointers). `+alloc` is still accepted but never required: allocation is implicit.

1. A function without markers is **pure**: deterministic, no I/O (it may allocate).
2. A function may perform an effect only if it declares it. Calling a function (or function
   value) requires every effect in the callee's signature: E301, whose fix inserts the marker.
3. **Allocation is not declared.** Earlier versions required `+alloc` on otherwise-pure
   functions that allocate; it cost tokens on most functions and caught no bugs.
4. Intrinsic effects:
   * `+io`: `print`, `log`, `spawn`, `join`, channel operations, `view` of a `Lock`.
   * `+unsafe`: an `unsafe { } reason "..."` block (E302 without it); calls to `extern`
     functions are legal only inside such a block (E303).
   * `.copy()`, moves, reads, arithmetic and panics need no effect.
5. `main`, tests, and `keel run` scripts have all effects.
6. Function values carry effects in their type. A function with effects `F` can be passed where
   `fn(...) R +G` is expected iff `F ⊆ G`.
7. Contracts must be pure (allocation allowed): E304.
8. Declared-but-unused effects are allowed (`keel check --strict` reports them).

---

## 8. Concurrency

```keel
fn work(jobs Chan<Job>, out Tx<Res>) i64 +io {
  n := 0
  for j in jobs {
    out.send(run(j))
    n += 1
  }
  n
}
fn main() {
  jobs := Tx<Job>.new(64)
  out := Tx<Res>.new(64)
  results := out.receiver()
  tasks := Vec<Task<i64>>.new()
  for i in 0..4 { tasks.push(spawn work(jobs.receiver(), out.copy())) }
  out.close()                     // workers now hold the only senders of `out`
  for j in load() { jobs.send(j) }
  jobs.close()                    // workers' `for j in jobs` loops end once drained
  for r in results { show(r) }    // ends when every worker has returned
}
```

1. `spawn f(args)` starts `f` on a new OS thread and returns `Task<R>`. Every argument must be
   owned: a Copy value, a temporary (including `x.copy()`), or `own x` (E211). `mut` arguments
   are not allowed.
2. `t.join()` waits and returns `R`. Dropping an unjoined task detaches it.
3. The only shared mutable state is `Lock<T>` (accessed with `view [mut] x in lock {}`) and
   channels. `.copy()` of a `Lock<T>` returns another handle to the same lock.
4. **Channels have two ends.** `Tx<T>.new(cap)` creates a channel and returns its first
   sender; `tx.copy()` adds a sender and `tx.receiver()` adds a receiver, a `Chan<T>`, whose
   `.copy()` adds another. New senders come only from live senders, so a channel closes exactly
   once: when its last `Tx` is dropped, or given up early with `tx.close()`. There is no other
   way to close one, so a producer cannot forget to.
   * `tx.send(own v) bool` blocks while the buffer is full. It returns `false` (and drops `v`)
     once every receiver has been dropped, so a producer never blocks forever on a dead
     consumer.
   * `ch.recv() ?T` blocks while the channel is empty and open; it returns `None` once the
     channel is closed and drained. `for x in ch { }` receives until then (`x` is owned).
   * Sends before the first receiver exists are buffered.
5. **Data-race freedom.** Ordinary values are logically disjoint; sharing exists only at the
   copy-on-write level, where buffers are reference-counted atomically and written only when
   their count is 1. A thread therefore only ever writes memory no other thread can reach, except
   inside a lock or a channel, which synchronize. Safe Keel has no data races.
6. A panic in any thread aborts the process with a message.

---

## 9. Errors, options and panics

```keel
fn parse_port(s Str) i64 !Error {
  n := s.int().ok_or(Invalid("port: {s}"))?
  if n < 1 || n > 65535 { return Invalid("port out of range: {n}") }
  n
}
```

* `x!` is `x.unwrap()` on an option or result.
* `?T` values: `Some(x)`, `None`. Helpers: `o.or(default)`, `o.unwrap()` (panics on `None`),
  `o.ok_or(e)` (→ `T !E`), `o == None`.
* `T !E` values: `Ok(x)`, `Err(e)`. Helpers: `r.or(default)`, `r.unwrap()`, `r.ok()` (→ `?T`).
* The prelude error type used by the whole standard library:
  `enum Error { NotFound(Str), Denied(Str), Invalid(Str), Closed, Timeout, Other(Str) }`.
* User error enums wrap it for automatic lifting: `enum AppErr { Io(Error), Missing(i64) }`
  lets `?` turn an `Error` into `AppErr.Io(e)`.
* `fn main() !E` prints `error: <e>` and exits with status 1 when it returns `Err`.
* **Panics** (`panic("msg")`, failed `assert`, `unwrap` on `None`, out-of-bounds index, integer
  overflow, division by zero, failed narrowing) print the message and source location and
  abort the process. They cannot be caught. There are no exceptions.

---

## 10. Modules, projects, tests and contracts

* **A file is a module, named by its file stem.** A project is a directory whose sources are
  in `dir/src` (or `dir` itself if it has no `src`). `src/net/http_util.kl` is module
  `http_util`: directories only organize files, so references stay short
  (`http_util.get(..)`) and never collide with expression syntax. Two source files with the same
  stem are an error (E505). A single file given to `keel run`/`keel build` is a one-module
  project whose module is `main`.
* **No imports.** Other modules are referenced by path (`user.load(..)`, `user.User`);
  the compiler finds them. Standard modules (`io fs net time json tcp http db os fmt math ui frontend crypto compress wasm system random physics`) are
  always in scope. A local variable shadows a module of the same name. A user module may not
  reuse a standard module name (E503).
* **Visibility.** Every top-level name is public, except names starting with `_`, which are
  private to their module and its test file (E109).
* **Entry point.** Top-level statements in `src/main.kl` (or the single file) are the program:
  they form an implicit `fn main()`, or `fn main() !Error` if they use `?`. Writing `fn main()`
  or `fn main() !E` instead is equivalent; a file may not do both (E003).
  In such a script, `x := e` is a local of the implicit `main`, except that a constant
  expression which a function refers to and the script never changes is a module constant.
  Functions see constants, never script locals.
* **Every command takes a file or a project directory** (default `.`): `keel run examples/todo`.
  `keel build dir` writes the executable `dir/<dir name>`.
* **Tests** live in `x.test.kl` next to `x.kl` and share its namespace (they see `_` names):

  ```keel
  // user.test.kl
  test "parses ids" {
    assert parse_id("42") == Some(42)
  }
  parse_id requires s.len() > 0
  parse_id ensures result == None || result.unwrap() > 0
  ```

  `assert e` reports the source text of `e` and, for comparisons, both values.
* **Contracts** (`f requires e`, `f ensures e`) are also written only in the test file, one per
  line. Parameter names and `self` are in scope; `ensures` also sees `result` (the success
  value). `keel test` compiles every contract into runtime checks around the function; release
  builds do not include them.

---

## 11. Interfaces (`.kli`) and tooling contract

`keel iface` writes `x.kli` next to every `x.kl`: each public declaration with its full
signature and the first line of its doc comment, no bodies. In a project, every `build`,
`run`, `check` and `test` refreshes them, so they can be committed and read in place of the
sources. `keel iface --check` exits 1 if any is stale (for CI).

```keel
// user.kli: generated by keel; the public interface of module user

// A user record.
struct User { id i64, name Str, .. }        // `..`: the struct has private (`_`) fields

// Loads one user by id.
fn load_user(id i64, mut db Db) User !Error +db
fn User.from_row(own r Row) User
```

Agents are expected to read `.kli` files instead of sources.

| Command | Does |
|---|---|
| `keel build [path] [-o out] [--size]` | compile to a native executable (needs an entry point, §10). `--size` favors smaller binaries. `--debug` compiles unoptimized with debug information (`-g`), and the C names each Keel line with `#line`, so a debugger shows `.kl` source; on macOS the information goes to `<out>.dSYM` beside the executable. It cannot be combined with `--size` or `--freestanding` |
| `keel run [path] [args...]` | check, reuse or build native code, and run in a temporary executable location |
| `keel test [path]` | build every `test` block and contract, run them, print `ok`/`FAIL` lines |
| `keel check [path] [--json]` | all diagnostics, one per line (`--json`: one JSON object per line) |
| `keel wasm [path] [-o out] [--size]` | build a WASI Preview 1 command with the WASI SDK (`WASI_SDK_PATH`, or `wasm32-wasip1-clang` on PATH) |
| `keel lsp [project]` | language server over standard I/O |
| `keel debug` | debugger adapter for editors: Debug Adapter Protocol over standard I/O, built on `lldb-dap` (see below) |
| `keel pkg add NAME DIR\|GIT_URL[#TAG]` | copy a package's modules into `vendor/NAME`; also `update NAME`, `remove NAME`, `list`, `verify` |
| `keel guide [module|list]` | show the agent guide, list embedded modules or print one public API |
| `keel fmt [paths...] [--compact] [--check]` | format in place; `--check` lists unformatted files and exits 1 |
| `keel audit [path] [--json]` | every `unsafe` block (with its reason), `extern` and `+unsafe` fn, with its call path from `main` |
| `keel iface [path] [--check]` | write (or check) the `.kli` files |
| `keel emit-c [path] [--test] [--debug]` | print the generated C (`--debug`: with the `#line` directives of a debug build) |
| `keel version` | print the compiler version |

Exit codes: 0 success; 1 diagnostics (or a failed `--check`); 2 usage or I/O error; 3 C
compiler failure. `run` and `test` exit with the program's own status (101 after a panic).

**`keel build`** can reuse the native executable for an unchanged program.
The front end still checks the sources. The cache compares generated C, runtime
and toolchain identity and verifies the executable before publishing an independent
copy. Set `KEEL_NO_CACHE=1` to bypass executable reuse. Size-optimized, debug, instrumented,
external C and database builds bypass this cache. `KEEL_KEEP_C=1` prints the
retained generated file path. Builds keep neighboring C sources intact.

Programs with more than 256 KiB of generated functions are split into C units, compiled in
parallel and cached one by one, so an edit recompiles only the units it changes. Small functions
are copied into each unit that calls them and can still be inlined there.

**`keel wasm`** supports everything except tasks, locks, channels, network, databases and C code,
which are build errors. Files are visible only in directories the host grants.

**`keel lsp`** reports diagnostics for unsaved text and provides quick fixes, formatting, hover,
go-to-definition, document and workspace symbols, and folding. It also finds references
and renames, across the files of a project when `project` is given. Rename is refused for names
without a declaration in your files, and when the result would not check or would change what a
name refers to.

**`keel debug`** is started by an editor, and refuses a terminal. Its `launch` request takes
`program` (a `.kl` file or a project folder), builds it with debug information (`-O0 -g` and
`#line`, as `keel build --debug`), and starts `lldb-dap` on the result. Every message passes
through unchanged except these: function breakpoints are set on the C functions of the Keel
functions they name (`ratio`, `text.title`, or a method's own name such as `push`); stack frames
show Keel function names, and frames in generated code have no source; locals drop the `_<n>`
counter that the C code adds (`a_1` shows as `a`). A stop in a runtime panic function (`k_panic`,
`k_panicf`, `rt_panic`) is on by default; `"keelBreakOnPanic": false` turns it off. A build error
fails the launch and its diagnostics go to the debug console. The build directory is removed when
the session ends. `lldb-dap` is found through `KEEL_LLDB_DAP`, then `xcrun -f lldb-dap` on macOS,
then `PATH`.

Limits: evaluate and watch expressions use C names, and function breakpoints ignore conditions.
Only macOS with `lldb-dap` 21 has been run; Linux and Windows have not.

**`keel pkg`** works on sources. A package's modules become part of the project, so names must
not clash and builds never use the network. `add` and `update` check the whole project first and
print the package's `unsafe` and `extern` items. `update` and `remove` refuse to discard local
edits. Git packages record their commit; the change detection is not a signature.

**`keel fmt`** keeps the author's line breaks (they terminate statements) and fixes everything
else: 2-space indentation per open bracket (one level per line), one space around binary
operators and after `,` and `:`, none inside `()`/`[]`/`<>`, `x?`, `?T`, `!E`, `+io`, `-x`,
`0..n`, `[]u8`, `P{x: 1}` for literals, `if c { x }` and `{}` for blocks, at most one blank
line (none after `{` or before `}`), no trailing spaces, one final newline. It only formats
files that parse, and it refuses any result that does not lex to the same tokens.

**`keel fmt --compact`** removes indentation, blank lines and optional spaces for
smaller prompts. It edits files in place and checks token and comment equivalence.
Use a copy to preserve the original layout. Plain `keel fmt` restores standard spacing
and indentation but cannot recover deleted blank lines.

**`keel audit`** prints one line per item:
`unsafe src/x.kl:9:3 c_abs reason "..." | path: main -> c_abs`. The path is the shortest call
chain from `main`; since `+unsafe` must be declared by every function on it, it is also the
list of signatures that carry the effect.

---

## 12. Diagnostics and the error-code catalog

Default format, one line per error, many errors per run:

```
E204 src/user.kl:12:5 moved 'row' used again | fix: row.copy()
```

`--json` prints one JSON object per line:

```json
{"code":"E204","file":"src/user.kl","line":12,"col":5,"msg":"moved 'row' used again",
 "why":"'row' was moved at 11:24 (own row); a moved value cannot be used",
 "fix":{"edit":"row.copy()","range":{"line":11,"col":24,"end_line":11,"end_col":31}}}
```

`fix.edit` replaces `fix.range` verbatim (an empty range inserts). `fix` is `null` only for the
codes marked "—" below.

### E0xx — syntax

| Code | Message | Mechanical fix |
|------|---------|----------------|
| E001 | unexpected character `c` | delete it |
| E002 | unterminated string | insert closing `"` |
| E003 | expected `X`, found `Y` | insert `X` |
| E004 | invalid number literal | — |
| E005 | invalid escape `\q` | `\\q` |
| E006 | bad interpolation in string | escape the brace: `\{` (or use a raw string) |
| E007 | `let`/`var` not used: write `x := e` | `x := e` |
| E008 | `->` not used before return type | delete `->` |
| E009 | parameter types follow the name without `:` | `x T` |
| E010 | `::` path separator not used | `.` |
| E011 | `&`/`&mut` borrow syntax not used | remove `&` / write `mut x` |
| E012 | comparisons only chain as a range like `a <= x < b` | `a < b && b < c` |
| E013 | range `..` outside `for`, `view` or `[ ]` | — |

### E1xx — names

| Code | Message | Mechanical fix |
|------|---------|----------------|
| E101 | unknown name `x` | closest name in scope |
| E102 | `x` already declared in this function | `x = e` (assign) |
| E103 | unknown type `T` | closest type name |
| E104 | type `T` has no field `f` | closest field |
| E105 | type `T` has no method `m` | closest method |
| E106 | unknown module `m` | closest module |
| E107 | `x` must start with an uppercase/lowercase letter | the renamed identifier |
| E108 | duplicate definition of `x` | — |
| E109 | `_x` is private to module `m` | — |
| E110 | enum `E` has no variant `V` | closest variant |
| E111 | ambiguous variant `V` (in `A` and `B`) | `A.V` |
| E112 | contract or test refers to unknown function `f` | closest function |

### E2xx — ownership

| Code | Message | Mechanical fix |
|------|---------|----------------|
| E201 | cannot move borrowed `x` | `x.copy()` |
| E202 | cannot mutate read-only `x` | declare the parameter `mut x T` |
| E203 | missing `mut` for parameter `p` | `mut x` |
| E204 | moved `x` used again | `x.copy()` at the move |
| E205 | implicit copy of non-Copy `x` | `x.copy()` |
| E206 | missing `own` for parameter `p` | `own x` (or `x.copy()` if `x` is used later) |
| E207 | `x` is passed as `mut` and also used in the same call | `tmp := <other arg>.copy()` before the call |
| E208 | cannot modify `x` while it is viewed | — |
| E209 | slice/view `x` cannot escape its block | `x.copy()` |
| E210 | cannot move out of field or element `x.f` | `x.f.copy()` |
| E211 | spawn argument `x` must be owned | `own x` (or `x.copy()`) |
| E212 | parameter `p` is not `mut`/`own` | delete the marker |
| E215 | `mut` argument must be a variable or field | bind it first: `tmp := e` |

### E3xx — effects

| Code | Message | Mechanical fix |
|------|---------|----------------|
| E301 | `f` needs `+e` (called from `g`) | add `+e` to `g`'s signature |
| E302 | `unsafe` block requires `+unsafe` on `g` | add `+unsafe` |
| E303 | extern `f` called outside `unsafe` | wrap: `unsafe { ... } reason "..."` |
| E304 | contract must be pure | — |
| E305 | unknown effect `+x` | closest effect |
| E306 | `unsafe` block needs `reason "..."` | append `reason "TODO"` |

### E4xx — types

| Code | Message | Mechanical fix |
|------|---------|----------------|
| E401 | expected type `A`, found `B` | conversion when one exists (`A(x)`, `Some(x)`, `x.copy()`) |
| E402 | `f` takes n arguments, got m | — |
| E403 | non-exhaustive match: missing `P` | add arm `P => ...` |
| E404 | `?` needs the function to return `?T` or `!E` | add `!Error` to the return type |
| E405 | cannot infer type of `x` | `Vec<T>.new()` / annotate via a typed constructor |
| E406 | `x` is not a function | — |
| E407 | `T` does not satisfy bound `B` (missing `m`) | — |
| E408 | numeric types differ: `A` and `B` | `A(x)` |
| E409 | `if` without `else` used as a value | add `else { ... }` |
| E410 | missing field(s) `f` in `T{}` | `f: ...` |
| E411 | `?` cannot convert error `E1` into `E2` | add variant `X(E1)` to `E2` |
| E412 | result of `f` is ignored | append `?` |
| E413 | `T` cannot be copied (resource) | — |
| E414 | operator `op` not defined for `T` | — |
| E415 | `break`/`continue` outside a loop | — |
| E416 | function `f` must return `T`, body has no value | — |
| E417 | condition must be `bool`, found `T` | `x != 0` / `x != None` |
| E418 | cannot assign to this expression | — |
| E419 | `x` is not indexable / has no fields | — |
| E420 | wrong number of type arguments for `T` | — |
| E421 | `?T` used where `T` is expected | `x?` or `x.or(...)` |
| E422 | `T` cannot be kept as state | — |

### E5xx — project

| Code | Message | Mechanical fix |
|------|---------|----------------|
| E501 | no `fn main` | add `fn main() { }` |
| E502 | `test`/contract outside a `.test.kl` file | move it to the test file |
| E503 | module `m` is a standard module name | rename the file |
| E504 | `extern` ABI must be `"c"` or `"c:lib"` | `"c"` |
| E505 | module `m` is defined twice (two files with the same stem) | rename one file |
| E506 | `T` cannot be passed to C / C cannot return `T` (§13.1) | change the type or add a C shim |

Runtime panics print `panic: <msg> at file:line:col` and exit with status 101.

---

## 13. Runtime model

The compiler emits C11; any optimizing C compiler produces the binary.

* **Scalars** map to `int64_t`, `double`, etc. Checked arithmetic uses
  `__builtin_*_overflow`.
* **Structs** are C structs; **enums** are tagged unions; options of non-recursive types are a
  tag plus payload.
* **Copy-on-write containers.** `Str`, `Vec`, `Map`, `Set` and recursive-field cells point to a
  heap block with an atomic reference count. `.copy()` increments it. A write first checks the
  count: if it is not 1, the block is cloned (this is why writes need `+alloc`).
* **Borrows** compile to pointers (`const T*` / `T*`); `own` to by-value passing.
* **Moves** copy the bits and zero the source; dropping a zeroed value is a no-op, so drops at
  scope exit need no flags.
* **Platforms:** Linux, macOS and Windows (mingw-w64 gcc or clang). Windows programs are static,
  take UTF-8 arguments and paths, and write `\n` line endings.
* **Threads** are pthreads; `Lock` is a pthread mutex with an owner check and a unique id for
  the lock-order graph, which is touched only by nested locking; a channel is one bounded ring
  buffer with a mutex, two condition variables and sender/receiver counts, shared by its `Tx`
  and `Chan` handles.
* Generic code is monomorphized. Runtime functions shared by every element type (Vec, Map,
  channel operations) receive a static per-type descriptor (size, alignment, drop, copy, eq,
  hash, show, cmp); there is no reflection.
* Panics inside standard-library functions report the location of the user's call.
* **stdout** is line-buffered on a terminal and block-buffered into pipes and files. It is
  flushed at exit, before a panic message, before every stderr write (`log`), before any
  operation that can block (reading stdin, network calls, `sleep`, waiting on a channel,
  `join`), and by `io.flush()`. A server's "listening" line or a prompt therefore always
  appears before the program waits.
* The common paths of `push`, element writes and string appends are inline; dropping an
  unshared block skips the atomic decrement.
* No GC, no hidden allocation outside `+alloc` code.

### 13.1 Calling C

```keel
extern "c" fn render(mut buf []u8, cap i64, name Str, value i64) i64   // from the program's own .c
extern "c:z" fn zlibVersion() Str                                      // links -lz
fn version() Str +unsafe +alloc {
  unsafe { zlibVersion() } reason "returns a static string"
}
```

* **Declaring.** `extern "c" fn` names a C function; `extern "c:lib"` also links `-llib`
  (letters, digits, `_ . + -`). Anything else is E504. Every call must sit in
  `unsafe { } reason "..."` (E303), which needs `+unsafe` (E302); `keel audit` lists them all.
* **C sources.** A project's `.c` files (anywhere under its source root), or the sibling `x.c`
  of a single file `x.kl`, are compiled with the program and linked in.
* **Types that cross** (anything else is E506):

  | Keel | C | notes |
  |---|---|---|
  | `i8` … `u64`, `f32`, `f64`, `bool` | `int8_t` … `uint64_t`, `float`, `double`, `bool` | by value |
  | `ptr` | `void *` | opaque; Keel never dereferences it |
  | `Str` parameter | `const char *` | a NUL-terminated copy, freed after the call (cut at an embedded NUL) |
  | `[]T` / `mut []T` (`T` a number) | `const T *` / `T *` | pointer to the elements; pass the length yourself. A `mut` buffer is made unique (copy-on-write) first, so C writes only memory this call owns |
  | `Str` result | `const char *` | copied; NULL becomes `""` |
  | `?Str` result | `const char *` | copied; NULL becomes `None` |
  | no result | `void` | |

* **Not supported in v0:** structs by value (use a `ptr` and C accessor functions in a `.c`
  file), callbacks into Keel, variadic functions (write a fixed-arity shim), `own`
  parameters, results other than those above.
* **Safety contract.** Keel guarantees what it passes (valid, correctly sized, NUL-terminated,
  unaliased when `mut`). Everything C does with it is on the `reason`: C must not keep a
  pointer to a `Str` or slice argument after returning, must not write past a buffer, and must
  give `ptr` values back only to functions that accept them.

---

## 14. Keyword and name tokenization report

See [`docs/tokenization.md`](docs/tokenization.md) (generated by `tools/tok/tok.mjs`). Summary:

* All 28 keywords are 1 token in both cl100k_base and o200k_base when preceded by a space or
  indentation (how they appear in code). `ensures` is 2 tokens at the very start of a line,
  so contracts are written `f ensures e` (the keyword is never line-initial).
* All prelude/stdlib names chosen for Keel are 1 token, except `ok_or` (2).
* **The sized numeric type names (`i64`, `f64`, `u8`, ...) are 2 tokens each** (`i`+`64`).
  They are kept because the reference syntax mandates them; see open question Q1.

---

## 15. Rust comparison

See [`docs/rust-comparison.md`](docs/rust-comparison.md): five programs written in both
languages, with token counts.

---

## 16. Open questions

Recorded in [`docs/phase-reports.md`](docs/phase-reports.md).

---

## 17. Appendix: standard library v0 API

Signatures are in `.kli` form. `T`, `K`, `V` are the container's type parameters.
Element-returning accessors (`get`, `first`, `pop`, ...) return owned values (a copy-on-write
`.copy()` of the element where needed); `v[i]`, `m[k]`, `s[i]` are places and do not copy.

### Prelude functions

```keel
fn print<T: Show>(x T) +io          // writes x and a newline to stdout (see io.flush)
fn log<T: Show>(x T) +io            // writes x and a newline to stderr
                                    // both take several values: print(a, b) separates by spaces
fn panic(msg Str) never             // aborts; `never` is the type of expressions that do not
                                    // return (not writable in user code)
fn input() Str +io                  // all of stdin (io.read_all())
```

### Str (byte string, UTF-8 by convention; all positions are byte offsets)

```keel
fn Str.len(self) i64
fn Str.is_empty(self) bool
fn Str.contains(self, sub Str) bool
fn Str.count(self, sub Str) i64                // non-overlapping occurrences
fn Str.starts_with(self, p Str) bool
fn Str.ends_with(self, p Str) bool
fn Str.find(self, sub Str) ?i64
fn Str.trim(self) Str                          // shares storage, no allocation
fn Str.split(self, sep Str) Vec<Str> +alloc   // pieces share storage
fn Str.lines(self) Vec<Str> +alloc            // splits on \n, strips \r
fn Str.alpha_words(self) Vec<Str>              // runs of ASCII letters, case preserved
fn Str.edit_distance(self, other Str) i64     // byte Levenshtein distance, unit costs
fn Str.words(self) Vec<Str>                    // splits on whitespace runs; no empty pieces
fn Str.upper(self) Str +alloc
fn Str.lower(self) Str +alloc
fn Str.replace(self, from Str, to Str) Str +alloc
fn Str.repeat(self, n i64) Str +alloc
fn Str.int(self) ?i64                          // decimal, optional leading '-'; ignores spaces around it
fn Str.float(self) ?f64
fn Str.bytes(self) Vec<u8> +alloc
fn Str.push(mut self, s Str) +alloc            // append
fn Str.split_once(self, sep Str) ?Vec<Str>     // [before, after] the first sep
fn Str.strip_prefix(self, p Str) ?Str          // the rest; None if it does not start with p
fn Str.strip_suffix(self, p Str) ?Str
fn Str.trim_start(self) Str
fn Str.trim_end(self) Str
fn Str.chars(self) Vec<Str>                    // UTF-8 characters, one Str each
// s[i] is a u8; s[a..b], s[a..], s[..b] are Str sharing storage; a + b concatenates (+alloc)
```

### Vec<T>

```keel
fn Vec<T>.new() Vec<T>
fn Vec<T>.fill(n i64, x T) Vec<T>           // n copies of x; also written [x; n]
fn Vec<T>.len(self) i64
fn Vec<T>.is_empty(self) bool
fn Vec<T>.get(self, i i64) ?T
fn Vec<T>.first(self) ?T
fn Vec<T>.last(self) ?T
fn Vec<T>.push(mut self, own x T) +alloc
fn Vec<T>.pop(mut self) ?T +alloc
fn Vec<T>.insert(mut self, i i64, own x T) +alloc
fn Vec<T>.remove(mut self, i i64) T +alloc
fn Vec<T>.clear(mut self) +alloc
fn Vec<T>.truncate(mut self, n i64) +alloc
fn Vec<T>.extend(mut self, own other Vec<T>) +alloc
fn Vec<T>.swap(mut self, i i64, j i64) +alloc
fn Vec<T>.reverse(mut self) +alloc
fn Vec<T>.sort_by(mut self, less fn(T, T) bool) +alloc
fn Vec<T>.contains(self, x T) bool          // T: Eq
fn Vec<T>.find(self, x T) ?i64              // T: Eq
fn Vec<T>.sort(mut self) +alloc             // T: Ord
fn Vec<T>.sorted(self) Vec<T>               // a sorted copy; T: Ord (also on []T)
fn Vec<T>.join(self, sep Str) Str +alloc     // T: Show
// On Vec<T> and []T. Function arguments are named pure functions (there are no closures).
fn Vec<T>.map<U>(self, f fn(T) U) Vec<U>
fn Vec<T>.filter(self, keep fn(T) bool) Vec<T>
fn Vec<T>.fold<U>(self, own start U, f fn(U, T) U) U
fn Vec<T>.any(self, f fn(T) bool) bool       // also all
fn Vec<T>.count(self, f fn(T) bool) i64
fn Vec<i64>.sum(self) i64                     // also Vec<f64>.sum
fn Vec<T>.min(self) ?T                        // also max; T: Ord
fn Vec<T>.unique(self) Vec<T>                 // first of each, in order; T: Hash
// A method you define with the same name as a standard one replaces it in your code.
// v[i] is a place; v[a..b] is a []T view. []T has len, [i], contains, find, copy (-> Vec<T>).
// []u8 and Vec<u8> also have: u16le u16be u32le u32be u64le u64be (self, off i64) and
// text(self) ?Str +alloc (validates UTF-8).
```

### Map<K, V> (K: Hash; iteration in insertion order) and Set<T>

```keel
fn Map<K, V>.new() Map<K, V>
fn Map<K, V>.len(self) i64
fn Map<K, V>.is_empty(self) bool
fn Map<K, V>.get(self, k K) ?V
fn Map<K, V>.contains(self, k K) bool
fn Map<K, V>.remove(mut self, k K) ?V +alloc
fn Map<K, V>.keys(self) Vec<K> +alloc
fn Map<K, V>.values(self) Vec<V> +alloc
fn Map<K, V>.clear(mut self) +alloc
// m[k] is a place (panics if k is missing); m[k] = v inserts or replaces;
// m[k] += x (any compound assignment) on a missing key starts from 0 (numbers) or "" (Str);
// for k, v in m { }
fn Set<T>.new() Set<T>
fn Set<T>.len(self) i64
fn Set<T>.is_empty(self) bool
fn Set<T>.insert(mut self, own x T) bool +alloc   // true if newly added
fn Set<T>.contains(self, x T) bool
fn Set<T>.remove(mut self, x T) bool +alloc
fn Set<T>.items(self) Vec<T> +alloc
// for x in s { }
```

### Heap<T> (T: Ord; a binary min-heap)

```keel
fn Heap<T>.new() Heap<T>
fn Heap<T>.len(self) i64
fn Heap<T>.is_empty(self) bool
fn Heap<T>.push(mut self, own x T)
fn Heap<T>.pop(mut self) ?T                 // the smallest item
fn Heap<T>.peek(self) ?T
```

### Option and result helpers

```keel
fn ?T.or(own self, own d T) T
fn ?T.unwrap(own self) T                 // panics on None
fn ?T.ok_or(own self, own e E) T !E
fn (T !E).or(own self, own d T) T
fn (T !E).unwrap(own self) T             // panics on Err, printing the error
fn (T !E).ok(own self) ?T
fn (T !E).err(own self) ?E
fn ?T.is_some(self) bool                 // also is_none; (T !E).is_ok / is_err
fn Error.msg(self) Str                   // the carried text, or "closed" / "timeout"
```

### Numbers

```keel
// integers: abs min max pow(n i64); floats: abs min max
// integers: wrap_add wrap_sub wrap_mul (x T) T: modular arithmetic (hashes, checksums, PRNGs);
//   the plain operators always panic on overflow
// u8: is_digit is_alpha is_space
// conversions: i8(x) ... u64(x) f32(x) f64(x) (checked, panic if out of range)
```

### Concurrency (prelude)

```keel
fn Lock<T>.new(own v T) Lock<T> +alloc
// view x in l { } / view mut x in l { } holds the lock (+io); l.copy() aliases
fn Tx<T>.new(cap i64) Tx<T> +alloc       // new channel; its first sender
fn Tx<T>.receiver(self) Chan<T>           // adds a receiver; tx.copy() adds a sender
fn Tx<T>.send(self, own v T) bool +io     // blocks while full; false once all receivers are gone
fn Tx<T>.close(own self)                  // drop this sender now; the last one closes the channel
fn Chan<T>.recv(self) ?T +io              // None once closed and drained; ch.copy() adds a receiver
fn Task<T>.join(own self) T +io
// spawn f(args) -> Task<R>
```

### Modules

```keel
// io
fn read_line() ?Str +io
fn read_all() Str +io
fn write(s Str) +io                         // no newline
fn flush() +io                              // stdout is line-buffered on a terminal, block-buffered
                                            // into pipes/files; flushed at exit, on panic, before stderr
// os
fn args() Vec<Str> +io                      // args()[0] is the program path
fn env(k Str) ?Str +io
fn exit(code i64) never +io
// fs
fn read(path Str) Str !Error +fs
fn write(path Str, data Str) !Error +fs
fn append(path Str, data Str) !Error +fs
fn read_bytes(path Str) Vec<u8> !Error +fs
fn write_bytes(path Str, data []u8) !Error +fs
fn exists(path Str) bool +fs
fn remove(path Str) !Error +fs
fn list(dir Str) Vec<Str> !Error +fs
// time
fn now() i64 +time                          // Unix time in milliseconds
fn mono() i64 +time                         // monotonic clock in nanoseconds
fn sleep(ms i64) +time
fn iso(ms i64) Str                          // "2024-03-05T14:30:00.000Z" (UTC, years 0-9999)
fn parse_iso(s Str) ?i64                    // date, or date-time with Z or +hh:mm; Unix ms
// fmt
fn fixed(x f64, digits i64) Str +alloc      // fixed-point: fixed(3.14159, 2) == "3.14"
fn pad(s Str, width i64) Str +alloc         // pads on the right with spaces
fn lpad(s Str, width i64) Str +alloc        // pads on the left
fn zpad(s Str, width i64) Str +alloc        // pads on the left with zeros
fn hex(n i64) Str +alloc
fn base64(s Str) Str                        // RFC 4648 with = padding, no line breaks
// math
pi := 3.141592653589793
struct Frequency { count int, value Str }
fn frequencies(values Vec<Str>) Vec<Frequency> // descending count, ties by ascending bytes
fn sqrt(x f64) f64   fn floor(x f64) f64   fn ceil(x f64) f64   fn round(x f64) f64
fn pow(x f64, y f64) f64   fn ln(x f64) f64   fn exp(x f64) f64
fn log2(x f64) f64   fn log10(x f64) f64
fn sin(x f64) f64   fn cos(x f64) f64   fn tan(x f64) f64
fn asin(x f64) f64   fn acos(x f64) f64   fn atan(x f64) f64   fn atan2(y f64, x f64) f64
// random (SplitMix64; not for secrets, see crypto.random)
fn seeded(seed i64) Rng                     // same seed, same sequence
fn new() Rng +time                          // seeded from the clock
fn Rng.int(mut self, lo i64, hi i64) i64    // lo..hi, hi excluded
fn Rng.float(mut self) f64                  // 0..1
fn Rng.bool(mut self) bool                  // also next(): u64
fn Rng.pick<T>(mut self, v []T) ?T
fn Rng.shuffle<T>(mut self, mut v []T)
// json
enum Json { Null, Bool(bool), Num(f64), Text(Str), Arr(Vec<Json>), Obj(Map<Str, Json>) }
fn parse(s Str) Json !Error +alloc
fn encode(j Json) Str +alloc
fn obj() Json
fn arr() Json
fn Json.get(self, key Str) ?Json            // object field
fn Json.at(self, i i64) ?Json               // array element
fn Json.len(self) i64                       // array/object size, else 0
fn Json.set(mut self, key Str, own v Json) +alloc
fn Json.push(mut self, own v Json) +alloc
fn Json.int(self) ?i64   fn Json.num(self) ?f64   fn Json.text(self) ?Str   fn Json.bool(self) ?bool
// tcp (Conn and Listener are resources: no copy; closed when dropped)
fn listen(port i64) Listener !Error +net
fn listen_local(port i64) Listener !Error +net       // 127.0.0.1 only
fn Listener.accept(mut self) Conn !Error +net
fn connect(host Str, port i64) Conn !Error +net
fn listen_backlog(port i64, backlog i64) Listener !Error +net
fn listen_local_backlog(port i64, backlog i64) Listener !Error +net
fn Conn.read(mut self, max i64) Str !Error +net     // "" at end of stream
fn Conn.write(mut self, data Str) !Error +net
fn Conn.set_timeout(mut self, read_ms i64, write_ms i64) !Error +net  // 0 disables
// http (HTTP/1.1 server with keep-alive and a bounded worker pool; see also docs/apps.md)
struct Req { method Str, path Str, query Map<Str, Str>, headers Map<Str, Str>, body Str, params Map<Str, Str> }
struct Header { name Str, value Str }
struct Resp { status i64, ctype Str, body Str, headers Vec<Header>, chunks Vec<Str>, chunked bool }
struct Options { port i64, local bool, workers i64, backlog i64, max_header i64,
                 max_body i64, read_timeout_ms i64, write_timeout_ms i64, idle_timeout_ms i64 }
fn options() Options                 // :8080, all interfaces, 4 workers, backlog 64,
                                     // 16 KiB head, 1 MiB body, 5 s read/write/idle timeouts
fn Options.with_port(own self, port i64) Options       // also with_local, with_workers,
fn Options.with_backlog(own self, n i64) Options       // with_max_header, with_max_body,
fn Options.with_read_timeout(own self, ms i64) Options // with_write_timeout, with_idle_timeout
fn serve<S>(port i64, own st S, h fn(Req, S) Resp +io +fs +net +db +time) !Error +io +fs +net +db +time
fn serve_local<S>(port i64, own st S, h fn(Req, S) Resp +io +fs +net +db +time) !Error +io +fs +net +db +time
fn serve_with<S>(opts Options, own st S, h fn(Req, S) Resp +io +fs +net +db +time) !Error +io +fs +net +db +time
fn serve_tls<S>(cert Str, key Str, port i64, own st S, h fn(Req, S) Resp +io +fs +net +db +time) !Error +io +fs +net +db +time
fn serve_tls_with<S>(opts Options, cert Str, key Str, own st S, h fn(Req, S) Resp +io +fs +net +db +time) !Error +io +fs +net +db +time
                                     // both TLS functions return Err(Other(...)): the runtime is plain TCP
fn text(status i64, body Str) Resp
fn json(status i64, body Str) Resp
fn empty(status i64) Resp
fn chunked(status i64, chunks Vec<Str>) Resp   // Transfer-Encoding: chunked
fn Resp.header(own self, name Str, value Str) Resp
fn Resp.cookie(own self, name Str, value Str) Resp
fn Resp.cookie_with(own self, name Str, value Str, attrs Str) Resp
fn redirect(location Str) Resp                  // 302
fn redirect_to(status i64, location Str) Resp
fn Req.header(self, name Str) ?Str             // case-insensitive
fn Req.param(self, name Str) ?Str               // router path parameter
fn Req.raw_body(self) Str
fn Req.cookies(self) Map<Str, Str>             // and Req.cookie(name), Req.form(), Req.form_value(name)
struct Router<S> { routes Vec<Route<S>>, state S }
fn router<S>(own st S) Router<S>
fn Router<S>.get(mut self, path Str, h fn(Req, S) Resp +io +fs +net +db +time)
                                     // also post, put, patch, delete, head, any, route(method, path, h)
fn Router<S>.handle(self, req Req) Resp +io +fs +net +db +time  // 404, or 405 with Allow
fn Router<S>.serve(own self, port i64) !Error +io +fs +net +db +time
fn Router<S>.serve_with(own self, opts Options) !Error +io +fs +net +db +time
fn get(url Str) Resp !Error +net
fn post(url Str, body Str) Resp !Error +net
// HTTP/1.1 keep-alive is the default; Connection: close closes; HTTP/1.0 needs Connection: keep-alive.
// Idle keep-alive connections close silently; a timed-out request gets 408, too-large headers 431,
// too-large bodies 413, and a full worker queue 503. Paths starting with ':' capture parameters,
// for example /users/:id. Request bodies using Transfer-Encoding: chunked are rejected with 400.
// Handler effects stay fn(Req, S) Resp +io +fs +net +db +time: the effect list is a ceiling, so a
// handler may use a subset; narrowing it would reject handlers that use the dropped effects.
// db (SQLite; Db is a resource)
enum Val { Null, Int(i64), Real(f64), Text(Str) }
fn open(path Str) Db !Error +db
fn Db.exec(mut self, sql Str, args []Val) i64 !Error +db      // rows changed
fn Db.query(mut self, sql Str, args []Val) Vec<Row> !Error +db
fn Db.one(mut self, sql Str, args []Val) Row !Error +db       // NotFound if no row
fn Db.last_id(self) i64 +db
fn Row.get(self, col Str) ?Val
fn Row.int(self, col Str) i64      // panics if the column is missing or not an integer
fn Row.real(self, col Str) f64
fn Row.text(self, col Str) Str
// ui (local HTTP JSON API helpers; see docs/apps.md)
fn port() i64 +io                           // KEEL_PORT, else 7070
fn url() Str +io                            // "http://127.0.0.1:<port>"
fn serve<S>(own st S, h fn(Req, S) Resp +io +fs +net +db +time) !Error +io +fs +net +db +time
                                            // http.serve_local(port(), st, h)
fn ok(j Json) Resp                          // 200 with j as JSON
fn error(status i64, msg Str) Resp          // {"error": msg}
fn body(req Req) Json !Error                // the request body parsed as JSON
// frontend (native GPU frontend powered by Rendrix; see docs/native-frontend.md)
// Objects are owned resources: dropping one releases it. `keel guide frontend` lists everything.
resource Window, Node, Shader, Canvas2d, Scene, Mesh, Material, Tray, Submenu, FileDialog,
         GpuDevice, GpuBuffer, GpuTexture, GpuShader, GpuPipeline, GpuBindGroup, GpuRead
struct Event { handler i64, kind Str, value Str, checked bool, key Str, code Str, ... }
enum Step { Quit, Draw, Event(Event) }
struct Poster                               // copyable; post(name, data) wakes the window
fn window(title Str, css Str, width i64, height i64) Window !Error +io
fn window_in(title Str, css Str, assets Str, width i64, height i64) Window !Error +io
fn Window.step(self) Step !Error +io
fn Window.show(self, own tree Node) !Error +io
fn Window.animate(self, selector Str, from Str, to Str, duration f64, easing Str) !Error +io
fn Window.pick(self, selector Str, x f64, y f64) Vec<Hit> !Error +io
fn Window.close(own self) !Error +io
fn liquid_glass() Shader                    // + holographic, spotlight, aurora, mesh_gradient,
                                            //   chromatic_ripple, neon_bloom, crt, preset, wgsl
fn gpu_device() GpuDevice !Error +io
fn GpuDevice.buffer(self, size i64, usage i64) GpuBuffer !Error +io

// net: HTTP(S), WebSockets, UDP        // crypto: hashes, HMAC, AES-GCM, PBKDF2, Ed25519
// compress: gzip, zlib, deflate, ZIP and TAR
// wasm: sandboxed WebAssembly modules   // system: processes, files, watching, IPC, logs,
//                                          updates, desktop registration, machine figures
// physics: rigid bodies, characters, contacts and rays (docs/physics.md)
// `keel guide <module>` lists each.
```
