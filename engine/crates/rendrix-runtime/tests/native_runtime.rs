//! Integration tests for Rendrix V1.1 native compilation, CommonJS/ESM interop,
//! Node.js built-in shims, and modular headless script execution (zero GPU/window/Node.js).

use rendrix_runtime::bundle::AppBundle;
use rendrix_runtime::script_runner::{ScriptRunOptions, ScriptRunner};
use std::fs;
use std::path::Path;

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rendrix-native-rt-{tag}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn runs_standalone_typescript_with_cjs_esm_and_node_builtins_without_gpu() {
    let dir = scratch_dir("ts-script");
    fs::create_dir_all(dir.join("node_modules/cjs-math")).unwrap();
    fs::create_dir_all(dir.join("node_modules/dual-lib/esm")).unwrap();
    fs::create_dir_all(dir.join("node_modules/dual-lib/cjs")).unwrap();

    // CommonJS package that requires another module & Node built-in
    fs::write(
        dir.join("node_modules/cjs-math/package.json"),
        r#"{"name":"cjs-math","main":"index.js"}"#,
    )
    .unwrap();
    fs::write(
        dir.join("node_modules/cjs-math/index.js"),
        r#"
const path = require('node:path');
function add(a, b) { return a + b; }
exports.add = add;
exports.joinDemo = function(a, b) { return path.join(a, b); };
"#,
    )
    .unwrap();

    // Dual ESM/CJS package with conditional exports + wildcard subpath
    fs::write(
        dir.join("node_modules/dual-lib/package.json"),
        r#"{
            "name": "dual-lib",
            "exports": {
                ".": { "import": "./esm/index.js", "require": "./cjs/index.cjs" },
                "./ops/*": "./esm/*.js"
            }
        }"#,
    )
    .unwrap();
    fs::write(
        dir.join("node_modules/dual-lib/esm/index.js"),
        "export const kind = 'esm-entry';\n",
    )
    .unwrap();
    fs::write(
        dir.join("node_modules/dual-lib/esm/mul.js"),
        "export const mul = (a, b) => a * b;\n",
    )
    .unwrap();

    let script = dir.join("app.ts");
    fs::write(
        &script,
        r#"
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { add, joinDemo } from 'cjs-math';
import { kind } from 'dual-lib';
import { mul } from 'dual-lib/ops/mul';

interface Payload { x: number; y: number }
const p: Payload = { x: 6, y: 7 };

assert.strictEqual(add(p.x, p.y), 13);
assert.strictEqual(mul(p.x, p.y), 42);
assert.strictEqual(kind, 'esm-entry');
assert.strictEqual(joinDemo('/foo', 'bar/baz.ts'), '/foo/bar/baz.ts');

const digest = crypto.createHash('sha256').update('rendrix').digest('hex');
assert.strictEqual(digest.length, 64);

await new Promise<void>(resolve => setTimeout(resolve, 10));
process.exit(0);
"#,
    )
    .unwrap();

    let report = ScriptRunner::run_file(&script, &ScriptRunOptions::default())
        .expect("standalone TS script runs cleanly");
    assert_eq!(report.exit_code, 0, "errors: {:?}", report.errors);
    assert!(report.errors.is_empty(), "unexpected errors: {:?}", report.errors);
    assert!(report.skipped_subsystems.contains(&"gpu_wgpu"));
    assert!(report.skipped_subsystems.contains(&"font_database"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn eval_snippet_supports_typescript_and_exit_code() {
    let report = ScriptRunner::eval_snippet(
        "const nums: number[] = [1, 2, 3, 4]; const sum = nums.reduce((a, b) => a + b, 0); if (sum !== 10) process.exit(2); process.exit(0);",
        true,
        &ScriptRunOptions::default(),
    )
    .expect("eval TS snippet");
    assert_eq!(report.exit_code, 0);
    assert!(report.errors.is_empty());
}

#[test]
fn native_compiler_builds_real_example_app_counter_without_node() {
    let example_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("examples")
        .join("app-counter");
    if !example_dir.is_dir() {
        return;
    }
    let opts = rendrix_compile::BuildOptions {
        use_cache: false,
        ..rendrix_compile::BuildOptions::default()
    };
    let (bundle, report) =
        AppBundle::from_directory_native(&example_dir, &opts).expect("native build of app-counter");
    assert_eq!(bundle.name, "counter");
    assert!(bundle.modules.contains_key("src/main.js"));
    assert!(bundle.source_maps.contains_key("src/main.js"));
    assert!(report.compiled_files >= 1);
}
