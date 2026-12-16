//! Ownership-checker diagnostics (E2xx) on small programs.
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

fn expect(src: &str, code: &str) -> Vec<String> {
    let ds = diags(src);
    assert!(ds.iter().any(|d| d.starts_with(code)), "expected {} for:\n{}\ngot:\n{}", code, src, ds.join("\n"));
    ds
}

fn clean(src: &str) {
    let ds = diags(src);
    assert!(ds.is_empty(), "expected no errors for:\n{}\ngot:\n{}", src, ds.join("\n"));
}

const USER: &str = "struct User { name Str, age i64 }\nfn take(own u User) {}\nfn look(u User) i64 { u.age }\nfn bump(mut u User) { u.age += 1 }\n";

fn with_user(body: &str) -> String {
    format!("{}fn main() {{\n{}}}\n", USER, body)
}

#[test]
fn use_after_move() {
    let ds = expect(&with_user("  u := User{name: \"a\", age: 1}\n  take(own u)\n  look(u)\n"), "E204");
    assert!(ds[0].contains("moved 'u' used again") && ds[0].contains("fix: u.copy()"), "{:?}", ds);
    // plain assignment copies when the value is used again
    clean(&with_user("  u := User{name: \"a\", age: 1}\n  w := u\n  look(u)\n  look(w)\n"));
    // reassignment revives
    clean(&with_user("  u := User{name: \"a\", age: 1}\n  take(own u)\n  u = User{name: \"b\", age: 2}\n  look(u)\n"));
    // Copy types never move
    clean("fn main() {\n  x := 1\n  y := x\n  z := x + y\n}\n");
    // .copy() keeps the original
    clean(&with_user("  u := User{name: \"a\", age: 1}\n  take(u.copy())\n  look(u)\n"));
}

#[test]
fn move_in_branch_and_loop() {
    // moved in one branch -> maybe moved after
    expect(&with_user("  u := User{name: \"a\", age: 1}\n  if u.age > 0 {\n    take(own u)\n  }\n  look(u)\n"), "E204");
    // moved in a loop
    expect(&with_user("  u := User{name: \"a\", age: 1}\n  for i in 0..3 {\n    take(own u)\n  }\n"), "E204");
    // moved then reassigned inside the loop is fine
    clean(&with_user("  u := User{name: \"a\", age: 1}\n  for i in 0..3 {\n    take(own u)\n    u = User{name: \"b\", age: i}\n  }\n  look(u)\n"));
    // moved in both branches, both return: fine
    clean(&with_user("  u := User{name: \"a\", age: 1}\n  if u.age > 0 {\n    take(own u)\n    return\n  }\n  look(u)\n"));
}

#[test]
fn move_borrowed() {
    clean(&format!("{}fn f(u User) User {{ u }}\nfn main() {{}}\n", USER));
    expect(&format!("{}fn f(u User) {{ take(own u) }}\nfn main() {{}}\n", USER), "E201");
    clean(&format!("{}fn f(own u User) User {{ u }}\nfn main() {{}}\n", USER));
    clean(&format!("{}fn f(u User) User {{ u.copy() }}\nfn main() {{}}\n", USER));
}

#[test]
fn mutate_read_only() {
    let ds = expect(&format!("{}fn f(u User) {{ u.age = 3 }}\nfn main() {{}}\n", USER), "E202");
    assert!(ds[0].contains("fix: mut u"), "{:?}", ds);
    expect(&format!("{}fn f(u User) {{ bump(mut u) }}\nfn main() {{}}\n", USER), "E202");
    expect("fn f(v Vec<i64>) { v.push(1) }\nfn main() {}\n", "E202");
    expect("struct C { n i64 }\nfn C.get(self) i64 {\n  self.n += 1\n  self.n\n}\nfn main() {}\n", "E202");
    clean("struct C { n i64 }\nfn C.next(mut self) i64 {\n  self.n += 1\n  self.n\n}\nfn main() {\n  c := C{n: 0}\n  c.next()\n}\n");
    expect("fn main() {\n  for x in [1, 2] {\n    x = 3\n  }\n}\n", "E202");
}

#[test]
fn missing_mut_marker() {
    let ds = expect(&with_user("  u := User{name: \"a\", age: 1}\n  bump(u)\n"), "E203");
    assert!(ds[0].contains("fix: mut u"), "{:?}", ds);
    clean(&with_user("  u := User{name: \"a\", age: 1}\n  bump(mut u)\n"));
}

#[test]
fn implicit_copy() {
    // plain data copies wherever a move is impossible
    clean(&format!("{}fn f(u User) Str {{\n  n := u.name\n  n\n}}\nfn main() {{}}\n", USER));
    clean("fn main() {\n  v := [\"a\"]\n  for s in v {\n    w := s\n  }\n}\n");
    // handles and type parameters do not
    expect("fn main() {\n  v := [Tx<i64>.new(1)]\n  for s in v {\n    w := s\n  }\n}\n", "E205");
    expect("struct H { l Lock<i64> }\nfn f(h H) H { h }\nfn main() {}\n", "E201");
    expect("fn f<T>(x T) T { x }\nfn main() {}\n", "E201");
    clean("fn main() {\n  v := [\"a\"]\n  for s in v {\n    w := s.copy()\n  }\n}\n");
}

#[test]
fn missing_own_marker() {
    let ds = expect("fn shut(own t Tx<i64>) {}\nfn main() {\n  t := Tx<i64>.new(1)\n  shut(t)\n}\n", "E206");
    assert!(ds[0].contains("fix: own t"), "{:?}", ds);
    clean(&with_user("  u := User{name: \"a\", age: 1}\n  take(u)\n  look(u)\n"));
    clean("fn main() {\n  v := Vec<Str>.new()\n  s := \"x\"\n  v.push(s)\n  v.push(s)\n}\n");
    // temporaries need no marker
    clean("fn main() {\n  v := Vec<Str>.new()\n  v.push(\"x\")\n}\n");
}

#[test]
fn exclusivity() {
    expect("fn add(mut a Vec<Str>, b Vec<Str>) {}\nfn main() {\n  v := [\"a\"]\n  add(mut v, v)\n}\n", "E207");
    expect("fn main() {\n  v := [\"a\"]\n  v.push(own v[0])\n}\n", "E207");
    clean("fn main() {\n  v := [\"a\"]\n  v.push(v[0])\n}\n");
    // Copy arguments never conflict
    clean("fn main() {\n  v := [1]\n  v.push(v[0])\n}\n");
    // disjoint fields are fine
    clean("struct P { a Vec<i64>, b Vec<i64> }\nfn add(mut a Vec<i64>, b Vec<i64>) {}\nfn main() {\n  p := P{a: [], b: []}\n  add(mut p.a, p.b)\n}\n");
}

#[test]
fn modify_while_viewed() {
    expect("fn main() {\n  v := [1, 2]\n  view s in v {\n    v.push(3)\n  }\n}\n", "E208");
    expect("fn main() {\n  v := [1, 2]\n  view mut s in v {\n    x := v.len()\n  }\n}\n", "E208");
    clean("fn main() {\n  v := [1, 2]\n  view mut s in v {\n    s[0] = 5\n  }\n  v.push(3)\n}\n");
    expect("fn main() {\n  v := [1, 2]\n  for x in v {\n    v.push(x)\n  }\n}\n", "E208");
}

#[test]
fn view_cannot_escape() {
    expect("fn main() {\n  v := [\"a\"]\n  view s in v {\n    t := s\n  }\n}\n", "E209");
    expect(&with_user("  u := User{name: \"a\", age: 1}\n  view x in u {\n    take(own x)\n  }\n"), "E205");
}

#[test]
fn field_move() {
    let ds = expect("struct P { t Tx<i64> }\nfn main() {\n  p := P{t: Tx<i64>.new(1)}\n  n := p.t\n}\n", "E210");
    assert!(ds[0].contains("fix: p.t.copy()"), "{:?}", ds);
    expect("fn main() {\n  v := [Lock.new(1)]\n  s := v[0]\n}\n", "E210");
    clean("fn main() {\n  v := [\"a\"]\n  s := v[0]\n  v.push(s)\n}\n");
    clean("fn main() {\n  v := [\"a\"]\n  s := v[0].copy()\n  n := v[0].len()\n}\n");
}

#[test]
fn spawn_args() {
    expect("fn work(own v Tx<i64>) {}\nfn main() {\n  v := Tx<i64>.new(1)\n  t := spawn work(v)\n  t.join()\n}\n", "E211");
    clean("fn work(own v Vec<i64>) {}\nfn main() {\n  v := [1]\n  t := spawn work(v)\n  t.join()\n  print(v)\n}\n");
    expect("fn work(mut v Vec<i64>) {}\nfn main() {\n  v := [1]\n  t := spawn work(mut v)\n  t.join()\n}\n", "E211");
    clean("fn work(own v Vec<i64>) {}\nfn main() {\n  v := [1]\n  t := spawn work(own v)\n  t.join()\n}\n");
    clean("fn work(n i64) {}\nfn main() {\n  t := spawn work(3)\n  t.join()\n}\n");
}

#[test]
fn wrong_marker() {
    expect(&with_user("  u := User{name: \"a\", age: 1}\n  look(mut u)\n"), "E212");
    expect(&with_user("  u := User{name: \"a\", age: 1}\n  look(own u)\n"), "E212");
    expect(&with_user("  u := User{name: \"a\", age: 1}\n  bump(own u)\n"), "E212");
    expect(&with_user("  u := User{name: \"a\", age: 1}\n  take(mut u)\n"), "E212");
}

#[test]
fn mut_arg_not_place() {
    let ds = expect(&with_user("  bump(mut User{name: \"a\", age: 1})\n"), "E215");
    assert!(ds[0].contains("fix: tmp :="), "{:?}", ds);
}

#[test]
fn match_modes() {
    let e = "enum T { Leaf, Node(Str) }\nfn take(own s Str) {}\n";
    // match on a borrowed value binds read-only payloads
    expect(&format!("{}fn f(t T) {{\n  match t {{\n    Node(s) => take(own s)\n    Leaf => {{}}\n  }}\n}}\nfn main() {{}}\n", e), "E205");
    // match own moves the scrutinee and owns the payloads
    clean(&format!("{}fn f(own t T) {{\n  match own t {{\n    Node(s) => take(own s)\n    Leaf => {{}}\n  }}\n}}\nfn main() {{}}\n", e));
    expect(&format!("{}fn f(own t T) {{\n  match own t {{\n    Node(s) => take(own s)\n    Leaf => {{}}\n  }}\n  g(t)\n}}\nfn g(t T) {{}}\nfn main() {{}}\n", e), "E204");
    // match mut allows payload mutation
    clean(&format!("{}fn f(mut t T) +alloc {{\n  match mut t {{\n    Node(s) => s.push(\"!\")\n    Leaf => {{}}\n  }}\n}}\nfn main() {{}}\n", e));
    expect(&format!("{}fn f(mut t T) +alloc {{\n  match t {{\n    Node(s) => s.push(\"!\")\n    Leaf => {{}}\n  }}\n}}\nfn main() {{}}\n", e), "E202");
}
