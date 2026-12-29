// `rendrix run <file>`: run one script or HTML file, no project needed. A command-line script goes
// straight to the runtime, which compiles it natively; TypeScript is not loaded. A program with a
// user interface (or `--typecheck`) is bundled here once and cached.

import path from 'node:path';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, statSync } from 'node:fs';
import os from 'node:os';
import { BuildError } from '../errors.mjs';
import { cacheDir, writeAtomic } from '../cache.mjs';
import { VERSION, execRuntime, hostRuntime } from '../runtime.mjs';
import { currentTarget } from './target.mjs';

export const SCRIPT_EXTENSIONS = ['.ts', '.tsx', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs'];
/** What the runtime compiles and runs by itself. */
const NATIVE_EXTENSIONS = ['.ts', '.mts', '.cts', '.js', '.mjs', '.cjs'];
/** Nothing matching this can use the UI, so the slower, exact check is not needed. */
const UI_HINT = /\b(document|window|customElements|requestAnimationFrame|getComputedStyle|matchMedia|HTMLElement|Image|alert)\b|['"]rendrix['"]/;
const ENTRY_EXTENSIONS = [...SCRIPT_EXTENSIONS, '.html', '.htm', '.rdxapp'];

const PERMISSION_FLAGS = ['--allow-read', '--allow-write', '--allow-net', '--allow-server', '--allow-env', '--allow-run', '--allow-process', '--allow-db'];
const SWITCHES = { '--headless': 'headless', '--window': 'window', '--typecheck': 'typecheck', '--no-cache': 'noCache', '--devtools': 'devtools', '--no-typecheck': null, '--check-js': 'checkJs', '--allow-all': 'allowAll', '-A': 'allowAll' };
const VALUES = ['--screenshot', '--script', '--inspect', '--size', '--scale', '--devtools-port', '--runtime'];
/** Flags that only the full headless renderer can serve. */
const RENDERED = ['--screenshot', '--script', '--inspect'];

/**
 * Split `rendrix run …` into the entry, Rendrix's own flags and the program's arguments.
 * Rendrix flags are recognised up to `--`; once the entry file is named, anything else belongs
 * to the program.
 */
export function parseRun(argv) {
  const out = { entry: null, scriptArgs: [], flags: {}, values: {}, permissions: {}, allow: [], unknown: [] };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--') { out.scriptArgs.push(...argv.slice(i + 1)); break; }
    const eq = a.startsWith('--') ? a.indexOf('=') : -1;
    const name = eq > 0 ? a.slice(0, eq) : a;
    if (PERMISSION_FLAGS.includes(name)) {
      const kind = name === '--allow-process' ? 'run' : name.slice('--allow-'.length);
      out.permissions[kind] = eq > 0 ? a.slice(eq + 1).split(',').filter(Boolean) : true;
      out.allow.push(a);
    }
    else if (Object.hasOwn(SWITCHES, a)) {
      if (SWITCHES[a]) out.flags[SWITCHES[a]] = true;
      if (SWITCHES[a] === 'allowAll') out.allow.push('--allow-all');
    }
    else if (VALUES.includes(name)) {
      const value = eq > 0 ? a.slice(eq + 1) : argv[++i];
      if (value === undefined) throw new BuildError(`${name} needs a value`);
      out.values[name] = value;
    }
    else if (out.entry === null && !a.startsWith('-')) out.entry = a;
    else if (out.entry === null) throw new BuildError(`unknown option ${a}. Try \`rendrix help\`.`);
    else { out.unknown.push(a); out.scriptArgs.push(a); }
  }
  return out;
}

/**
 * Whether `entry` names a single file to run on its own. Directories, and a project's own entry
 * page, keep the project behaviour (rendrix.json settings and permissions).
 */
export function isStandalone(entry) {
  if (!entry) return false;
  const ext = path.extname(entry).toLowerCase();
  let info;
  try { info = statSync(entry); } catch {
    if (ENTRY_EXTENSIONS.includes(ext)) throw new BuildError(`'${entry}' does not exist`);
    return false;
  }
  if (!info.isFile()) return false;
  if (!ENTRY_EXTENSIONS.includes(ext)) throw new BuildError(`rendrix run does not know '${ext || path.basename(entry)}' files (supported: ${ENTRY_EXTENSIONS.join(', ')} or a project directory)`);
  return !isProjectEntry(entry);
}

function isProjectEntry(entry) {
  if (!/\.html?$/i.test(entry)) return false;
  const file = path.resolve(entry);
  try {
    const manifest = JSON.parse(readFileSync(path.join(path.dirname(file), 'rendrix.json'), 'utf8'));
    return path.resolve(path.dirname(file), manifest.entry || 'index.html') === file;
  } catch { return false; }
}

/** `--allow-*` flags as the bundle's permission block; nothing is granted without one. */
export function permissionsFrom(granted, all = false, cwd = process.cwd()) {
  const root = path.parse(cwd).root;
  const paths = v => (v === true ? [cwd] : v.map(p => path.resolve(cwd, p)));
  const names = v => (v === true ? ['*'] : v);
  const out = {};
  // --allow-all reads everywhere but writes only within the working directory.
  const g = all ? { read: [root], write: true, net: true, env: true, run: true, db: true } : granted;
  if (g.read) out.fs_read = paths(g.read);
  if (g.write) out.fs_write = paths(g.write);
  if (g.net) {
    out.network = true;
    if (g.net === true) out.network_server = true;
    else out.network_allowlist = g.net;
  }
  if (g.server) out.network_server = true;
  if (g.db) out.db = true;
  if (g.env) { out.env_read = names(g.env); out.env_write = names(g.env); }
  if (g.run) {
    out.process = true;
    if (g.run !== true) out.process_allowlist = g.run;
  }
  if (all) { out.keychain = true; out.notifications = true; }
  return out;
}

const stamp = file => { const s = statSync(file); return [file, s.mtimeMs, s.size]; };
const unchanged = ([file, mtime, size]) => { try { const s = statSync(file); return s.mtimeMs === mtime && s.size === size; } catch { return false; } };

/**
 * The compiled bundle for `file`, from the cache when none of its inputs changed.
 * Returns `{ bundle: path, ui, cached }`.
 */
export async function prepare(file, { permissions = {}, typecheck = false, cache = true } = {}) {
  const key = createHash('sha256').update(JSON.stringify([VERSION, path.resolve(file), permissions])).digest('hex').slice(0, 32);
  const dir = path.join(cacheDir(), 'programs');
  const bundlePath = path.join(dir, `${key}.rdxapp`);
  const metaPath = path.join(dir, `${key}.json`);
  if (cache && !typecheck) {
    try {
      const meta = JSON.parse(readFileSync(metaPath, 'utf8'));
      if (existsSync(bundlePath) && meta.inputs.every(unchanged)) return { bundle: bundlePath, ui: meta.ui, cached: true };
    } catch { /* not built yet */ }
  }
  const { buildEntry } = await import('./build.mjs');
  const built = await buildEntry(file, { permissions, typecheck });
  for (const warning of built.warnings) console.warn(`warning: ${warning}`);
  const json = JSON.stringify(built.bundle);
  const meta = JSON.stringify({ ui: built.ui, inputs: [...new Set(built.sources)].map(stamp) });
  try {
    writeAtomic(bundlePath, json);
    writeAtomic(metaPath, meta);
    return { bundle: bundlePath, ui: built.ui, cached: false };
  } catch {
    // No writable cache (a sandbox, a read-only home): a private temporary directory, not reused.
    const tmp = path.join(mkdtempSync(path.join(os.tmpdir(), 'rendrix-run-')), 'program.rdxapp');
    writeAtomic(tmp, json);
    return { bundle: tmp, ui: built.ui, cached: false };
  }
}

/** The runtime command for a program, given what it needs and what was asked for. */
export function runtimeArgs(bundle, { ui, html }, { flags, values, scriptArgs }) {
  const rendered = RENDERED.some(f => values[f] !== undefined);
  const windowed = !flags.headless && (flags.window || flags.devtools || values['--devtools-port'] !== undefined || ui || html);
  const args = [rendered || windowed ? 'run' : 'script', bundle];
  if (rendered || windowed) {
    if (flags.headless) args.push('--headless');
    if (flags.devtools) args.push('--devtools');
    for (const name of [...RENDERED, '--size', '--scale', '--devtools-port']) if (values[name] !== undefined) args.push(name, values[name]);
  }
  if (scriptArgs.length) args.push('--', ...scriptArgs);
  return args;
}

/** Whether the runtime can compile and run `file` by itself: a script with no user interface. */
export async function runsNatively(file, { flags, values }) {
  if (!NATIVE_EXTENSIONS.includes(path.extname(file).toLowerCase())) return false;
  if (flags.window || flags.devtools || flags.typecheck || flags.checkJs || values['--devtools-port'] !== undefined) return false;
  if (RENDERED.some(f => values[f] !== undefined)) return false;
  const source = readFileSync(file, 'utf8');
  if (!UI_HINT.test(source)) return true;
  const { usesUi } = await import('./build.mjs');
  return !usesUi(source, file);
}

export function nativeArgs(file, { flags, allow, scriptArgs }) {
  return ['script', file, ...allow, ...(flags.noCache ? ['--no-cache'] : []), ...(scriptArgs.length ? ['--', ...scriptArgs] : [])];
}

export async function runFile(request) {
  const file = path.resolve(request.entry);
  if (request.flags.headless && request.flags.window) throw new BuildError('--headless and --window contradict each other');
  // Check the runtime first: a broken install should say so before anything is compiled.
  const runtime = hostRuntime(currentTarget(), { override: request.values['--runtime'] });
  if (/\.rdxapp$/i.test(file)) {
    if (Object.keys(request.permissions).length || request.flags.allowAll) throw new BuildError('a built .rdxapp carries its own permissions; --allow-* does not apply');
    return execRuntime(runtime, runtimeArgs(file, { ui: true, html: false }, request));
  }
  if (await runsNatively(file, request)) return execRuntime(runtime, nativeArgs(file, request));
  const permissions = permissionsFrom(request.permissions, request.flags.allowAll);
  const built = await prepare(file, { permissions, typecheck: request.flags.typecheck || request.flags.checkJs, cache: !request.flags.noCache });
  return execRuntime(runtime, runtimeArgs(built.bundle, { ui: built.ui, html: /\.html?$/i.test(file) }, request));
}
