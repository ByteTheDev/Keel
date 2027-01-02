//! Type-checker diagnostics on small programs.
use keel::diag::Diags;
use keel::driver::{load, Input};

fn diags(src: &str) -> Vec<String> {
    let mut d = Diags::default();
    let p = load(&[Input::new("t.kl", src, "main", false)], &mut d);
    let info = keel::typeck::check(&p, &mut d);
    keel::effects::check(&p, &info, &mut d);
    keel::ownck::check(&p, &info, &mut d);
    d.sorted().iter().map(|x| x.render(&p.sm)).collect()
}

fn expect(src: &str, code: &str) {
    let ds = diags(src);
    assert!(ds.iter().any(|d| d.starts_with(code)), "expected {} for:\n{}\ngot:\n{}", code, src, ds.join("\n"));
}

fn clean(src: &str) {
    let ds = diags(src);
    assert!(ds.is_empty(), "expected no errors for:\n{}\ngot:\n{}", src, ds.join("\n"));
}

#[test]
fn numeric_mismatch() {
    expect("fn main() {\n  x := 1\n  y := 2.5\n  z := x + y\n}\n", "E408");
    expect("fn f(a i64, b i32) i64 { a + b }\nfn main() {}\n", "E408");
}

#[test]
fn missing_value() {
    expect("fn f() i64 {\n}\nfn main() {}\n", "E416");
}

#[test]
fn option_where_value_expected() {
    expect("fn f(x ?i64) i64 { x }\nfn main() {}\n", "E421");
}

#[test]
fn non_exhaustive() {
    let ds = diags("enum S { A, B(i64) }\nfn f(s S) i64 {\n  match s {\n    A => 1\n  }\n}\nfn main() {}\n");
    assert!(ds.iter().any(|d| d.starts_with("E403") && d.contains("B(_)")), "{:?}", ds);
    clean("enum S { A, B(i64) }\nfn f(s S) i64 {\n  match s {\n    A => 1\n    B(n) => n\n  }\n}\nfn main() {}\n");
    expect("fn f(x ?i64) i64 {\n  match x {\n    Some(1) => 1\n    None => 0\n  }\n}\nfn main() {}\n", "E403");
}

#[test]
fn cannot_infer() {
    expect("fn main() {\n  v := Vec.new()\n}\n", "E405");
}

#[test]
fn try_needs_result() {
    expect("fn f() !Error {\n  x := \"1\".int()?\n}\nfn main() {}\n", "E404");
    expect("fn f() i64 {\n  x := fs.read(\"a\")?\n  1\n}\nfn main() {}\n", "E404");
}

#[test]
fn ignored_result() {
    expect("fn main() {\n  fs.read(\"x\")\n}\n", "E412");
}

#[test]
fn condition_bool() {
    expect("fn f(x i64) bool { if x { true } else { false } }\nfn main() {}\n", "E417");
}

#[test]
fn if_without_else() {
    expect("fn f(x i64) i64 { if x > 0 { 1 } }\nfn main() {}\n", "E409");
}

#[test]
fn missing_field() {
    expect("struct P { x i64, y i64 }\nfn f() P { P{x: 1} }\nfn main() {}\n", "E410");
}

#[test]
fn unknown_method() {
    let ds = diags("fn f(s Str) i64 { s.length() }\nfn main() {}\n");
    assert!(ds.iter().any(|d| d.starts_with("E105") && d.ends_with("fix: len")), "{:?}", ds);
}

#[test]
fn literal_range() {
    expect("fn main() {\n  z := u8(300)\n}\n", "E401");
}

#[test]
fn generic_needs_bound() {
    expect("fn f<T>(x T) bool { x == x }\nfn main() {}\n", "E414");
    clean("fn f<T: Eq>(x T) bool { x == x }\nfn main() {}\n");
}

#[test]
fn bound_not_satisfied() {
    expect("fn f<T: Hash>(x T) {}\nfn main() {\n  f(1.5)\n}\n", "E407");
}

#[test]
fn no_fields() {
    expect("fn f(x i64) i64 { x.foo }\nfn main() {}\n", "E419");
}

#[test]
fn wrong_arg_count() {
    expect("fn f(x i64) i64 { x }\nfn main() {\n  y := f(1, 2)\n}\n", "E402");
}

#[test]
fn question_lifting() {
    clean("enum AppErr { Io(Error), Bad }\nfn f() Str !AppErr +fs { fs.read(\"x\")? }\nfn main() {}\n");
    expect("enum AppErr { Bad }\nfn f() Str !AppErr +fs { fs.read(\"x\")? }\nfn main() {}\n", "E411");
}

#[test]
fn coercions() {
    clean("fn f(x i64) ?i64 { if x > 0 { x } else { None } }\nfn g() i64 !Error { 5 }\nfn main() {}\n");
    clean("fn h(v []i64) i64 { v.len() }\nfn main() {\n  v := [1, 2]\n  n := h(v)\n  m := h([3])\n}\n");
}

#[test]
fn ambiguous_variant() {
    expect("enum A { X }\nenum B { X }\nfn main() {\n  v := X\n}\n", "E111");
}

#[test]
fn private_names() {
    expect("fn main() {\n  e := _ioerr(2, \"x\")\n}\n", "E109");
}

#[test]
fn state_text_needs_plain_data() {
    clean("struct S { a Vec<i64>, b ?Str }\nfn main() {\n  s := S{a: [], b: None}\n  t := s.restored(s.to_state())\n}\n");
    clean("struct S { a i64 }\nfn S.to_state(self) i64 { self.a }\nfn main() { x := S{a: 1}.to_state() + 1 }\n");
    expect("fn f() {}\nfn main() {\n  v := [f]\n  s := v.to_state()\n}\n", "E422");
    expect("fn f<T>(x T) Str { x.to_state() }\nfn main() {}\n", "E422");
    expect("fn main() {\n  x := 1.restored(2)\n}\n", "E401");
}

#[test]
fn effects() {
    let ds = diags("fn f() { print(1) }\nfn main() { f() }\n");
    assert!(ds.iter().any(|d| d.starts_with("E301") && d.ends_with("fix:  +io")), "{:?}", ds);
    // allocation is implicit
    clean("fn f(n i64) Str { \"n={n}\" }\nfn main() {}\n");
    clean("fn f(mut v Vec<i64>) { v[0] = 1 }\nfn main() {}\n");
    clean("fn f(mut v Vec<i64>) +alloc { v[0] = 1 }\nfn main() {}\n");
    expect("extern \"c\" fn labs(x i64) i64\nfn f() i64 { unsafe { labs(1) } reason \"ok\" }\nfn main() {}\n", "E302");
    expect("extern \"c\" fn labs(x i64) i64\nfn main() {\n  x := labs(1)\n}\n", "E303");
    clean("fn f() i64 { 5 }\nfn g(x i64) i64 { f() + x }\nfn main() {}\n");
    expect("fn h(cb fn(i64) +io) { cb(1) }\nfn main() {}\n", "E301");
    expect("fn h(cb fn(i64)) {}\nfn k(x i64) +io {}\nfn j() { h(k) }\nfn main() {}\n", "E301");
    clean("fn h(cb fn(i64) +io) +io { cb(1) }\nfn k(x i64) +io {}\nfn main() { h(k) }\n");
}

#[test]
fn unit_type_and_channel_ends() {
    clean("fn g() +io { print(\"x\") }\nfn main() {\n  ts := Vec<Task<()>>.new()\n  ts.push(spawn g())\n  for t in own ts { t.join() }\n}\n");
    clean("fn h() () {}\nfn main() { h() }\n");
    expect("fn main() {\n  tx := Tx<i64>.new(1)\n  ch := tx.receiver()\n  ch.send(1)\n}\n", "E105");
    expect("fn main() {\n  tx := Tx<i64>.new(1)\n  tx.recv()\n}\n", "E105");
    expect("fn main() {\n  tx := Tx<i64>.new(1)\n  a := tx\n  tx.send(1)\n}\n", "E204");
    let ds = diags("fn main() {\n  tx := Tx<i64>.new(1)\n  ch := tx.receiver()\n  ch.send(1)\n}\n");
    assert!(ds[0].contains("send on the Tx"), "{}", ds[0]);
    let ds = diags("fn main() {\n  ch := Chan<i64>.new(1)\n}\n");
    assert!(ds[0].contains("Tx<T>.new(cap)"), "{}", ds[0]);
}
