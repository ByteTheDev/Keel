//! Oxc-powered native JavaScript, TypeScript, JSX, and TSX transpiler.
//!
//! Performs:
//! - Parsing (JS, MJS, CJS, JSX, TS, MTS, CTS, TSX) with accurate diagnostics
//! - Per-file `/** @jsxImportSource <pkg> */` pragma detection
//! - TypeScript stripping + enums + namespaces + parameter properties + React automatic JSX transform
//! - ES2022 codegen with standard v3 source map emission
//! - Full AST-visitor import/export/dynamic-import/require specifier extraction & CommonJS analysis

use crate::cache::{SpecifierKind, SpecifierRef};
use crate::cjs::is_valid_js_export_ident;
use oxc::allocator::Allocator;
use oxc::ast::ast::{
    AssignmentExpression, AssignmentTarget, CallExpression, ExportAllDeclaration,
    ExportDefaultDeclaration, ExportFromDeclaration, ExportNamedDeclaration, Expression,
    ImportDeclaration, ImportExpression, ObjectPropertyKind, PropertyKey, StaticMemberExpression,
    StringLiteral,
};
use oxc::ast_visit::{walk, Visit};
use oxc::codegen::{Codegen, CodegenOptions};
use oxc::parser::Parser;
use oxc::semantic::SemanticBuilder;
use oxc::span::SourceType;
use oxc::transformer::{JsxOptions, JsxRuntime, TransformOptions, Transformer};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct TranspileOptions {
    /// Default JSX import source (e.g. `"rendrix"`). Overridden by per-file `@jsxImportSource`.
    pub jsx_import_source: String,
    /// Relative source filename recorded in the emitted v3 source map.
    pub source_map_source: String,
    /// Whether to emit a v3 source map.
    pub source_map: bool,
    /// Hint from package.json `"type"` or file extension that this file may be CommonJS.
    pub package_is_commonjs: bool,
}

impl Default for TranspileOptions {
    fn default() -> Self {
        Self {
            jsx_import_source: "rendrix".to_string(),
            source_map_source: "index.ts".to_string(),
            source_map: true,
            package_is_commonjs: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TranspileOutput {
    pub js: String,
    pub source_map: Option<serde_json::Value>,
    pub is_commonjs: bool,
    pub specifiers: Vec<SpecifierRef>,
    pub cjs_named_exports: Vec<String>,
}

/// Extract a leading `@jsxImportSource <pkg>` pragma from comments, matching TypeScript semantics.
pub fn extract_jsx_import_source(source: &str) -> Option<String> {
    let mut rest = source.trim_start();
    if let Some(after_shebang) = rest.strip_prefix("#!") {
        rest = after_shebang
            .split_once('\n')
            .map(|(_, tail)| tail.trim_start())
            .unwrap_or("");
    }
    loop {
        if let Some(after_block) = rest.strip_prefix("/*") {
            let Some((comment, tail)) = after_block.split_once("*/") else {
                break;
            };
            if let Some(pkg) = parse_pragma_in_comment(comment) {
                return Some(pkg);
            }
            rest = tail.trim_start();
        } else if let Some(after_line) = rest.strip_prefix("//") {
            let (comment, tail) = after_line.split_once('\n').unwrap_or((after_line, ""));
            if let Some(pkg) = parse_pragma_in_comment(comment) {
                return Some(pkg);
            }
            rest = tail.trim_start();
        } else {
            break;
        }
    }
    None
}

fn parse_pragma_in_comment(comment: &str) -> Option<String> {
    let idx = comment.find("@jsxImportSource")?;
    let after = comment[idx + "@jsxImportSource".len()..].trim_start();
    let pkg: String = after
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '*' && *c != '/')
        .collect();
    if pkg.is_empty() {
        None
    } else {
        Some(pkg)
    }
}

/// Determine the `oxc::span::SourceType` from a file path.
pub fn source_type_for_path(path: &Path) -> SourceType {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("js");
    match ext {
        "ts" | "mts" | "cts" => SourceType::ts(),
        "tsx" => SourceType::tsx(),
        "jsx" => SourceType::jsx(),
        "mjs" => SourceType::mjs(),
        "cjs" => SourceType::cjs(),
        _ => SourceType::unambiguous(),
    }
}

/// `file:line:column: message`, or without the position when the diagnostic has none.
fn describe(file: &str, source: &str, error: &oxc::diagnostics::OxcDiagnostic) -> String {
    let Some(before) = error.labels.first().and_then(|label| source.get(..label.offset() as usize)) else {
        return format!("{file}: {error}");
    };
    let line = before.matches('\n').count() + 1;
    let column = before[before.rfind('\n').map_or(0, |n| n + 1)..].chars().count() + 1;
    format!("{file}:{line}:{column}: {error}")
}

/// Transpile a single JS/TS/JSX/TSX source string into ES2022 JavaScript + optional v3 source map.
pub fn transpile_module(
    path: &Path,
    source: &str,
    opts: &TranspileOptions,
) -> Result<TranspileOutput, String> {
    let allocator = Allocator::default();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("js");
    let is_jsx = matches!(ext, "tsx" | "jsx");
    let is_ts = matches!(ext, "ts" | "tsx" | "mts" | "cts");
    let source_type = source_type_for_path(path);

    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.diagnostics.is_empty() {
        let msgs: Vec<String> = parsed.diagnostics.iter().map(|e| describe(&opts.source_map_source, source, e)).collect();
        return Err(format!("Syntax errors:\n{}", msgs.join("\n")));
    }

    let mut program = parsed.program;

    // Inspect AST before transformation for ESM vs CommonJS markers.
    let mut pre = ProgramAnalyzer::default();
    pre.visit_program(&program);

    // Run Oxc TypeScript + JSX transformation when TS or JSX syntax is present.
    if is_ts || is_jsx {
        let semantic_ret = SemanticBuilder::new().with_enum_eval(true).build(&program);
        if !semantic_ret.diagnostics.is_empty() {
            let msgs: Vec<String> = semantic_ret.diagnostics.iter().map(|e| describe(&opts.source_map_source, source, e)).collect();
            return Err(format!("Semantic errors:\n{}", msgs.join("\n")));
        }
        let scoping = semantic_ret.semantic.into_scoping();

        let mut transform_opts = TransformOptions::default();
        if is_jsx {
            let pragma = extract_jsx_import_source(source);
            let import_src = pragma.unwrap_or_else(|| opts.jsx_import_source.clone());
            transform_opts.jsx = JsxOptions {
                runtime: JsxRuntime::Automatic,
                import_source: Some(import_src),
                development: false,
                ..JsxOptions::default()
            };
        }

        let ret = Transformer::new(&allocator, path, &transform_opts)
            .build_with_scoping(scoping, &mut program);
        if !ret.diagnostics.is_empty() {
            let msgs: Vec<String> = ret.diagnostics.iter().map(|e| describe(&opts.source_map_source, source, e)).collect();
            return Err(format!("Transform errors:\n{}", msgs.join("\n")));
        }
    }

    // Re-analyze post-transform AST so synthesized JSX imports (`rendrix/jsx-runtime`, etc.)
    // are captured alongside user imports/exports/requires.
    let mut post = ProgramAnalyzer::default();
    post.visit_program(&program);

    let is_cjs_ext = matches!(ext, "cjs" | "cts");
    // Only runtime (non-type) ESM syntax counts as ESM; `.cjs`/`.cts` with only `import type`
    // remain CommonJS after TypeScript stripping.
    let has_esm = post.has_esm || pre.has_esm;
    let is_commonjs = !has_esm
        && (is_cjs_ext
            || post.has_cjs_markers
            || (opts.package_is_commonjs && post.has_cjs_markers));

    let codegen_opts = CodegenOptions {
        source_map_path: opts
            .source_map
            .then(|| Path::new(&opts.source_map_source).to_path_buf()),
        ..CodegenOptions::default()
    };
    let generated = Codegen::new().with_options(codegen_opts).build(&program);

    let source_map = generated.map.and_then(|map| {
        let raw = map.to_json_string();
        let mut val: serde_json::Value = serde_json::from_str(&raw).ok()?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert(
                "sources".to_string(),
                serde_json::json!([opts.source_map_source]),
            );
            obj.remove("sourcesContent");
            obj.remove("file");
            obj.remove("sourceRoot");
        }
        Some(val)
    });

    Ok(TranspileOutput {
        js: generated.code,
        source_map,
        is_commonjs,
        specifiers: post.specifiers,
        cjs_named_exports: post.cjs_named_exports.into_iter().collect(),
    })
}

/// Rewrite static/dynamic import and export string literal specifiers in emitted ES2022 JS.
pub fn rewrite_esm_specifiers(
    js: &str,
    rewrites: &BTreeMap<String, String>,
) -> Result<String, String> {
    if rewrites.is_empty() {
        return Ok(js.to_string());
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, js, SourceType::mjs()).parse();
    if !parsed.diagnostics.is_empty() {
        return Ok(js.to_string());
    }
    let mut collector = SpanRewriter {
        rewrites,
        edits: Vec::new(),
    };
    collector.visit_program(&parsed.program);
    if collector.edits.is_empty() {
        return Ok(js.to_string());
    }
    collector.edits.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = js.to_string();
    for (start, end, replacement) in collector.edits {
        if start <= end && end <= out.len() {
            out.replace_range(start..end, &replacement);
        }
    }
    Ok(out)
}

#[derive(Default)]
struct ProgramAnalyzer {
    has_esm: bool,
    has_cjs_markers: bool,
    specifiers: Vec<SpecifierRef>,
    cjs_named_exports: BTreeSet<String>,
}

impl<'a> Visit<'a> for ProgramAnalyzer {
    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        if !it.import_kind.is_type() {
            self.has_esm = true;
            if let Some(s) = it.source.value.as_str() {
                self.specifiers.push(SpecifierRef {
                    spec: s.to_string(),
                    kind: SpecifierKind::Import,
                });
            }
        }
        walk::walk_import_declaration(self, it);
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        if !it.export_kind.is_type() {
            self.has_esm = true;
            if let Some(s) = it.source.value.as_str() {
                self.specifiers.push(SpecifierRef {
                    spec: s.to_string(),
                    kind: SpecifierKind::Export,
                });
            }
        }
        walk::walk_export_all_declaration(self, it);
    }

    fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
        if !it.export_kind.is_type() {
            self.has_esm = true;
            if let Some(s) = it.source.value.as_str() {
                self.specifiers.push(SpecifierRef {
                    spec: s.to_string(),
                    kind: SpecifierKind::Export,
                });
            }
        }
        walk::walk_export_from_declaration(self, it);
    }

    fn visit_export_named_declaration(&mut self, it: &ExportNamedDeclaration<'a>) {
        if !it.export_kind.is_type() {
            self.has_esm = true;
        }
        walk::walk_export_named_declaration(self, it);
    }

    fn visit_export_default_declaration(&mut self, it: &ExportDefaultDeclaration<'a>) {
        self.has_esm = true;
        walk::walk_export_default_declaration(self, it);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        if let Expression::StringLiteral(lit) = &it.source {
            if let Some(s) = lit.value.as_str() {
                self.specifiers.push(SpecifierRef {
                    spec: s.to_string(),
                    kind: SpecifierKind::DynamicImport,
                });
            }
        }
        walk::walk_import_expression(self, it);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if let Expression::Identifier(ident) = &call.callee {
            if ident.name == "require" {
                self.has_cjs_markers = true;
                if let Some(first) = call.arguments.first() {
                    if let Some(Expression::StringLiteral(lit)) = first.as_expression() {
                        if let Some(s) = lit.value.as_str() {
                            self.specifiers.push(SpecifierRef {
                                spec: s.to_string(),
                                kind: SpecifierKind::Require,
                            });
                        }
                    }
                }
            }
        }
        if let Expression::StaticMemberExpression(m) = &call.callee {
            if let Expression::Identifier(obj) = &m.object {
                if obj.name == "Object"
                    && m.property.name == "defineProperty"
                    && call.arguments.len() >= 2
                {
                    let target_is_exports = call.arguments[0]
                        .as_expression()
                        .is_some_and(is_exports_or_module_exports);
                    if target_is_exports {
                        self.has_cjs_markers = true;
                        if let Some(Expression::StringLiteral(lit)) = call.arguments[1].as_expression() {
                            if let Some(name) = lit.value.as_str() {
                                if is_valid_js_export_ident(name) {
                                    self.cjs_named_exports.insert(name.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_assignment_expression(&mut self, assign: &AssignmentExpression<'a>) {
        match &assign.left {
            AssignmentTarget::StaticMemberExpression(m) => {
                if let Expression::Identifier(obj) = &m.object {
                    if obj.name == "module" && m.property.name == "exports" {
                        self.has_cjs_markers = true;
                        collect_object_export_names(&assign.right, &mut self.cjs_named_exports);
                    } else if obj.name == "exports" {
                        self.has_cjs_markers = true;
                        let name = m.property.name.as_str();
                        if is_valid_js_export_ident(name) {
                            self.cjs_named_exports.insert(name.to_string());
                        }
                    }
                } else if is_module_exports_expr(&m.object) {
                    self.has_cjs_markers = true;
                    let name = m.property.name.as_str();
                    if is_valid_js_export_ident(name) {
                        self.cjs_named_exports.insert(name.to_string());
                    }
                }
            }
            AssignmentTarget::ComputedMemberExpression(m) => {
                if is_exports_or_module_exports(&m.object) {
                    self.has_cjs_markers = true;
                    if let Expression::StringLiteral(lit) = &m.expression {
                        if let Some(name) = lit.value.as_str() {
                            if is_valid_js_export_ident(name) {
                                self.cjs_named_exports.insert(name.to_string());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        walk::walk_assignment_expression(self, assign);
    }

    fn visit_static_member_expression(&mut self, m: &StaticMemberExpression<'a>) {
        if let Expression::Identifier(obj) = &m.object {
            if obj.name == "module" && m.property.name == "exports" {
                self.has_cjs_markers = true;
            }
        }
        walk::walk_static_member_expression(self, m);
    }
}

struct SpanRewriter<'r> {
    rewrites: &'r BTreeMap<String, String>,
    edits: Vec<(usize, usize, String)>,
}

impl<'r> SpanRewriter<'r> {
    fn maybe_rewrite(&mut self, lit: &StringLiteral<'_>) {
        if let Some(s) = lit.value.as_str() {
            if let Some(new_spec) = self.rewrites.get(s) {
                let start = lit.span.start as usize;
                let end = lit.span.end as usize;
                let quoted =
                    serde_json::to_string(new_spec).unwrap_or_else(|_| format!("\"{new_spec}\""));
                self.edits.push((start, end, quoted));
            }
        }
    }
}

impl<'a> Visit<'a> for SpanRewriter<'_> {
    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        self.maybe_rewrite(&it.source);
        walk::walk_import_declaration(self, it);
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        self.maybe_rewrite(&it.source);
        walk::walk_export_all_declaration(self, it);
    }

    fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
        self.maybe_rewrite(&it.source);
        walk::walk_export_from_declaration(self, it);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        if let Expression::StringLiteral(lit) = &it.source {
            self.maybe_rewrite(lit);
        }
        walk::walk_import_expression(self, it);
    }
}

fn is_module_exports_expr(expr: &Expression<'_>) -> bool {
    if let Expression::StaticMemberExpression(m) = expr {
        if let Expression::Identifier(obj) = &m.object {
            return obj.name == "module" && m.property.name == "exports";
        }
    }
    false
}

fn is_exports_or_module_exports(expr: &Expression<'_>) -> bool {
    if let Expression::Identifier(id) = expr {
        if id.name == "exports" {
            return true;
        }
    }
    is_module_exports_expr(expr)
}

fn collect_object_export_names(expr: &Expression<'_>, out: &mut BTreeSet<String>) {
    if let Expression::ObjectExpression(obj) = expr {
        for prop in &obj.properties {
            if let ObjectPropertyKind::ObjectProperty(p) = prop {
                let name = match &p.key {
                    PropertyKey::StaticIdentifier(id) => Some(id.name.as_str()),
                    PropertyKey::StringLiteral(lit) => lit.value.as_str(),
                    _ => None,
                };
                if let Some(n) = name {
                    if is_valid_js_export_ident(n) {
                        out.insert(n.to_string());
                    }
                }
            }
        }
    }
}
