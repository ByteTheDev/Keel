//! Node.js & ESM compatible module and package resolution.
//!
//! Supports:
//! - Relative paths with TS/JSX/ESM/CJS extension probing and `.js` → `.ts`/`.tsx` remapping
//! - Upward `node_modules` resolution for scoped (`@org/pkg`) and unscoped packages
//! - `package.json` `exports` with conditional exports (`rendrix`, `import`, `module`,
//!   `browser`, `require`, `node`, `default`) and subpath pattern wildcards (`"./*"`)
//! - `package.json` `imports` (`#internal` subpath imports)
//! - `package.json` `browser` field remapping (object form, including `false` → empty module)
//! - `package.json` `"type": "module"` vs `"commonjs"` detection
//! - Built-in Rendrix modules (`rendrix`, `rendrix/jsx-runtime`, `rendrix/jsx-dev-runtime`)
//! - Built-in Node.js compatibility shims (`node:path`, `node:url`, `node:events`,
//!   `node:buffer`, `node:util`, `node:assert`, `node:crypto`, `node:os`, `node:process`,
//!   `node:fs`, `node:fs/promises`, `node:http`, `node:net`, `node:dns`, `node:stream`,
//!   `node:querystring`, `node:string_decoder`, `node:timers`, `node:timers/promises`,
//!   `node:child_process`, `node:zlib`)
//! - Actionable diagnostics for unsupported Node.js built-ins and missing packages.

use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const SOURCE_EXTENSIONS: &[&str] = &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

pub const RENDRIX_BUILTINS: &[&str] = &[
    "rendrix",
    "rendrix/jsx-runtime",
    "rendrix/jsx-dev-runtime",
];

/// Node.js built-in modules backed by Rendrix's native compatibility layer.
pub const SUPPORTED_NODE_BUILTINS: &[&str] = &[
    "assert",
    "assert/strict",
    "buffer",
    "child_process",
    "crypto",
    "dns",
    "dns/promises",
    "events",
    "fs",
    "fs/promises",
    "http",
    "net",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "process",
    "querystring",
    "stream",
    "string_decoder",
    "timers",
    "timers/promises",
    "url",
    "util",
    "zlib",
];

/// Node.js built-in modules that are explicitly NOT supported in Rendrix, paired with guidance.
pub const UNSUPPORTED_NODE_BUILTINS: &[(&str, &str)] = &[
    ("cluster", "Multi-process clustering is not available; use dedicated Workers or multiple processes via rendrix.process."),
    ("dgram", "Use rendrix.net.createUdpSocket() for UDP sockets."),
    ("http2", "HTTP/2 is not implemented; use HTTP/1.1 via fetch() or rendrix.http.createServer()."),
    ("https", "Use fetch() for outbound HTTPS; TLS server termination is not yet built into node:https."),
    ("inspector", "Use Rendrix's --devtools-port CDP server instead of node:inspector."),
    ("module", "Dynamic runtime CJS loader hooks (node:module) are not supported; imports are resolved at compile time."),
    ("perf_hooks", "Use globalThis.performance and PerformanceObserver instead of node:perf_hooks."),
    ("readline", "Interactive TTY readline is not yet implemented."),
    ("repl", "Node REPL is not supported in Rendrix."),
    ("tls", "Direct raw TLS sockets are not exposed; use fetch() or WebSocket (wss://) for TLS."),
    ("tty", "Node TTY streams are not supported."),
    ("v8", "Rendrix uses QuickJS, not V8; use rendrix.runtime.memoryStats() for heap metrics."),
    ("vm", "Arbitrary Node vm contexts are not supported; use dedicated Workers for isolated JS execution."),
    ("worker_threads", "Use standard Web Workers (new Worker(...)) instead of node:worker_threads."),
    ("async_hooks", "AsyncLocalStorage / node:async_hooks are not implemented."),
    ("diagnostics_channel", "node:diagnostics_channel is not implemented."),
    ("domain", "Deprecated node:domain is not supported."),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTarget {
    /// Built-in Rendrix module (`rendrix`, `rendrix/jsx-runtime`, etc.).
    RendrixBuiltin(String),
    /// Built-in Node.js compatibility shim (`node:<canonical>`).
    NodeBuiltin(String),
    /// Empty stub module (e.g., `package.json` `"browser": { "./foo": false }`).
    EmptyStub(String),
    /// Local file on disk.
    File(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveMode {
    Import,
    Require,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageType {
    Module,
    CommonJs,
}

pub fn is_rendrix_builtin(spec: &str) -> bool {
    RENDRIX_BUILTINS.contains(&spec)
}

/// Normalize a `node:` specifier or bare Node built-in name to its canonical `node:<name>`.
pub fn canonical_supported_node_builtin(spec: &str) -> Option<String> {
    let bare = spec.strip_prefix("node:").unwrap_or(spec);
    if SUPPORTED_NODE_BUILTINS.contains(&bare) {
        Some(format!("node:{bare}"))
    } else {
        None
    }
}

pub fn unsupported_node_builtin_reason(spec: &str) -> Option<(&'static str, &'static str)> {
    let bare = spec.strip_prefix("node:").unwrap_or(spec);
    UNSUPPORTED_NODE_BUILTINS
        .iter()
        .find(|(name, _)| *name == bare)
        .copied()
}

/// Cached package.json metadata to avoid redundant disk reads across a large dependency graph.
#[derive(Default)]
pub struct Resolver {
    pkg_cache: HashMap<PathBuf, Option<Value>>,
}

impl Resolver {
    pub fn new() -> Self {
        Self::default()
    }

    fn read_pkg_json(&mut self, dir: &Path) -> Option<Value> {
        let path = dir.join("package.json");
        if let Some(cached) = self.pkg_cache.get(&path) {
            return cached.clone();
        }
        let parsed = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok());
        self.pkg_cache.insert(path, parsed.clone());
        parsed
    }

    /// Find the nearest enclosing directory containing a `package.json`.
    pub fn find_enclosing_package(&mut self, file: &Path) -> Option<(PathBuf, Value)> {
        let mut dir = file.parent()?;
        loop {
            if let Some(pj) = self.read_pkg_json(dir) {
                return Some((dir.to_path_buf(), pj));
            }
            let parent = dir.parent()?;
            if parent == dir {
                return None;
            }
            dir = parent;
        }
    }

    /// Determine whether `file` is inside a `"type": "module"` or `"type": "commonjs"` package.
    pub fn package_type_for_file(&mut self, file: &Path) -> PackageType {
        match file.extension().and_then(|e| e.to_str()) {
            Some("mjs" | "mts") => return PackageType::Module,
            Some("cjs" | "cts") => return PackageType::CommonJs,
            _ => {}
        }
        if let Some((_, pj)) = self.find_enclosing_package(file) {
            if pj.get("type").and_then(Value::as_str) == Some("module") {
                return PackageType::Module;
            }
            if pj.get("type").and_then(Value::as_str) == Some("commonjs") {
                return PackageType::CommonJs;
            }
        }
        PackageType::CommonJs
    }

    /// Resolve a module specifier imported or required from `from_file`.
    pub fn resolve(
        &mut self,
        spec: &str,
        from_file: &Path,
        project_dir: &Path,
        mode: ResolveMode,
    ) -> Result<ResolvedTarget, String> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(format!("{}: empty module specifier", rel_display(project_dir, from_file)));
        }

        // 1. Rendrix built-ins
        if is_rendrix_builtin(spec) {
            return Ok(ResolvedTarget::RendrixBuiltin(spec.to_string()));
        }

        // 2. Remote URLs are explicitly disallowed
        if spec.starts_with("http://") || spec.starts_with("https://") {
            return Err(format!(
                "{}: remote module specifier '{}' is not allowed in Rendrix. Bundle local or npm dependencies instead.",
                rel_display(project_dir, from_file),
                spec
            ));
        }

        // 3. Explicit `node:` scheme
        if let Some(bare) = spec.strip_prefix("node:") {
            if let Some(canon) = canonical_supported_node_builtin(spec) {
                return Ok(ResolvedTarget::NodeBuiltin(canon));
            }
            if let Some((_, reason)) = unsupported_node_builtin_reason(bare) {
                return Err(format!(
                    "{}: unsupported Node.js built-in '{}': {}",
                    rel_display(project_dir, from_file),
                    spec,
                    reason
                ));
            }
            return Err(format!(
                "{}: unknown or unsupported Node.js built-in '{}'. Supported built-ins: {}",
                rel_display(project_dir, from_file),
                spec,
                SUPPORTED_NODE_BUILTINS.join(", ")
            ));
        }

        // 4. Package subpath `#imports`
        if spec.starts_with('#') {
            return self.resolve_subpath_import(spec, from_file, project_dir, mode);
        }

        // 5. Relative or absolute filesystem path
        if spec.starts_with('.') || spec.starts_with('/') {
            let from_dir = from_file.parent().unwrap_or(project_dir);
            let candidate = if spec.starts_with('/') {
                PathBuf::from(spec)
            } else {
                normalize_path(&from_dir.join(spec))
            };
            // Check package.json `browser` field remapping for relative imports inside a package
            if let Some(remapped) = self.check_browser_remap(spec, from_file, &candidate) {
                return Ok(remapped);
            }
            if let Some(found) = resolve_file_candidate(&candidate) {
                return Ok(ResolvedTarget::File(found));
            }
            return Err(format!(
                "{}: cannot resolve '{}' (searched {} with extensions {})",
                rel_display(project_dir, from_file),
                spec,
                candidate.display(),
                SOURCE_EXTENSIONS.join(", ")
            ));
        }

        // 6. Check `browser` field remapping for bare specifiers in enclosing package
        if let Some(remapped) = self.check_browser_remap(spec, from_file, Path::new(spec)) {
            return Ok(remapped);
        }

        // 7. Bare package specifier from `node_modules`
        match self.resolve_bare_package(spec, from_file, project_dir, mode) {
            Ok(target) => Ok(target),
            Err(pkg_err) => {
                // Fall back to compatible Node built-in for bare names (e.g. `import path from 'path'`)
                if let Some(canon) = canonical_supported_node_builtin(spec) {
                    return Ok(ResolvedTarget::NodeBuiltin(canon));
                }
                if let Some((_, reason)) = unsupported_node_builtin_reason(spec) {
                    return Err(format!(
                        "{}: unsupported Node.js built-in '{}': {}",
                        rel_display(project_dir, from_file),
                        spec,
                        reason
                    ));
                }
                Err(pkg_err)
            }
        }
    }

    fn check_browser_remap(
        &mut self,
        raw_spec: &str,
        from_file: &Path,
        candidate: &Path,
    ) -> Option<ResolvedTarget> {
        let (pkg_root, pj) = self.find_enclosing_package(from_file)?;
        let browser = pj.get("browser")?.as_object()?;
        // Try exact specifier match first, then package-relative `./...` path
        let rel_key = candidate
            .strip_prefix(&pkg_root)
            .ok()
            .map(|r| format!("./{}", to_posix(r)));
        let mapped = browser
            .get(raw_spec)
            .or_else(|| rel_key.as_deref().and_then(|k| browser.get(k)))
            .or_else(|| {
                rel_key
                    .as_deref()
                    .and_then(|k| browser.get(&format!("{k}.js")))
            })?;
        match mapped {
            Value::Bool(false) => Some(ResolvedTarget::EmptyStub(raw_spec.to_string())),
            Value::String(target) => {
                let abs = normalize_path(&pkg_root.join(target));
                resolve_file_candidate(&abs).map(ResolvedTarget::File)
            }
            _ => None,
        }
    }

    fn resolve_subpath_import(
        &mut self,
        spec: &str,
        from_file: &Path,
        project_dir: &Path,
        mode: ResolveMode,
    ) -> Result<ResolvedTarget, String> {
        let Some((pkg_root, pj)) = self.find_enclosing_package(from_file) else {
            return Err(format!(
                "{}: cannot resolve subpath import '{}' (no enclosing package.json)",
                rel_display(project_dir, from_file),
                spec
            ));
        };
        let Some(imports) = pj.get("imports") else {
            return Err(format!(
                "{}: cannot resolve subpath import '{}' (no \"imports\" field in {})",
                rel_display(project_dir, from_file),
                spec,
                pkg_root.join("package.json").display()
            ));
        };
        let conditions = conditions_for(mode);
        if let Some(target_str) = match_export_map(imports, spec, conditions) {
            if target_str.starts_with('.') {
                let abs = normalize_path(&pkg_root.join(&target_str));
                if let Some(found) = resolve_file_candidate(&abs) {
                    return Ok(ResolvedTarget::File(found));
                }
            } else {
                return self.resolve(&target_str, &pkg_root.join("package.json"), project_dir, mode);
            }
        }
        Err(format!(
            "{}: subpath import '{}' did not match any target in {}/package.json \"imports\"",
            rel_display(project_dir, from_file),
            spec,
            pkg_root.display()
        ))
    }

    fn resolve_bare_package(
        &mut self,
        spec: &str,
        from_file: &Path,
        project_dir: &Path,
        mode: ResolveMode,
    ) -> Result<ResolvedTarget, String> {
        let (pkg_name, subpath) = split_package_spec(spec);
        let start_dir = from_file.parent().unwrap_or(project_dir);
        let mut searched = Vec::new();
        let pkg_root = find_package_root(start_dir, &pkg_name, &mut searched)
            .or_else(|| find_package_root(project_dir, &pkg_name, &mut searched));
        let Some(root) = pkg_root else {
            return Err(format!(
                "{}: cannot find package '{}' (imported as '{}'). Searched node_modules in {}. Install it with your package manager.",
                rel_display(project_dir, from_file),
                pkg_name,
                spec,
                if searched.is_empty() {
                    start_dir.display().to_string()
                } else {
                    searched.iter().take(4).map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
                }
            ));
        };

        let pj = self.read_pkg_json(&root).unwrap_or_else(|| Value::Object(Default::default()));
        let conditions = conditions_for(mode);

        // 1. `exports` field (authoritative when present)
        if let Some(exports) = pj.get("exports") {
            let export_key = if subpath.is_empty() {
                ".".to_string()
            } else {
                format!("./{subpath}")
            };
            if let Some(target_str) = match_export_map(exports, &export_key, conditions) {
                let abs = normalize_path(&root.join(&target_str));
                if let Some(found) = resolve_file_candidate(&abs) {
                    return Ok(ResolvedTarget::File(found));
                }
                return Err(format!(
                    "{}: package '{}' exports '{}' -> '{}' which does not exist at {}",
                    rel_display(project_dir, from_file),
                    pkg_name,
                    export_key,
                    target_str,
                    abs.display()
                ));
            }
            // Note: strict Node exports forbid deep imports not listed in `exports`.
            // Report the available export keys clearly for fast debugging.
            let keys: Vec<String> = exports
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            return Err(format!(
                "{}: subpath '{}' is not exported by package '{}' (conditions: [{}], available exports: [{}])",
                rel_display(project_dir, from_file),
                export_key,
                pkg_name,
                conditions.join(", "),
                keys.join(", ")
            ));
        }

        // 2. Legacy resolution (`subpath`, `browser` string, `module`, `main`, `index.js`)
        let target_rel = if !subpath.is_empty() {
            subpath
        } else {
            let browser_str = pj.get("browser").and_then(Value::as_str);
            let module_str = pj.get("module").and_then(Value::as_str);
            let main_str = pj.get("main").and_then(Value::as_str);
            match mode {
                ResolveMode::Import => module_str.or(browser_str).or(main_str).unwrap_or("index.js").to_string(),
                ResolveMode::Require => main_str.or(browser_str).or(module_str).unwrap_or("index.js").to_string(),
            }
        };

        let abs = normalize_path(&root.join(&target_rel));
        if let Some(found) = resolve_file_candidate(&abs) {
            return Ok(ResolvedTarget::File(found));
        }

        Err(format!(
            "{}: cannot resolve '{}' (package entry '{}' not found in {})",
            rel_display(project_dir, from_file),
            spec,
            target_rel,
            root.display()
        ))
    }
}

fn conditions_for(mode: ResolveMode) -> &'static [&'static str] {
    match mode {
        ResolveMode::Import => &["rendrix", "import", "module", "browser", "node", "default"],
        ResolveMode::Require => &["rendrix", "require", "node", "browser", "default", "import"],
    }
}

fn split_package_spec(spec: &str) -> (String, String) {
    let mut parts = spec.split('/');
    if spec.starts_with('@') {
        let scope = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        (format!("{scope}/{name}"), rest.join("/"))
    } else {
        let name = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        (name.to_string(), rest.join("/"))
    }
}

fn find_package_root(start: &Path, pkg_name: &str, searched: &mut Vec<PathBuf>) -> Option<PathBuf> {
    let mut dir = start;
    loop {
        let nm = dir.join("node_modules");
        let candidate = nm.join(pkg_name);
        if candidate.is_dir() {
            return Some(candidate);
        }
        if nm.is_dir() && !searched.contains(&nm) {
            searched.push(nm);
        }
        let parent = dir.parent()?;
        if parent == dir {
            return None;
        }
        dir = parent;
    }
}

/// Match `export_key` (e.g. `"."`, `"./utils"`, `"#internal"`) against a `package.json`
/// `exports` or `imports` value, supporting conditional objects, arrays, and `*` wildcards.
pub fn match_export_map(exports: &Value, key: &str, conditions: &[&str]) -> Option<String> {
    match exports {
        Value::String(s) => (key == ".").then(|| s.clone()),
        Value::Array(arr) => {
            if key != "." {
                return None;
            }
            for item in arr {
                if let Some(found) = pick_condition(item, conditions) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(map) => {
            let is_subpath_map = map.keys().any(|k| k.starts_with('.') || k.starts_with('#'));
            if !is_subpath_map {
                if key == "." {
                    return pick_condition(exports, conditions);
                }
                return None;
            }
            // 1. Exact key match
            if let Some(val) = map.get(key) {
                return pick_condition(val, conditions);
            }
            // 2. Wildcard pattern match (longest prefix wins, matching Node.js spec)
            let mut best: Option<(usize, usize, &str, &Value)> = None;
            for (pattern, val) in map {
                if let Some((prefix, suffix)) = pattern.split_once('*') {
                    if key.len() >= prefix.len() + suffix.len()
                        && key.starts_with(prefix)
                        && key.ends_with(suffix)
                    {
                        let matched = &key[prefix.len()..key.len() - suffix.len()];
                        let score = (prefix.len(), suffix.len());
                        if best.is_none_or(|(bp, bs, _, _)| score > (bp, bs)) {
                            best = Some((prefix.len(), suffix.len(), matched, val));
                        }
                    }
                }
            }
            if let Some((_, _, matched, val)) = best {
                return pick_condition(val, conditions).map(|t| t.replace('*', matched));
            }
            // 3. Legacy trailing-slash directory mapping (`"./sub/": "./dist/"`)
            for (pattern, val) in map {
                if pattern.ends_with('/') && key.starts_with(pattern.as_str()) {
                    let rest = &key[pattern.len()..];
                    if let Some(base) = pick_condition(val, conditions) {
                        return Some(format!("{base}{rest}"));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn pick_condition(val: &Value, conditions: &[&str]) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        Value::Array(arr) => {
            for item in arr {
                if let Some(s) = pick_condition(item, conditions) {
                    return Some(s);
                }
            }
            None
        }
        Value::Object(map) => {
            // Evaluate conditions in package-defined key order (per Node.js spec) when matching
            // our active condition set, prioritizing `conditions` order as tiebreaker.
            for (k, v) in map {
                if conditions.contains(&k.as_str()) {
                    if let Some(s) = pick_condition(v, conditions) {
                        return Some(s);
                    }
                }
            }
            // Fallback: check in our condition priority order in case nested objects differed.
            for cond in conditions {
                if let Some(v) = map.get(*cond) {
                    if let Some(s) = pick_condition(v, conditions) {
                        return Some(s);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Probe a base path for exact file, source extensions, TypeScript `.js`→`.ts` mapping, or `index.*`.
pub fn resolve_file_candidate(base: &Path) -> Option<PathBuf> {
    if base.is_file() {
        return Some(base.to_path_buf());
    }

    // TypeScript convention: `./foo.js` -> `./foo.ts` / `./foo.tsx`, `./foo.mjs` -> `./foo.mts`, `./foo.cjs` -> `./foo.cts`
    if let Some(ext) = base.extension().and_then(|e| e.to_str()) {
        let ts_fallbacks: &[&str] = match ext {
            "js" => &["ts", "tsx", "jsx"],
            "mjs" => &["mts"],
            "cjs" => &["cts"],
            "jsx" => &["tsx"],
            _ => &[],
        };
        for fb in ts_fallbacks {
            let alt = base.with_extension(fb);
            if alt.is_file() {
                return Some(alt);
            }
        }
    }

    // Extensionless file: `base + ext`
    let base_os = base.as_os_str();
    for ext in SOURCE_EXTENSIONS {
        let mut s = base_os.to_os_string();
        s.push(ext);
        let p = PathBuf::from(s);
        if p.is_file() {
            return Some(p);
        }
    }

    // Directory index: `base/index + ext`
    if base.is_dir() {
        for ext in SOURCE_EXTENSIONS {
            let p = base.join(format!("index{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

pub fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn rel_display(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .map(to_posix)
        .unwrap_or_else(|_| to_posix(file))
}
