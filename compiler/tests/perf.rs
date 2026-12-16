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
