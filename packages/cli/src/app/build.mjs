// Build pipeline for Rendrix applications.
//
//   project/  rendrix.json, index.html, src/**/*.{ts,tsx,js}, assets…
//      │  TypeScript compiler API: type-check, then per-module transpile to ES modules
//      ▼
//   rendrix-app/1 bundle (JSON): { html, modules{path→js}, sourceMaps{path→map}, assets{path→text|base64}, window, permissions, rendering }
//
// The runtime never sees TypeScript: every module is plain ES2022 JavaScript before it is executed.
// Bare imports are resolved here (node_modules ESM); the runtime resolves only bundle-relative ids.
// `sourceMaps` carries one TypeScript-emitted v3 map per compiled module (with `sources` rewritten
// to project-relative paths and `sourcesContent` dropped); the runtime uses them to remap error
// stacks back to TS/TSX sources. The field is additive: bundles without it still load.
//
// Scope boundary: this TypeScript compiler API pipeline is the single canonical build path for
// Rendrix applications. `AppBundle::from_directory` in the runtime loads plain JS-only directories
// (relative `.js`/`.mjs` imports and built-in modules only) directly, and delegates directories
// with TS/TSX/JSX sources, bare specifiers, non-JS/extensionless/unsupported imports, or CommonJS
// markers straight back through `rendrix build` (or rejects them with an actionable error listing
// every reason if no manifest/CLI is available).
//
// JS/TS parity contract ("same pipeline, conditional check"): `.js`/`.mjs` and `.ts`/`.tsx`
// sources go through the identical transpile + bundle path — JavaScript is never copied through
// verbatim and never skips the bundler. The only difference is the type-check gate: TypeScript is
// always type-checked, JavaScript skips type-checking by default and is only checked when the
// caller opts in with `{ checkJs: true }` (CLI: `--check-js`). `allowJs` is forced on internally
// so JS files are always part of the program; `checkJs` stays off unless requested.

import ts from 'typescript';
import path from 'node:path';
import { readFile, readdir, stat, writeFile, mkdir } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import { renderingErrors } from './rendering.mjs';
import { BuildError } from '../errors.mjs';
import { scanRefs } from '../refs.mjs';

export { BuildError };

export const BUNDLE_FORMAT = 'rendrix-app/1';
const BUILTIN_MODULES = new Set(['rendrix', 'rendrix/jsx-runtime', 'rendrix/jsx-dev-runtime']);
const SOURCE_EXT = ['.ts', '.tsx', '.mts', '.jsx', '.js', '.mjs'];
const SKIP_DIRS = new Set(['node_modules', 'dist', '.git', '.rendrix', 'target']);
const SKIP_FILES = new Set(['package.json', 'package-lock.json', 'bun.lock', 'bun.lockb', 'pnpm-lock.yaml', 'yarn.lock', 'tsconfig.json', 'rendrix.json', 'index.html']);
const MAX_ASSET = 64 * 1024 * 1024;

const posix = p => p.split(path.sep).join('/');
const isCode = f => /\.(tsx?|mts|jsx|mjs|js)$/.test(f) && !f.endsWith('.d.ts');

async function exists(p) { try { return (await stat(p)).isFile(); } catch { return false; } }

export async function loadProject(dir) {
  dir = path.resolve(dir);
  let raw;
  try { raw = JSON.parse(await readFile(path.join(dir, 'rendrix.json'), 'utf8')); }
  catch (e) { throw new BuildError(`${path.join(dir, 'rendrix.json')}: ${e.code === 'ENOENT' ? 'not found. Run this command inside a Rendrix project (or run `rendrix init`).' : e.message}`); }
  const name = raw.name;
  if (typeof name !== 'string' || !/^[A-Za-z][A-Za-z0-9_-]{0,63}$/.test(name)) throw new BuildError('rendrix.json: "name" must be 1-64 letters, digits, "-" or "_", starting with a letter');
  const mistakes = renderingErrors(raw.rendering);
  if (mistakes.length) throw new BuildError(`rendrix.json: ${mistakes.join('; ')}`);
  const win = raw.window || {};
  const size = (v, d) => (Number.isInteger(v) && v >= 100 && v <= 8192 ? v : d);
  return {
    dir, name,
    title: typeof win.title === 'string' ? win.title : name,
    width: size(win.width, 960), height: size(win.height, 640),
    entry: raw.entry || 'index.html',
    permissions: normalizePermissions(raw.permissions),
    nativeModules: raw.nativeModules,
    rendering: raw.rendering,
  };
}

function normalizePermissions(p = {}) {
  const list = v => (Array.isArray(v) ? v.map(String) : []);
  const out = {
    network: p.network === true,
    fs_read: list(p.fs_read),
    fs_write: list(p.fs_write),
    notifications: p.notifications === true,
    shortcuts: p.shortcuts === true,
    tray: p.tray === true,
  };
  if (Array.isArray(p.network_allowlist)) out.network_allowlist = list(p.network_allowlist);
  if (p.network_server === true) out.network_server = true;
  if (Array.isArray(p.env_read)) out.env_read = list(p.env_read);
  if (Array.isArray(p.env_write)) out.env_write = list(p.env_write);
  if (p.process === true) out.process = true;
  if (Array.isArray(p.process_allowlist)) out.process_allowlist = list(p.process_allowlist);
  if (p.keychain === true) out.keychain = true;
  if (p.screen_capture === true) out.screen_capture = true;
  if (p.media_capture === true) out.media_capture = true;
  if (p.background_service === true) out.background_service = true;
  if (p.db === true) out.db = true;
  if (Number.isFinite(p.max_execution_ms) && p.max_execution_ms > 0) out.max_execution_ms = Math.floor(p.max_execution_ms);
  if (Number.isFinite(p.max_memory_mb) && p.max_memory_mb > 0) out.max_memory_mb = Math.floor(p.max_memory_mb);
  if (typeof p.csp === 'string') out.csp = p.csp;
  return out;
}

// ----- module resolution ----------------------------------------------------------------------

async function resolveFile(base) {
  const candidates = [base, ...SOURCE_EXT.map(e => base + e), ...SOURCE_EXT.map(e => path.join(base, 'index' + e))];
  // `./x.js` may refer to `./x.ts` (TypeScript convention).
  const m = /\.(m?js)$/.exec(base);
  if (m) candidates.push(base.slice(0, -m[0].length) + '.ts', base.slice(0, -m[0].length) + '.tsx');
  for (const c of candidates) if (await exists(c)) return c;
  return null;
}

async function findPackageRoot(from, pkg) {
  let dir = from;
  for (;;) {
    const candidate = path.join(dir, 'node_modules', pkg);
    try { if ((await stat(candidate)).isDirectory()) return candidate; } catch { /* keep walking */ }
    const up = path.dirname(dir);
    if (up === dir) return null;
    dir = up;
  }
}

function pickExport(exp) {
  if (typeof exp === 'string') return exp;
  if (Array.isArray(exp)) { for (const x of exp) { const r = pickExport(x); if (r) return r; } return null; }
  if (exp && typeof exp === 'object') {
    for (const key of ['import', 'module', 'browser', 'default']) if (key in exp) { const r = pickExport(exp[key]); if (r) return r; }
  }
  return null;
}

async function resolveBare(spec, fromFile, projectDir) {
  const parts = spec.split('/');
  const pkgName = spec.startsWith('@') ? parts.slice(0, 2).join('/') : parts[0];
  const sub = parts.slice(spec.startsWith('@') ? 2 : 1).join('/');
  const root = await findPackageRoot(path.dirname(fromFile), pkgName) || await findPackageRoot(projectDir, pkgName);
  if (!root) throw new BuildError(`Cannot find package '${pkgName}' (imported from ${path.relative(projectDir, fromFile)}). Install it with your package manager.`);
  const pj = JSON.parse(await readFile(path.join(root, 'package.json'), 'utf8'));
  let target = null;
  if (pj.exports) {
    const key = sub ? './' + sub : '.';
    const e = typeof pj.exports === 'object' && !Array.isArray(pj.exports) && Object.keys(pj.exports).some(k => k.startsWith('.')) ? pj.exports[key] : (key === '.' ? pj.exports : null);
    target = pickExport(e);
  }
  if (!target) target = sub ? sub : (pj.module || pj.main || 'index.js');
  const file = await resolveFile(path.join(root, target));
  if (!file) throw new BuildError(`Cannot resolve '${spec}' (package entry '${target}' not found)`);
  return file;
}

// ----- compiler -------------------------------------------------------------------------------

const compilerOptions = {
  target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX, jsxImportSource: 'rendrix',
  sourceMap: true, inlineSourceMap: false, removeComments: false, verbatimModuleSyntax: false,
};

function moduleKey(projectDir, file) {
  const rel = posix(path.relative(projectDir, file));
  const base = rel.startsWith('..') ? 'external/' + posix(file).replace(/^[A-Za-z]:/, '').replace(/^\/+/, '') : rel;
  return base.replace(/\.(tsx?|mts|jsx|mjs)$/, '.js');
}

function relativeSpecifier(fromKey, toKey) {
  let r = posix(path.relative(path.posix.dirname(fromKey), toKey));
  if (!r.startsWith('.')) r = './' + r;
  return r;
}

/** Collect module specifiers (with source positions) from import/export declarations and dynamic imports. */
function collectSpecifiers(sf) {
  const out = [];
  const add = node => { if (node && ts.isStringLiteralLike(node)) out.push({ spec: node.text, start: node.getStart(sf) + 1, end: node.getEnd() - 1 }); };
  const visit = node => {
    if (ts.isImportDeclaration(node) && !(node.importClause && node.importClause.isTypeOnly)) add(node.moduleSpecifier);
    else if (ts.isExportDeclaration(node) && node.moduleSpecifier && !node.isTypeOnly) add(node.moduleSpecifier);
    else if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) add(node.arguments[0]);
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return out;
}

function formatDiagnostic(project, d) {
  const text = ts.flattenDiagnosticMessageText(d.messageText, '\n');
  if (d.file && d.start !== undefined) {
    const { line, character } = d.file.getLineAndCharacterOfPosition(d.start);
    return `${path.relative(project.dir, d.file.fileName)}:${line + 1}:${character + 1} - TS${d.code}: ${text}`;
  }
  return `TS${d.code}: ${text}`;
}

const cliRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');

/** The `rendrix` module's declarations: shipped in the package, or the repository's own. */
export function typesDir() {
  const repo = path.resolve(cliRoot, '..', 'types');
  return existsSync(path.join(repo, 'index.d.ts')) ? repo : path.join(cliRoot, 'types');
}

const TYPE_MODULES = { rendrix: 'index.d.ts', 'rendrix/jsx-runtime': 'jsx-runtime.d.ts', 'rendrix/jsx-dev-runtime': 'jsx-runtime.d.ts' };

/** Point `rendrix` imports at declarations that exist, keeping the project's own when they do. */
function rendrixPaths(paths = {}, base) {
  const out = { ...paths };
  for (const [name, file] of Object.entries(TYPE_MODULES)) {
    const own = paths[name]?.[0] && path.resolve(base, paths[name][0]);
    out[name] = [own && existsSync(own) ? own : path.join(typesDir(), file)];
  }
  return out;
}

/** Type-check the project with its tsconfig.json. Returns formatted error strings.
 *
 * JS/TS parity contract: `allowJs` is always forced on so `.js` sources are part of the program
 * and flow through the same transpile/bundle path as `.ts`; `checkJs` defaults to off so dirty
 * JavaScript passes unless the caller opts in (`{ checkJs: true }`, CLI `--check-js`). */
export async function typeCheck(project, { checkJs = false } = {}) {
  await prepareNative(project);
  const configPath = path.join(project.dir, 'tsconfig.json');
  if (!(await exists(configPath))) return [];
  // `allowJs`/`checkJs` are extended here (not just on the program) so file enumeration also
  // picks up `.js` sources: without this a `.js` file is never a rootName and `checkJs` is a no-op.
  const cfg = ts.getParsedCommandLineOfConfigFile(configPath, { allowJs: true, checkJs, noEmit: true }, { ...ts.sys, onUnRecoverableConfigFileDiagnostic: d => { throw new BuildError(formatDiagnostic(project, d)); } });
  cfg.options.paths = rendrixPaths(cfg.options.paths, cfg.options.baseUrl || cfg.options.pathsBasePath || project.dir);
  if (project.plugins?.length) {
    const { mkdir, writeFile } = await import('node:fs/promises');
    const dir = path.join(project.dir, '.rendrix', 'types');
    await mkdir(dir, { recursive: true });
    for (const [i, plugin] of project.plugins.entries()) {
      const file = path.join(dir, i + '.d.ts');
      await writeFile(file, plugin.ts);
      cfg.options.paths[plugin.m.name] = [file];
    }
  }
  const program = ts.createProgram({ rootNames: cfg.fileNames, options: { ...cfg.options, noEmit: true, allowJs: true, checkJs } });
  return ts.getPreEmitDiagnostics(program).filter(d => d.category === ts.DiagnosticCategory.Error).map(d => formatDiagnostic(project, d));
}

async function prepareNative(project, release = false) {
  if (project.nativeModules && !project.plugins) {
    const { prepare } = await import('./native.mjs');
    project.plugins = [];
    for (const [name, config] of Object.entries(project.nativeModules)) {
      const plugin = prepare(path.resolve(project.dir, config.path), release, { ...config, name, permissions: project.permissions });
      project.plugins.push(plugin);
    }
  }
}

export async function buildApp(projectDir, { typecheck = true, checkJs = false, nativeRelease = false } = {}) {
  const project = await loadProject(projectDir);
  const warnings = [];
  await prepareNative(project, nativeRelease);
  const errors = typecheck ? await typeCheck(project, { checkJs }) : [];
  if (errors.length) throw new BuildError(`Type errors in ${project.name}:\n${errors.join('\n')}`, errors);

  const htmlPath = path.join(project.dir, project.entry);
  let html;
  try { html = await readFile(htmlPath, 'utf8'); } catch { throw new BuildError(`${project.entry} not found in ${project.dir}`); }

  const compiler = createCompiler(project);
  const { modules, sourceMaps, sources } = compiler;
  html = await compiler.entryScripts(html, project.entry, warnings);

  // Assets: every other file in the project (styles, images, fonts, data).
  const assets = {};
  async function walk(dir) {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      if (entry.name.startsWith('.') || SKIP_DIRS.has(entry.name)) continue;
      const full = path.join(dir, entry.name);
      if (project.plugins?.some(plugin => path.resolve(plugin.dir) === full)) continue;
      if (entry.isDirectory()) { await walk(full); continue; }
      if (SKIP_FILES.has(entry.name) && dir === project.dir) continue;
      if (isCode(full) || entry.name.endsWith('.d.ts')) continue;
      const rel = posix(path.relative(project.dir, full));
      const info = await stat(full);
      if (info.size > MAX_ASSET) { warnings.push(`${rel} is larger than ${MAX_ASSET >> 20} MB and was skipped`); continue; }
      assets[rel] = await readAsset(full);
      sources.push(full);
    }
  }
  await walk(project.dir);
  sources.push(htmlPath, path.join(project.dir, 'rendrix.json'));

  const bundle = {
    format: BUNDLE_FORMAT, name: project.name, title: project.title, width: project.width, height: project.height,
    html, modules, sourceMaps, assets, permissions: project.permissions, rendering: project.rendering,
  };
  return { bundle, project, warnings, sources };
}

async function readAsset(file) {
  const bytes = await readFile(file);
  return /\.(css|json|txt|svg|html|md|csv|xml|glsl)$/i.test(file) ? { text: bytes.toString('utf8') } : { base64: bytes.toString('base64') };
}

/** Compiles entry files and everything they import into bundle modules. */
function createCompiler(project) {
  const modules = {};
  const nativeKeys = new Map();
  for (const [i, plugin] of (project.plugins || []).entries()) {
    const key = '__rendrix_native/' + i + '.js';
    modules[key] = plugin.js;
    nativeKeys.set(plugin.m.name, key);
  }
  const sourceMaps = {}; // bundle key → tsc source map (sources rewritten to project-relative paths)
  const compiled = new Map(); // abs file → key
  const sources = [];         // abs files that went into the bundle (for watching)

  async function compile(file) {
    if (compiled.has(file)) return compiled.get(file);
    const key = moduleKey(project.dir, file);
    compiled.set(file, key);
    sources.push(file);
    if (/\.css$/.test(file)) {
      const css = await readFile(file, 'utf8');
      modules[key + '.js'] = `const css = ${JSON.stringify(css)};\nconst s = document.createElement('style'); s.textContent = css; document.head.appendChild(s);\nexport default css;\n`;
      return key + '.js';
    }
    if (/\.json$/.test(file)) { modules[key + '.js'] = `export default ${await readFile(file, 'utf8')};\n`; return key + '.js'; }
    let source = await readFile(file, 'utf8');
    const kind = /\.tsx$/.test(file) ? ts.ScriptKind.TSX : /\.jsx$/.test(file) ? ts.ScriptKind.JSX : /\.(m?js)$/.test(file) ? ts.ScriptKind.JS : ts.ScriptKind.TS;
    const sf = ts.createSourceFile(file, source, ts.ScriptTarget.ES2022, true, kind);
    const syntax = (sf.parseDiagnostics || []).map(d => formatDiagnostic(project, { ...d, file: sf }));
    if (syntax.length) throw new BuildError(`Syntax errors:\n${syntax.join('\n')}`, syntax);

    // Resolve imports in the source, then again in the emitted JavaScript: the JSX transform
    // synthesizes a bare import the source never contained (`@jsxImportSource` → `<pkg>/jsx-runtime`,
    // or the pinned `rendrix/jsx-runtime`), and that specifier has to become a bundle path too.
    source = await rewriteSpecifiers(source, file, key, kind);
    const sourceKind = kind;
    const isTs = /\.(tsx?|mts)$/.test(file);
    const options = { ...compilerOptions };
    if (!/\.(tsx|jsx)$/.test(file)) { delete options.jsx; delete options.jsxImportSource; }
    const out = ts.transpileModule(source, { fileName: file, reportDiagnostics: true, compilerOptions: options });
    const diags = (out.diagnostics || []).filter(d => d.category === ts.DiagnosticCategory.Error).map(d => formatDiagnostic(project, d));
    if (diags.length) throw new BuildError(`Compile errors:\n${diags.join('\n')}`, diags);
    if (!isTs && /\brequire\s*\(|\bmodule\.exports\b/.test(out.outputText) && !/\bexport\b|\bimport\b/.test(out.outputText)) {
      throw new BuildError(`${path.relative(project.dir, file)} is a CommonJS module. Rendrix loads ES modules; use an ESM build of this dependency.`);
    }
    // Keep the emitted map for stack remapping, but out of the executed source: strip the
    // `sourceMappingURL` comment (the `.map` file is not shipped in the bundle) and rewrite
    // `sources` to the project-relative original path. `sourcesContent` is dropped to keep
    // bundles lean — line/column remapping needs only `mappings` + `sources`.
    let js = out.outputText.replace(/\/\/# sourceMappingURL=.*(\r?\n?)$/, '');
    if (out.sourceMapText) {
      try {
        const map = JSON.parse(out.sourceMapText);
        map.sources = [posix(path.relative(project.dir, file))];
        delete map.sourcesContent;
        delete map.file;
        delete map.sourceRoot;
        sourceMaps[key] = map;
      } catch { /* a missing map only disables remapping for this module */ }
    }
    js = await rewriteSpecifiers(js, file, key, ts.ScriptKind.JS, { bareOnly: true });
    modules[key] = js;
    return key;
  }

  /** Rewrite every import/export/`import()` specifier in `text` to a bundle-relative path.
   *
   * `bareOnly` is for the pass over emitted JavaScript, which must not revisit the relative
   * specifiers the source pass already turned into bundle paths. */
  async function rewriteSpecifiers(text, file, key, kind, { bareOnly = false } = {}) {
    const sf = ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true, kind);
    const edits = [];
    for (const imp of collectSpecifiers(sf)) {
      if (nativeKeys.has(imp.spec)) {
        edits.push({ ...imp, replacement: relativeSpecifier(key, nativeKeys.get(imp.spec)) });
        continue;
      }
      if (BUILTIN_MODULES.has(imp.spec)) continue;
      if (bareOnly && (imp.spec.startsWith('.') || path.isAbsolute(imp.spec))) continue;
      let target;
      if (/^(node:|https?:)/.test(imp.spec)) throw new BuildError(`${path.relative(project.dir, file)}: '${imp.spec}' is not available in Rendrix (no Node.js or remote module loading). Use the Web APIs or the 'rendrix' module.`);
      if (imp.spec.startsWith('.') || path.isAbsolute(imp.spec)) {
        const base = path.resolve(path.dirname(file), imp.spec);
        target = (await resolveFile(base)) || ((await exists(base)) ? base : null);
        if (!target) throw new BuildError(`${path.relative(project.dir, file)}: cannot resolve '${imp.spec}'`);
      } else {
        target = await resolveBare(imp.spec, file, project.dir);
      }
      const targetKey = await compile(target);
      edits.push({ ...imp, replacement: relativeSpecifier(key, targetKey) });
    }
    edits.sort((a, b) => b.start - a.start);
    for (const e of edits) text = text.slice(0, e.start) + e.replacement + text.slice(e.end);
    return text;
  }

  /** Compile the page's `<script src>` files and point the tags at their bundle keys. */
  async function entryScripts(html, pageName, warnings) {
    const scriptRe = /<script\b([^>]*?)\bsrc\s*=\s*("([^"]*)"|'([^']*)')([^>]*)>/gi;
    const replacements = [];
    for (const m of html.matchAll(scriptRe)) {
      const src = m[3] ?? m[4];
      if (/^[a-z]+:/i.test(src)) { warnings.push(`remote script '${src}' is not loaded`); continue; }
      const abs = path.resolve(project.dir, src.replace(/^\//, ''));
      const file = (await resolveFile(abs)) || abs;
      if (!(await exists(file))) throw new BuildError(`script '${src}' referenced from ${pageName} was not found`);
      const key = await compile(file);
      replacements.push({ from: m[0], to: m[0].replace(m[2], `"${key}"`) });
    }
    for (const r of replacements) html = html.replace(r.from, r.to);
    return html;
  }

  return { modules, sourceMaps, sources, compiled, compile, entryScripts };
}

// ----- single-file programs -------------------------------------------------------------------

/** Globals that only mean something with a page on screen. */
const UI_GLOBALS = new Set(['document', 'window', 'customElements', 'requestAnimationFrame', 'getComputedStyle', 'matchMedia', 'HTMLElement', 'Image', 'alert']);
const UI_EXPORTS = new Set(['window', 'tray', 'globalShortcut', 'dialog', 'glass']);

/** Whether a source file builds or drives a user interface, judged from the names it uses. */
export function usesUi(source, file = 'entry.ts') {
  const sf = ts.createSourceFile(file, source, ts.ScriptTarget.ES2022, true);
  const declared = new Set(), used = new Set();
  let imports = false;
  const visit = node => {
    if (ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node) || ts.isJsxFragment(node)) imports = true;
    if (ts.isImportDeclaration(node) && node.moduleSpecifier.text === 'rendrix' && !node.importClause?.isTypeOnly) {
      const named = node.importClause?.namedBindings;
      if (named && ts.isNamedImports(named) && named.elements.some(e => !e.isTypeOnly && UI_EXPORTS.has((e.propertyName || e.name).text))) imports = true;
    }
    if (ts.isTypeNode(node) || ts.isTypeOfExpression(node)) return;
    if (ts.isIdentifier(node) && UI_GLOBALS.has(node.text)) {
      const p = node.parent;
      if ((ts.isVariableDeclaration(p) || ts.isParameter(p) || ts.isFunctionDeclaration(p) || ts.isBindingElement(p) || ts.isImportSpecifier(p)) && p.name === node) declared.add(node.text);
      else if (!((ts.isPropertyAccessExpression(p) || ts.isPropertyAssignment(p)) && p.name === node)) used.add(node.text);
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return imports || [...used].some(name => !declared.has(name));
}

/** A name for app data that two files called `app.ts` do not share. */
const programName = file => {
  const stem = path.basename(file, path.extname(file)).replace(/[^A-Za-z0-9_-]/g, '-').replace(/^(?=[^A-Za-z])/, 'app-').slice(0, 50);
  return `${stem}-${createHash('sha256').update(file).digest('hex').slice(0, 8)}`;
};

async function checkFile(project, file) {
  const options = {
    ...compilerOptions, noEmit: true, strict: true, allowJs: true, checkJs: false, skipLibCheck: true, types: [],
    moduleResolution: ts.ModuleResolutionKind.Bundler, lib: ['lib.es2022.d.ts', 'lib.dom.d.ts', 'lib.dom.iterable.d.ts', 'lib.dom.asynciterable.d.ts'],
    allowImportingTsExtensions: true, paths: rendrixPaths({}, project.dir), moduleDetection: ts.ModuleDetectionKind.Force,
  };
  const program = ts.createProgram({ rootNames: [file], options });
  return ts.getPreEmitDiagnostics(program).filter(d => d.category === ts.DiagnosticCategory.Error).map(d => formatDiagnostic(project, d));
}

/**
 * Bundle one script or HTML file without a project: only what it imports or names comes along,
 * never the rest of its directory.
 */
export async function buildEntry(entryFile, { permissions = {}, typecheck = false } = {}) {
  const file = path.resolve(entryFile);
  const html = /\.html?$/i.test(file);
  const project = { dir: path.dirname(file), name: programName(file), permissions: normalizePermissions(permissions) };
  if (typecheck && !html) {
    const errors = await checkFile(project, file);
    if (errors.length) throw new BuildError(`Type errors in ${path.basename(file)}:\n${errors.join('\n')}`, errors);
  }
  const warnings = [];
  const compiler = createCompiler(project);
  const { modules, sourceMaps, sources } = compiler;
  let page;
  let ui = html;
  if (html) {
    page = await compiler.entryScripts(await readFile(file, 'utf8'), path.basename(file), warnings);
    sources.push(file);
  } else {
    const key = await compiler.compile(file);
    page = `<!doctype html><meta charset="utf-8"><body><script type="module" src="${key}"></script></body>`;
    for (const source of compiler.compiled.keys()) {
      if (!isCode(source) || source.includes(`${path.sep}node_modules${path.sep}`)) continue;
      if (usesUi(await readFile(source, 'utf8'), source)) { ui = true; break; }
    }
    ui ||= /\.(tsx|jsx)$/.test(file);
  }

  // Assets: what the page, its stylesheets and (for a UI) its string literals refer to.
  const assets = {};
  const seen = new Set();
  async function include(ref, from) {
    const full = path.resolve(from, ref);
    const rel = posix(path.relative(project.dir, full));
    if (seen.has(full) || rel.startsWith('..') || path.isAbsolute(rel) || isCode(full) || !(await exists(full))) return;
    seen.add(full);
    if ((await stat(full)).size > MAX_ASSET) { warnings.push(`${rel} is larger than ${MAX_ASSET >> 20} MB and was skipped`); return; }
    assets[rel] = await readAsset(full);
    sources.push(full);
    if (/\.css$/i.test(full)) for (const r of scanRefs('css', assets[rel].text)) await include(r, path.dirname(full));
  }
  if (html) {
    for (const r of scanRefs('html', page)) await include(r, project.dir);
    for (const r of scanRefs('css', page)) await include(r, project.dir);
  }
  if (ui) {
    for (const js of Object.values(modules)) {
      for (const m of js.matchAll(/["'`(]((?:\.\/)?[\w@][\w@./ -]*\.(?:png|jpe?g|gif|webp|svg|css|json|woff2?|ttf|otf|mp3|wav|ogg|mp4|glb|gltf|obj))["'`)]/g)) await include(m[1], project.dir);
    }
  }

  const title = path.basename(file);
  const bundle = { format: BUNDLE_FORMAT, name: project.name, title, width: 960, height: 640, html: page, modules, sourceMaps, assets, permissions: project.permissions };
  return { bundle, ui, warnings, sources };
}

export async function writeBundle(bundle, outFile) {
  await mkdir(path.dirname(outFile), { recursive: true });
  await writeFile(outFile, JSON.stringify(bundle));
  return outFile;
}

export function bundleStats(bundle) {
  const sum = o => Object.values(o).reduce((a, v) => a + (typeof v === 'string' ? v.length : v.text ? v.text.length : v.base64.length), 0);
  return { modules: Object.keys(bundle.modules).length, assets: Object.keys(bundle.assets).length, moduleBytes: sum(bundle.modules), assetBytes: sum(bundle.assets) };
}
