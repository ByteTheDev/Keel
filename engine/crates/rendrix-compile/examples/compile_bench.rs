//! Native TypeScript compilation benchmark (mirrors `packages/cli/bench/transpile.bench.mjs`).
//! Run with: `cargo run --release -p rendrix-compile --example compile_bench --manifest-path engine/Cargo.toml`

use rendrix_compile::{build_project, compile_source, BuildOptions};
use std::fs;
use std::time::Instant;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn time_it(label: &str, iters: usize, mut f: impl FnMut()) {
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let min = samples.iter().copied().fold(f64::INFINITY, f64::min);
    println!(
        "{label}: median {:.3} ms over {iters} (min {:.3} ms)",
        median(samples),
        min
    );
}

fn main() {
    let single_ts = "import { add } from './util';\nexport interface Shape { n: number }\nexport const out: number = add(1, 2);\n";
    time_it("oxc compile_source/single TS file", 200, || {
        let _ = compile_source("single.ts", single_ts, "rendrix").unwrap();
    });

    let dir = std::env::temp_dir().join(format!("rendrix-oxc-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("rendrix.json"),
        r#"{"name":"bench","window":{"width":300,"height":200}}"#,
    )
    .unwrap();
    fs::write(
        dir.join("index.html"),
        r#"<html><body><script type="module" src="src/main.ts"></script></body></html>"#,
    )
    .unwrap();
    let mut imports = String::new();
    let mut sum_expr = Vec::new();
    for i in 0..199 {
        fs::write(
            dir.join(format!("src/leaf{i}.ts")),
            format!("export const v{i}: number = {i};\n"),
        )
        .unwrap();
        imports.push_str(&format!("import {{ v{i} }} from './leaf{i}';\n"));
        sum_expr.push(format!("v{i}"));
    }
    fs::write(
        dir.join("src/main.ts"),
        format!("{imports}export const out: number = {};\n", sum_expr.join(" + ")),
    )
    .unwrap();

    // Cold build (no cache)
    let no_cache = BuildOptions {
        use_cache: false,
        ..BuildOptions::default()
    };
    time_it("oxc build_project/200-module project (no cache)", 10, || {
        let _ = build_project(&dir, &no_cache).unwrap();
    });

    // Warm build (persistent disk cache populated on first run)
    let with_cache = BuildOptions {
        use_cache: true,
        ..BuildOptions::default()
    };
    let _ = build_project(&dir, &with_cache).unwrap();
    time_it("oxc build_project/200-module project (warm disk cache)", 10, || {
        let _ = build_project(&dir, &with_cache).unwrap();
    });

    let _ = fs::remove_dir_all(&dir);
}
