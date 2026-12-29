//! `rendrix-compile`: Native Rust compiler, resolver, CommonJS interop, and content-addressed
//! compilation cache for Rendrix applications and standalone TypeScript/JavaScript scripts.
//!
//! Replaces the Node.js TypeScript transpilation path (`ts.transpileModule`) for builds and
//! direct runtime execution while preserving:
//! - ES2022 module output + standard v3 source maps
//! - JSX/TSX automatic runtime (`rendrix` default, per-file `@jsxImportSource`, `tsconfig.json`)
//! - Framework adapter compatibility (`rendrix-react-adapter`, `rendrix-solid-adapter`, `rendrix-vue-adapter`)
//! - Full Node-compatible package resolution (`exports`, conditional exports, wildcards, `#imports`, `browser`)
//! - Mixed ESM/CommonJS dependency trees
//! - Compatible `node:*` built-in module resolution + diagnostics for unsupported built-ins
//! - Persistent SHA-256 content-addressed disk cache with automatic invalidation.

pub mod cache;
pub mod cjs;
pub mod resolve;
pub mod transpile;

use cache::{CacheStats, CachedTransform, CompileCache, SpecifierKind};
use cjs::wrap_commonjs_as_esm;
use resolve::{
    normalize_path, rel_display, resolve_file_candidate, to_posix, PackageType, ResolveMode,
    ResolvedTarget, Resolver,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use transpile::{extract_jsx_import_source, rewrite_esm_specifiers, transpile_module, TranspileOptions};

pub const BUNDLE_FORMAT: &str = "rendrix-app/1";
const SKIP_DIRS: &[&str] = &["node_modules", "dist", ".git", ".rendrix", "target"];
const SKIP_ROOT_FILES: &[&str] = &[
    "package.json",
    "package-lock.json",
    "bun.lock",
    "bun.lockb",
    "pnpm-lock.yaml",
    "yarn.lock",
    "tsconfig.json",
    "rendrix.json",
    "index.html",
];
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CompiledAsset {
    Text { text: String },
    Binary { base64: String },
}

#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// Enable persistent content-addressed disk cache (default: `true`).
    pub use_cache: bool,
    /// Optional explicit cache directory override. Defaults to `<project>/.rendrix/cache/compile-v1`.
    pub cache_dir: Option<PathBuf>,
    /// Emit v3 source maps for compiled modules (default: `true`).
    pub source_maps: bool,
    /// Default JSX import source (overridden by `tsconfig.json` or per-file `@jsxImportSource`).
    pub default_jsx_import_source: String,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            use_cache: true,
            cache_dir: None,
            source_maps: true,
            default_jsx_import_source: "rendrix".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuiltBundle {
    pub format: String,
    pub name: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub html: String,
    pub modules: BTreeMap<String, String>,
    #[serde(rename = "sourceMaps")]
    pub source_maps: BTreeMap<String, Value>,
    pub assets: BTreeMap<String, CompiledAsset>,
    pub permissions: Value,
    pub rendering: Value,
}

#[derive(Debug, Clone)]
pub struct BuildReport {
    pub bundle: BuiltBundle,
    pub entry_module: Option<String>,
    pub warnings: Vec<String>,
    pub cache_stats: CacheStats,
    pub compiled_files: usize,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone)]
pub struct ScriptBuildReport {
    pub entry_key: String,
    pub modules: BTreeMap<String, String>,
    pub source_maps: BTreeMap<String, Value>,
    pub warnings: Vec<String>,
    pub cache_stats: CacheStats,
    pub elapsed_ms: f64,
}

/// Where compiled scripts are kept: `RENDRIX_CACHE_DIR`, else the user's cache directory. Never a
/// shared temporary directory, where another user could plant code that would then run.
fn user_cache_dir() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("RENDRIX_CACHE_DIR") {
        return dir;
    }
    let base = if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Caches"))
    } else if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
    };
    // With no home at all, keep to this process.
    base.map(|b| b.join("rendrix")).unwrap_or_else(|| std::env::temp_dir().join(format!("rendrix-compile-{}", std::process::id())))
}

/// Compile a standalone TypeScript/JavaScript/JSX/TSX source string directly (no disk I/O).
pub fn compile_source(
    filename: &str,
    source: &str,
    jsx_import_source: &str,
) -> Result<transpile::TranspileOutput, String> {
    let path = Path::new(filename);
    let opts = TranspileOptions {
        jsx_import_source: jsx_import_source.to_string(),
        source_map_source: filename.to_string(),
        source_map: true,
        package_is_commonjs: false,
    };
    transpile_module(path, source, &opts)
}

/// Compile a single `.ts`/`.tsx`/`.js`/`.jsx`/`.mjs`/`.cjs` entry script and all its
/// local + `node_modules` dependencies into an in-memory ES module graph ready for QuickJS.
pub fn build_script(entry_file: &Path, opts: &BuildOptions) -> Result<ScriptBuildReport, String> {
    let t0 = std::time::Instant::now();
    let abs_entry = fs::canonicalize(entry_file)
        .map_err(|e| format!("{}: {e}", entry_file.display()))?;
    let project_dir = abs_entry
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let cache_dir = opts.cache_dir.clone().unwrap_or_else(|| {
        user_cache_dir().join("compile-v1")
    });
    let mut compiler = GraphCompiler::new(project_dir.clone(), opts, Some(cache_dir));
    let entry_key = compiler.compile_file(&abs_entry, ResolveMode::Import)?;

    Ok(ScriptBuildReport {
        entry_key,
        modules: compiler.modules,
        source_maps: compiler.source_maps,
        warnings: compiler.warnings,
        cache_stats: compiler.cache.stats,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Build an entire Rendrix project directory (`rendrix.json` + HTML + TS/TSX/JS/CSS/assets)
/// natively in Rust with zero Node.js dependency.
pub fn build_project(project_dir: &Path, opts: &BuildOptions) -> Result<BuildReport, String> {
    let t0 = std::time::Instant::now();
    let dir = fs::canonicalize(project_dir)
        .map_err(|e| format!("{}: {e}", project_dir.display()))?;

    let manifest_path = dir.join("rendrix.json");
    let mut name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "app".to_string());
    let mut title = String::new();
    let mut width: u32 = 960;
    let mut height: u32 = 640;
    let mut entry = "index.html".to_string();
    let mut permissions = serde_json::json!({});
    let mut rendering = serde_json::json!({});

    if manifest_path.is_file() {
        let text = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| format!("rendrix.json: {e}"))?;
        if let Some(n) = v.get("name").and_then(Value::as_str) {
            name = n.to_string();
        }
        if let Some(t) = v
            .get("window")
            .and_then(|w| w.get("title"))
            .and_then(Value::as_str)
            .or_else(|| v.get("title").and_then(Value::as_str))
        {
            title = t.to_string();
        }
        if let Some(w) = v.get("window").and_then(|w| w.get("width")).and_then(Value::as_u64) {
            width = w.clamp(100, 8192) as u32;
        }
        if let Some(h) = v.get("window").and_then(|w| w.get("height")).and_then(Value::as_u64) {
            height = h.clamp(100, 8192) as u32;
        }
        if let Some(e) = v.get("entry").and_then(Value::as_str) {
            entry = e.trim_start_matches("./").trim_start_matches('/').to_string();
        }
        if let Some(p) = v.get("permissions") {
            permissions = p.clone();
        }
        if let Some(r) = v.get("rendering") {
            rendering = r.clone();
        }
    }
    if title.is_empty() {
        title = name.clone();
    }

    let cache_dir = opts
        .cache_dir
        .clone()
        .unwrap_or_else(|| dir.join(".rendrix").join("cache").join("compile-v1"));

    // Read `jsxImportSource` from `tsconfig.json` if present (matches CLI/TS semantics).
    let mut effective_opts = opts.clone();
    if let Some(ts_jsx) = read_tsconfig_jsx_import_source(&dir) {
        effective_opts.default_jsx_import_source = ts_jsx;
    }

    let html_path = dir.join(&entry);
    let mut html = fs::read_to_string(&html_path)
        .map_err(|e| format!("{}: {e}", html_path.display()))?;

    let mut compiler = GraphCompiler::new(dir.clone(), &effective_opts, Some(cache_dir));

    // Find `<script ... src="...">` tags in the HTML and compile each referenced module.
    let mut entry_module = None;
    let script_tags = find_html_script_srcs(&html);
    let mut replacements: Vec<(String, String)> = Vec::new();
    for (full_tag, raw_quote_attr, src) in script_tags {
        if src.contains("://") || src.starts_with("data:") {
            compiler
                .warnings
                .push(format!("remote script '{src}' is not loaded"));
            continue;
        }
        let rel = src.trim_start_matches('/');
        let base = normalize_path(&dir.join(rel));
        let file = resolve_file_candidate(&base).unwrap_or(base);
        if !file.is_file() {
            return Err(format!("script '{src}' referenced from {entry} was not found"));
        }
        let abs = fs::canonicalize(&file).unwrap_or(file);
        let key = compiler.compile_file(&abs, ResolveMode::Import)?;
        if entry_module.is_none() {
            entry_module = Some(key.clone());
        }
        let new_tag = full_tag.replacen(&raw_quote_attr, &format!("\"{key}\""), 1);
        replacements.push((full_tag, new_tag));
    }
    for (from, to) in replacements {
        html = html.replacen(&from, &to, 1);
    }

    // Collect non-code static assets (CSS, images, fonts, SVG, JSON, etc.).
    let mut assets = BTreeMap::new();
    collect_assets(&dir, &dir, &entry, &mut assets, &mut compiler.warnings)?;

    let compiled_files = compiler.compiled.len();
    let cache_stats = compiler.cache.stats;
    let warnings = compiler.warnings;

    let bundle = BuiltBundle {
        format: BUNDLE_FORMAT.to_string(),
        name,
        title,
        width,
        height,
        html,
        modules: compiler.modules,
        source_maps: compiler.source_maps,
        assets,
        permissions,
        rendering,
    };

    Ok(BuildReport {
        bundle,
        entry_module,
        warnings,
        cache_stats,
        compiled_files,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    })
}

struct GraphCompiler {
    project_dir: PathBuf,
    default_jsx: String,
    emit_source_maps: bool,
    resolver: Resolver,
    cache: CompileCache,
    compiled: HashMap<PathBuf, String>,
    modules: BTreeMap<String, String>,
    source_maps: BTreeMap<String, Value>,
    warnings: Vec<String>,
}

impl GraphCompiler {
    fn new(project_dir: PathBuf, opts: &BuildOptions, cache_dir: Option<PathBuf>) -> Self {
        let cache = if opts.use_cache {
            match cache_dir {
                Some(d) => CompileCache::with_dir(d),
                None => CompileCache::in_memory(),
            }
        } else {
            CompileCache::in_memory()
        };
        Self {
            project_dir,
            default_jsx: opts.default_jsx_import_source.clone(),
            emit_source_maps: opts.source_maps,
            resolver: Resolver::new(),
            cache,
            compiled: HashMap::new(),
            modules: BTreeMap::new(),
            source_maps: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    fn compile_file(&mut self, abs_file: &Path, _mode: ResolveMode) -> Result<String, String> {
        let canonical = fs::canonicalize(abs_file).unwrap_or_else(|_| abs_file.to_path_buf());
        if let Some(existing) = self.compiled.get(&canonical) {
            return Ok(existing.clone());
        }

        let ext = canonical
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        // Special asset-module imports: `.css` and `.json`
        if ext == "css" {
            let key = format!("{}.js", module_key(&self.project_dir, &canonical));
            self.compiled.insert(canonical.clone(), key.clone());
            let css = fs::read_to_string(&canonical)
                .map_err(|e| format!("{}: {e}", canonical.display()))?;
            let lit = serde_json::to_string(&css).unwrap_or_else(|_| "\"\"".into());
            self.modules.insert(
                key.clone(),
                format!(
                    "const css = {lit};\nif (typeof document !== 'undefined' && document.head) {{\n  const s = document.createElement('style'); s.textContent = css; document.head.appendChild(s);\n}}\nexport default css;\n"
                ),
            );
            return Ok(key);
        }
        if ext == "json" {
            let key = format!("{}.js", module_key(&self.project_dir, &canonical));
            self.compiled.insert(canonical.clone(), key.clone());
            let json_text = fs::read_to_string(&canonical)
                .map_err(|e| format!("{}: {e}", canonical.display()))?;
            // Validate JSON before embedding
            let _: Value = serde_json::from_str(&json_text)
                .map_err(|e| format!("{}: invalid JSON: {e}", canonical.display()))?;
            self.modules
                .insert(key.clone(), format!("export default {json_text};\n"));
            return Ok(key);
        }

        let key = module_key(&self.project_dir, &canonical);
        // Register early to handle circular imports cleanly.
        self.compiled.insert(canonical.clone(), key.clone());

        let source = fs::read_to_string(&canonical)
            .map_err(|e| format!("{}: {e}", canonical.display()))?;
        let rel_source = rel_display(&self.project_dir, &canonical);
        let pkg_is_cjs = self.resolver.package_type_for_file(&canonical) == PackageType::CommonJs;
        let effective_jsx = extract_jsx_import_source(&source)
            .unwrap_or_else(|| self.default_jsx.clone());

        let cache_key = CompileCache::compute_key(
            &ext,
            &effective_jsx,
            &rel_source,
            pkg_is_cjs,
            self.emit_source_maps,
            &source,
        );

        let (js_raw, source_map, is_commonjs, specifiers, cjs_named_exports) =
            if let Some(hit) = self.cache.get(&cache_key) {
                (
                    hit.js,
                    hit.source_map,
                    hit.is_commonjs,
                    hit.specifiers,
                    hit.cjs_named_exports,
                )
            } else {
                let out = transpile_module(
                    &canonical,
                    &source,
                    &TranspileOptions {
                        jsx_import_source: effective_jsx.clone(),
                        source_map_source: rel_source.clone(),
                        source_map: self.emit_source_maps,
                        package_is_commonjs: pkg_is_cjs,
                    },
                )?;
                self.cache.put(
                    cache_key,
                    CachedTransform {
                        js: out.js.clone(),
                        source_map: out.source_map.clone(),
                        is_commonjs: out.is_commonjs,
                        specifiers: out.specifiers.clone(),
                        cjs_named_exports: out.cjs_named_exports.clone(),
                    },
                );
                (
                    out.js,
                    out.source_map,
                    out.is_commonjs,
                    out.specifiers,
                    out.cjs_named_exports,
                )
            };

        if let Some(map) = source_map {
            self.source_maps.insert(key.clone(), map);
        }

        // Resolve all specifiers recursively.
        let mut esm_rewrites: BTreeMap<String, String> = BTreeMap::new();
        let mut cjs_deps: BTreeMap<String, String> = BTreeMap::new();

        for sp in &specifiers {
            let resolve_mode = match sp.kind {
                SpecifierKind::Require => ResolveMode::Require,
                _ => ResolveMode::Import,
            };
            let target = self
                .resolver
                .resolve(&sp.spec, &canonical, &self.project_dir, resolve_mode)?;

            let rewritten = match target {
                ResolvedTarget::RendrixBuiltin(b) => b,
                ResolvedTarget::NodeBuiltin(b) => b,
                ResolvedTarget::EmptyStub(name) => {
                    let stub_key = format!("__rendrix_stub/{}.js", sanitize_stub_name(&name));
                    self.modules
                        .entry(stub_key.clone())
                        .or_insert_with(|| "export default {};\n".to_string());
                    relative_specifier(&key, &stub_key)
                }
                ResolvedTarget::File(dep_path) => {
                    let dep_key = self.compile_file(&dep_path, resolve_mode)?;
                    relative_specifier(&key, &dep_key)
                }
            };

            if sp.kind == SpecifierKind::Require {
                cjs_deps.insert(sp.spec.clone(), rewritten);
            } else if rewritten != sp.spec {
                esm_rewrites.insert(sp.spec.clone(), rewritten);
            }
        }

        let final_js = if is_commonjs {
            // Rewrite any dynamic `import(...)` specifiers inside CommonJS modules before wrapping.
            let body = if esm_rewrites.is_empty() {
                js_raw
            } else {
                rewrite_esm_specifiers(&js_raw, &esm_rewrites)?
            };
            let dirname = Path::new(&rel_source)
                .parent()
                .map(to_posix)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ".".to_string());
            wrap_commonjs_as_esm(&body, &rel_source, &dirname, &cjs_deps, &cjs_named_exports)
        } else {
            rewrite_esm_specifiers(&js_raw, &esm_rewrites)?
        };

        self.modules.insert(key.clone(), final_js);
        Ok(key)
    }
}

fn sanitize_stub_name(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect()
}

fn module_key(project_dir: &Path, abs_file: &Path) -> String {
    let base = match abs_file.strip_prefix(project_dir) {
        Ok(rel) => to_posix(rel),
        Err(_) => {
            let p = to_posix(abs_file);
            let stripped = p.trim_start_matches('/');
            format!("external/{stripped}")
        }
    };
    // Preserve `.mjs`/`.cjs`/`.mts`/`.cts` distinctions so dual-format npm packages
    // (`dist/index.mjs` + `dist/index.cjs` + `dist/index.js`) never overwrite each other.
    for ext in [".mts", ".mjs"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return format!("{stem}.mjs.js");
        }
    }
    for ext in [".cts", ".cjs"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return format!("{stem}.cjs.js");
        }
    }
    for ext in [".tsx", ".ts", ".jsx"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return format!("{stem}.js");
        }
    }
    base
}

fn relative_specifier(from_key: &str, to_key: &str) -> String {
    let from_dir = from_key.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let from_parts: Vec<&str> = if from_dir.is_empty() {
        vec![]
    } else {
        from_dir.split('/').collect()
    };
    let to_parts: Vec<&str> = to_key.split('/').collect();
    let mut common = 0;
    while common < from_parts.len()
        && common < to_parts.len().saturating_sub(1)
        && from_parts[common] == to_parts[common]
    {
        common += 1;
    }
    let mut out = Vec::new();
    for _ in common..from_parts.len() {
        out.push("..");
    }
    for part in &to_parts[common..] {
        out.push(part);
    }
    let joined = out.join("/");
    if joined.starts_with('.') {
        joined
    } else {
        format!("./{joined}")
    }
}

fn read_tsconfig_jsx_import_source(project_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(project_dir.join("tsconfig.json")).ok()?;
    // Strip simple `//` comments so tsconfig JSONC parses cleanly.
    let stripped: String = text
        .lines()
        .map(|l| {
            // Only strip line comments outside quotes (conservative check).
            if l.trim_start().starts_with("//") {
                ""
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let v: Value = serde_json::from_str(&stripped).ok()?;
    v.get("compilerOptions")?
        .get("jsxImportSource")?
        .as_str()
        .map(str::to_string)
}

/// Extract `(full_opening_tag, quoted_src_token, unquoted_src)` for `<script ... src="...">` tags.
fn find_html_script_srcs(html: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<script") {
        let start = pos + rel;
        let after_kw = start + 7;
        if after_kw < bytes.len()
            && !bytes[after_kw].is_ascii_whitespace()
            && bytes[after_kw] != b'>'
        {
            pos = after_kw;
            continue;
        }
        let Some(end_rel) = html[start..].find('>') else {
            break;
        };
        let end = start + end_rel + 1;
        let tag = &html[start..end];
        if let Some((quoted, src)) = extract_src_attr(tag) {
            out.push((tag.to_string(), quoted, src));
        }
        pos = end;
    }
    out
}

fn extract_src_attr(tag: &str) -> Option<(String, String)> {
    let lower = tag.to_ascii_lowercase();
    let mut i = 0;
    while let Some(rel) = lower[i..].find("src") {
        let pos = i + rel;
        let before_ok = pos > 0 && tag.as_bytes()[pos - 1].is_ascii_whitespace();
        let mut cur = pos + 3;
        while cur < tag.len() && tag.as_bytes()[cur].is_ascii_whitespace() {
            cur += 1;
        }
        if before_ok && cur < tag.len() && tag.as_bytes()[cur] == b'=' {
            cur += 1;
            while cur < tag.len() && tag.as_bytes()[cur].is_ascii_whitespace() {
                cur += 1;
            }
            if cur < tag.len() {
                let q = tag.as_bytes()[cur];
                if q == b'"' || q == b'\'' {
                    let qchar = q as char;
                    if let Some(close_rel) = tag[cur + 1..].find(qchar) {
                        let inner = &tag[cur + 1..cur + 1 + close_rel];
                        let quoted = &tag[cur..cur + 1 + close_rel + 1];
                        return Some((quoted.to_string(), inner.to_string()));
                    }
                }
            }
        }
        i = pos + 3;
    }
    None
}

fn is_code_file(name: &str) -> bool {
    if name.ends_with(".d.ts") {
        return true;
    }
    matches!(
        Path::new(name).extension().and_then(|e| e.to_str()),
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs")
    )
}

fn collect_assets(
    root: &Path,
    dir: &Path,
    entry_html: &str,
    assets: &mut BTreeMap<String, CompiledAsset>,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            collect_assets(root, &path, entry_html, assets, warnings)?;
            continue;
        }
        let rel = rel_display(root, &path);
        if rel == entry_html || (dir == root && SKIP_ROOT_FILES.contains(&name.as_str())) {
            continue;
        }
        if is_code_file(&name) {
            continue;
        }
        if meta.len() > MAX_ASSET_BYTES {
            warnings.push(format!("{rel} is larger than 64 MB and was skipped"));
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let textual = matches!(
            ext.as_str(),
            "css" | "json" | "txt" | "svg" | "html" | "md" | "csv" | "xml" | "glsl" | "wgsl"
        );
        let asset = if textual {
            match String::from_utf8(bytes.clone()) {
                Ok(text) => CompiledAsset::Text { text },
                Err(_) => CompiledAsset::Binary {
                    base64: base64_encode(&bytes),
                },
            }
        } else {
            CompiledAsset::Binary {
                base64: base64_encode(&bytes),
            }
        };
        assets.insert(rel, asset);
    }
    Ok(())
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transpiles_typescript_and_emits_sourcemap() {
        let out = compile_source(
            "src/app.ts",
            "export interface User { name: string }\nexport const greet = (u: User): string => `hi ${u.name}`;\n",
            "rendrix",
        )
        .expect("transpile should succeed");
        assert!(!out.js.contains("interface User"));
        assert!(out.js.contains("export const greet"));
        let map = out.source_map.expect("should emit source map");
        assert_eq!(map["version"], 3);
        assert_eq!(map["sources"][0], "src/app.ts");
    }

    #[test]
    fn transpiles_tsx_with_default_and_pragma_jsx_import_source() {
        let def = compile_source("src/view.tsx", "export const el = <div className='a'>hi</div>;\n", "rendrix")
            .expect("tsx compile");
        assert!(def.js.contains("rendrix/jsx-runtime"), "js was:\n{}", def.js);
        assert!(def.specifiers.iter().any(|s| s.spec == "rendrix/jsx-runtime"));

        let custom = compile_source(
            "src/react.tsx",
            "/** @jsxImportSource rendrix-react-adapter */\nexport const el = <section>ok</section>;\n",
            "rendrix",
        )
        .expect("pragma tsx compile");
        assert!(custom.js.contains("rendrix-react-adapter/jsx-runtime"), "js was:\n{}", custom.js);
        assert!(custom.specifiers.iter().any(|s| s.spec == "rendrix-react-adapter/jsx-runtime"));
    }

    #[test]
    fn builds_project_with_cjs_esm_exports_and_disk_cache() {
        let dir = std::env::temp_dir().join(format!("rendrix-compile-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("node_modules/dual-pkg/dist")).unwrap();
        fs::create_dir_all(dir.join("node_modules/cjs-helper")).unwrap();

        fs::write(
            dir.join("rendrix.json"),
            r#"{"name":"native_test","window":{"width":640,"height":480}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("index.html"),
            r#"<!doctype html><html><body><script type="module" src="src/main.tsx"></script></body></html>"#,
        )
        .unwrap();
        fs::write(
            dir.join("node_modules/cjs-helper/package.json"),
            r#"{"name":"cjs-helper","main":"index.js"}"#,
        )
        .unwrap();
        fs::write(
            dir.join("node_modules/cjs-helper/index.js"),
            "exports.double = function(n) { return n * 2; };\nexports.answer = 42;\n",
        )
        .unwrap();
        fs::write(
            dir.join("node_modules/dual-pkg/package.json"),
            r#"{"name":"dual-pkg","exports":{".":{"import":"./dist/esm.js","require":"./dist/cjs.cjs"},"./sub/*":"./dist/*.js"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("node_modules/dual-pkg/dist/esm.js"),
            "export const fromEsm = (x) => x + 1;\n",
        )
        .unwrap();
        fs::write(
            dir.join("node_modules/dual-pkg/dist/math.js"),
            "export const sq = (x) => x * x;\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/main.tsx"),
            r#"import path from 'node:path';
import { double, answer } from 'cjs-helper';
import { fromEsm } from 'dual-pkg';
import { sq } from 'dual-pkg/sub/math';
export const view = <div>{path.join('a', 'b')} {double(answer)} {fromEsm(sq(3))}</div>;
"#,
        )
        .unwrap();

        // Cold build
        let cold = build_project(&dir, &BuildOptions::default()).expect("cold build");
        assert!(cold.bundle.modules.contains_key("src/main.js"));
        assert!(cold.bundle.modules.contains_key("node_modules/cjs-helper/index.js"));
        assert!(cold.bundle.modules.contains_key("node_modules/dual-pkg/dist/esm.js"));
        assert!(cold.bundle.modules.contains_key("node_modules/dual-pkg/dist/math.js"));
        assert!(cold.bundle.modules["node_modules/cjs-helper/index.js"].contains("export const double"));
        assert!(cold.bundle.modules["src/main.js"].contains("node:path"));
        assert!(cold.cache_stats.misses > 0);

        // Warm build (disk cache hits)
        let warm = build_project(&dir, &BuildOptions::default()).expect("warm build");
        assert!(warm.cache_stats.disk_hits > 0, "expected disk cache hits: {:?}", warm.cache_stats);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_unsupported_node_builtin_with_guidance() {
        let dir = std::env::temp_dir().join(format!("rendrix-compile-unsup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("bad.ts");
        fs::write(&entry, "import vm from 'node:vm';\nconsole.log(vm);\n").unwrap();
        let err = build_script(&entry, &BuildOptions::default()).unwrap_err();
        assert!(err.contains("unsupported Node.js built-in 'node:vm'"), "err was: {err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
