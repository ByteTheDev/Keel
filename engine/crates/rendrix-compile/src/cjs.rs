//! CommonJS-to-ESM interoperability wrapper.
//!
//! Converts CommonJS modules (`require(...)`, `module.exports`, `exports.foo`) into valid ES
//! modules executable natively in QuickJS without embedding Node.js:
//!
//! - Every statically-resolvable `require("spec")` becomes a top-level ES module namespace import
//!   (`import * as __cjs_dep_N from "<rewritten>"`) dispatched synchronously by the local `require`
//!   function.
//! - The original module body runs inside a factory `(exports, require, module, __filename, __dirname)`
//!   preserving CommonJS scoping, early `return`, and `this === exports`.
//! - Statically detected named exports (`exports.foo = ...`, `module.exports.bar = ...`,
//!   `module.exports = { a, b }`, `Object.defineProperty(exports, "baz", ...)`) are re-exported
//!   as ES module named exports alongside `export default __cjs_module.exports;`, so both
//!   `import pkg from "cjs-pkg"` and `import { foo } from "cjs-pkg"` work seamlessly.

use std::collections::{BTreeMap, BTreeSet};

/// Wrap CommonJS JavaScript `body` into an ES module.
///
/// `dep_map` maps each raw `require("...")` specifier string to its rewritten bundle-relative
/// ESM specifier (e.g. `"./util.js"` or `"node:path"`).
pub fn wrap_commonjs_as_esm(
    body: &str,
    filename: &str,
    dirname: &str,
    dep_map: &BTreeMap<String, String>,
    named_exports: &[String],
) -> String {
    let mut out = String::with_capacity(body.len() + 512);

    // 1. Emit static ESM imports for every resolved `require(...)` target.
    let mut spec_to_var: BTreeMap<&str, String> = BTreeMap::new();
    for (idx, (raw_spec, rewritten)) in dep_map.iter().enumerate() {
        let var = format!("__cjs_dep_{idx}");
        out.push_str(&format!(
            "import * as {var} from {};\n",
            serde_json::to_string(rewritten).unwrap_or_else(|_| format!("\"{rewritten}\""))
        ));
        spec_to_var.insert(raw_spec.as_str(), var);
    }

    // 2. Unwrap helper: if an imported module is ESM with a default export and not flagged
    //    `__esModule` (or is another CJS wrapper), return its default; otherwise return the
    //    namespace object so `require('esm-pkg')` exposes named exports cleanly.
    out.push_str(
        "function __cjs_unwrap(ns) {\n\
         \x20 if (ns && typeof ns === 'object' && 'default' in ns && Object.keys(ns).length === 1) return ns.default;\n\
         \x20 if (ns && typeof ns === 'object' && ns.__rendrixCjs) return ns.default;\n\
         \x20 return ns;\n\
         }\n",
    );

    // 3. Local synchronous `require(id)` dispatcher.
    out.push_str("function __cjs_require(id) {\n  switch (id) {\n");
    for (raw_spec, var) in &spec_to_var {
        let key_lit = serde_json::to_string(raw_spec).unwrap_or_else(|_| format!("\"{raw_spec}\""));
        out.push_str(&format!("    case {key_lit}: return __cjs_unwrap({var});\n"));
    }
    out.push_str(
        "    default: throw new Error(\"Cannot dynamically require('\" + id + \"') in Rendrix (only static string-literal require() calls are bundled)\");\n\
         \x20 }\n}\n",
    );

    // 4. Execute the CommonJS body with standard Node CJS parameters.
    let fn_lit = serde_json::to_string(filename).unwrap_or_else(|_| "\"\"".into());
    let dn_lit = serde_json::to_string(dirname).unwrap_or_else(|_| "\".\"".into());
    out.push_str("const __cjs_module = { exports: {} };\n");
    out.push_str("(function(exports, require, module, __filename, __dirname) {\n");
    out.push_str(body);
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!(
        "}}).call(__cjs_module.exports, __cjs_module.exports, __cjs_require, __cjs_module, {fn_lit}, {dn_lit});\n"
    ));

    // 5. Export default + sentinel marker + statically detected named exports.
    out.push_str("export const __rendrixCjs = true;\n");
    out.push_str("const __cjs_exports = __cjs_module.exports;\n");
    out.push_str("export default __cjs_exports;\n");

    let mut emitted = BTreeSet::new();
    for name in named_exports {
        if is_valid_js_export_ident(name) && emitted.insert(name.as_str()) {
            let prop_lit = serde_json::to_string(name).unwrap();
            out.push_str(&format!(
                "export const {name} = (__cjs_exports && (typeof __cjs_exports === 'object' || typeof __cjs_exports === 'function')) ? __cjs_exports[{prop_lit}] : undefined;\n"
            ));
        }
    }

    out
}

pub fn is_valid_js_export_ident(name: &str) -> bool {
    if name.is_empty()
        || matches!(
            name,
            "default"
                | "__esModule"
                | "__rendrixCjs"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "function"
                | "if"
                | "import"
                | "in"
                | "instanceof"
                | "new"
                | "null"
                | "return"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typeof"
                | "var"
                | "void"
                | "while"
                | "with"
                | "yield"
                | "let"
                | "static"
                | "await"
        )
    {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}
