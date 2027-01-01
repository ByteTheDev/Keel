//! `keel check` must handle 10,000 lines in under a second (Phase C requirement). The program
//! is generated: structs, enums, generic functions, loops, matches, strings, results, views
//! and concurrency, so every pass does real work.
use keel::diag::Diags;
use keel::driver::{check, Input};

/// About `n` lines of varied, valid Keel.
pub fn program(n: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.lines().count() < n {
        s.push_str(&format!(
            r#"struct P{i} {{ x i64, y i64, name Str }}
enum S{i} {{ A, B(i64), C(Str, i64) }}

// Sums the coordinates of every point with a name.
fn sum{i}(ps Vec<P{i}>, k i64) i64 {{
  t := 0
  for p in ps {{
    if !p.name.is_empty() && p.x > k {{ t += p.x * 2 + p.y }}
  }}
  t
}}

fn kind{i}(s S{i}) Str +alloc {{
  match s {{
    A => "a"
    B(n) if n > 10 => "big {{n}}"
    B(n) => "b{{n}}"
    C(t, n) => "{{t}}:{{n}}"
  }}
}}

fn parse{i}(src Str) i64 !Error +alloc {{
  parts := src.split(",")
  total := 0
  for p in parts {{
    v := p.trim().int().ok_or(Invalid("not a number: {{p}}"))?
    total += v
  }}
  total
}}

fn grow{i}(mut v Vec<i64>, n i64) +alloc {{
  i := 0
  while i < n {{
    v.push(i * i)
    i += 1
  }}
  view mut s in v[0..1] {{ s[0] = 7 }}
}}

fn top{i}<T: Ord>(v Vec<T>) ?T {{
  best := v.first()?
  for x in v {{
    if x > best {{ best = x.copy() }}
  }}
  best
}}

fn run{i}() i64 +io +alloc {{
  ps := [P{i}{{x: 1, y: 2, name: "a"}}, P{i}{{x: 3, y: 4, name: ""}}]
  v := Vec<i64>.new()
  grow{i}(mut v, 5)
  m := Map<Str, i64>.new()
  m["k"] = sum{i}(ps, 0)
  c := Lock.new(0)
  t := spawn sum{i}(ps.copy(), 1)
  view mut x in c {{ x += t.join() }}
  print(kind{i}(B(12)))
  r := parse{i}("1, 2, 3").or(0)
  r + top{i}(v).or(0) + m["k"]
}}

"#
        ));
        i += 1;
    }
    s.push_str("fn main() {\n  print(run0())\n}\n");
    s
}

#[test]
fn check_10k_lines_under_a_second() {
    let src = program(10_000);
    let lines = src.lines().count();
    assert!(lines >= 10_000);
    // KEEL_PERF_OUT=path writes the program out, to time the CLI on it
    if let Ok(p) = std::env::var("KEEL_PERF_OUT") {
        std::fs::write(p, &src).unwrap();
    }
    let start = std::time::Instant::now();
    let mut d = Diags::default();
    let c = check(&[Input::new("big.kl", &src, "main", false)], &mut d);
    let t = start.elapsed();
    let errs: Vec<String> = d.sorted().iter().take(5).map(|x| x.render(&c.program.sm)).collect();
    assert!(!d.has_errors(), "{}", errs.join("\n"));
    // the budget holds even for the unoptimized test build (release is ~4x faster)
    let budget = 1.0;
    eprintln!("checked {} lines in {:.3}s", lines, t.as_secs_f64());
    assert!(t.as_secs_f64() < budget, "checking {} lines took {:.3}s", lines, t.as_secs_f64());
}

/// Structural checks run on every CI host, independent of CPU speed and load.
fn generated(src: &str) -> String {
    let mut d = Diags::default();
    let c = check(&[Input::new("perf.kl", src, "main", false)], &mut d);
    assert!(!d.has_errors(), "{:?}", d.sorted().iter().map(|e| e.render(&c.program.sm)).collect::<Vec<_>>());
    keel::driver::emit_c(&c, false).0
}

#[test]
fn scalar_loop_checks_uniqueness_once() {
    let c = generated("xs := [1, 2, 3]\nfor i in xs.len { xs[i] += xs[i] + i }\nprint(xs)\n");
    assert_eq!(c.matches("k_vec_unique(").count(), 1, "{c}");
    assert!(c.find("k_vec_unique(").unwrap() < c.find("for (int64_t").unwrap());
    assert!(!c.contains("k_vec_at_mut(") && !c.contains("k_vec_at("), "{c}");
    assert!(c.contains("k_add_i64("), "arithmetic must still be checked");
}

#[test]
fn unsafe_to_hoist_keeps_checks() {
    for body in ["xs.truncate(1)\nxs[i] += 1", "backup := xs\nxs[i] += 1"] {
        let c = generated(&format!("xs := [1, 2, 3]\nfor i in xs.len {{\n{body}\n}}\n"));
        assert!(c.contains("k_vec_at_mut("), "{c}");
    }
}

#[test]
fn recursive_leaf_has_one_static_box() {
    let c = generated("enum Tree { Leaf, Node(Tree, Tree) }\nprint(Node(Leaf, Leaf))\n");
    assert_eq!(c.matches("static const struct { KBox header;").count(), 1, "{c}");
}

#[test]
fn small_program_parses_only_required_standard_modules() {
    let mut d = Diags::default();
    let c = check(&[Input::new("hello.kl", "print(42)\n", "main", false)], &mut d);
    assert!(!d.has_errors());
    let modules: Vec<_> = c.program.sm.files.iter().filter(|f| f.is_std).map(|f| f.module.as_str()).collect();
    assert_eq!(modules, ["prelude", "io", "math"]);
}

#[test]
fn read_only_string_parameter_resolves_storage_once() {
    let c = generated("fn same(s Str, i int) bool { s[i] == s[i+1] }\nprint(same(\"aa\", 0))\n");
    assert_eq!(c.matches("k_str_bytes(").count(), 1, "{c}");
    assert_eq!(c.matches("k_str_at(").count(), 2, "keep both bounds checks");
    let c = generated("fn change(mut s Str) +io { print(s[0])\ns.push(\"longer text\")\nprint(s[1]) }\ns := \"a\"\nchange(mut s)\n");
    assert_eq!(c.matches("k_str_bytes(").count(), 2, "a mutation can change storage");
}

#[test]
fn computed_store_keeps_bounds_and_overflow_checks() {
    let c = generated("xs := [1, 2, 3]\nfor i in xs.len { xs[i + 1] += 1 }\n");
    assert!(c.contains("k_slice_at(") && c.contains("k_add_i64("), "{c}");
    assert!(c.find("k_vec_unique(").unwrap() < c.find("for (int64_t").unwrap());
    assert!(!c.contains("k_vec_at_mut("), "{c}");
}

#[test]
fn appending_an_integer_formats_into_the_destination() {
    let c = generated("out := \"\"\nfor i in 20 { out += \"{i}\" }\nprint(out)\n");
    assert!(c.contains("k_show_i64(") && !c.contains("rt_Str_push("), "{c}");
}
