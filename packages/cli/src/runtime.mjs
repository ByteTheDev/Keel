// Finding, checking and starting the native runtime. This module is on the path of every
// `rendrix run`, so it imports nothing heavy.

import path from 'node:path';
import { createRequire } from 'node:module';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { accessSync, chmodSync, constants, existsSync, readFileSync, statSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { BuildError } from './errors.mjs';
import { RUNTIME_PACKAGES, packageName, hostLibc } from './platforms.mjs';
import { cacheDir, writeAtomic } from './cache.mjs';

const require = createRequire(import.meta.url);
const cliRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = path.resolve(cliRoot, '..', '..');
export const VERSION = require('../package.json').version;

/** `rendrix` running from a clone of its own repository, where locally built runtimes apply. */
export const inSourceCheckout = () => existsSync(path.join(repoRoot, 'engine', 'Cargo.toml'));

/** The platform package installed alongside the CLI for `key`, or `null`. */
export function installedPackage(key, resolve = require.resolve) {
  if (!RUNTIME_PACKAGES[key]) return null;
  let manifest;
  try { manifest = resolve(`${packageName(key)}/package.json`); } catch { return null; }
  const dir = path.dirname(manifest);
  return { key, dir, manifest, binary: path.join(dir, 'bin', RUNTIME_PACKAGES[key].binary) };
}

/**
 * Where the desktop runtime for `target` comes from, first match wins: `RENDRIX_RUNTIME`, a
 * source checkout's build (host only), the installed platform package, `RENDRIX_HOME`.
 */
export function locateRuntime(target, { cross = false, env = process.env, resolve = require.resolve } = {}) {
  const binary = 'rendrix-runtime' + target.exe;
  const checkout = !cross && inSourceCheckout();
  const candidates = [
    env.RENDRIX_RUNTIME && { source: 'env', path: env.RENDRIX_RUNTIME },
    checkout && { source: 'checkout', path: path.join(repoRoot, 'engine', 'target', 'release', binary) },
    checkout && { source: 'checkout', path: path.join(repoRoot, 'engine', 'target', 'debug', binary) },
    (() => { const p = installedPackage(target.key, resolve); return p && { source: 'package', path: p.binary, package: p }; })(),
    env.RENDRIX_HOME && { source: 'home', path: path.join(env.RENDRIX_HOME, 'runtime', target.key, binary) },
  ].filter(Boolean);
  return candidates.find(c => existsSync(c.path)) || null;
}

const REINSTALL = `npm install -g @renasine-studios/rendrix@${VERSION} --include=optional`;

/** Why there is no runtime for this machine, and what to do about it. */
export function missingRuntimeMessage({ platform = process.platform, arch = process.arch, libc = hostLibc() } = {}) {
  const key = `${platform}-${arch}`;
  const supported = Object.keys(RUNTIME_PACKAGES).join(', ');
  const own = 'Alternatively, build the runtime from source and set RENDRIX_RUNTIME to it (see docs/BUILDING.md).';
  if (!RUNTIME_PACKAGES[key]) return `Rendrix has no prebuilt runtime for ${key}. Prebuilt: ${supported}. ${own}`;
  if (libc === 'musl') return `Rendrix's Linux runtime needs glibc, and this system uses musl (Alpine and similar). Use a glibc distribution such as Debian or Ubuntu. ${own}`;
  return [
    `The Rendrix runtime for ${key} is not installed.`,
    `It comes from the optional dependency ${packageName(key)}, which is skipped by --omit=optional or --no-optional,`,
    'and is wrong if node_modules was copied from another machine. Reinstall with:',
    `  ${REINSTALL}`,
  ].join('\n');
}

function loadFailureHint(stderr) {
  const lib = /error while loading shared libraries: ([^:]+)/.exec(stderr)?.[1];
  if (lib) return `The runtime needs ${lib}, which this system does not have. On Debian or Ubuntu: sudo apt-get install libasound2 libudev1 libstdc++6 (libasound2t64 on newer releases). On Fedora: sudo dnf install alsa-lib systemd-libs libstdc++.`;
  if (/GLIBC(XX)?_[0-9.]+' not found/.test(stderr)) return 'This system\'s C library is older than the runtime needs (glibc 2.35: Ubuntu 22.04, Debian 12 or newer).';
  return 'The runtime could not start on this system.';
}

/**
 * Check an installed platform package before running it: its version matches this CLI, the
 * binary is the one the release built, and this system can load it. The hash and the load test
 * run once per installed file; later launches only stat it.
 */
export function verifyPackage(pkg, { version = VERSION, cache = cacheDir(), load = true, force = false } = {}) {
  const installed = JSON.parse(readFileSync(pkg.manifest, 'utf8')).version;
  if (installed !== version) {
    throw new BuildError(`rendrix ${version} found ${packageName(pkg.key)} ${installed}. The two are released together; reinstall with:\n  ${REINSTALL}`);
  }
  let meta;
  try { meta = JSON.parse(readFileSync(path.join(pkg.dir, 'runtime.json'), 'utf8')); }
  catch { throw new BuildError(`${packageName(pkg.key)} is incomplete (no runtime.json). Reinstall with:\n  ${REINSTALL}`); }
  const info = statSync(pkg.binary);
  const corrupt = what => new BuildError(`${pkg.binary} is damaged (${what}). Reinstall with:\n  ${REINSTALL}`);
  if (meta.target !== pkg.key || meta.version !== version) throw corrupt(`runtime.json describes ${meta.target} ${meta.version}`);
  if (info.size !== meta.size) throw corrupt(`${info.size} bytes, expected ${meta.size}`);

  const stamp = path.join(cache, 'verified', createHash('sha256').update(pkg.binary).digest('hex').slice(0, 32));
  const seen = `${version}:${meta.sha256}:${info.size}:${info.mtimeMs}`;
  if (!force) { try { if (readFileSync(stamp, 'utf8') === seen) return pkg.binary; } catch { /* not verified yet */ } }

  const actual = createHash('sha256').update(readFileSync(pkg.binary)).digest('hex');
  if (actual !== meta.sha256) throw corrupt('SHA-256 does not match the released binary');
  if (process.platform !== 'win32') {
    // Some package managers drop the executable bit while unpacking.
    try { accessSync(pkg.binary, constants.X_OK); } catch { try { chmodSync(pkg.binary, 0o755); } catch { throw corrupt('not executable and its mode cannot be changed'); } }
  }
  if (load) {
    const probe = spawnSync(pkg.binary, ['--version'], { encoding: 'utf8' });
    if (probe.error || probe.status !== 0) {
      const detail = (probe.stderr || probe.error?.message || `exit ${probe.status}`).trim();
      throw new BuildError(`${loadFailureHint(detail)}\n  ${detail}`);
    }
  }
  try { writeAtomic(stamp, seen); } catch { /* a read-only cache only means verifying again */ }
  return pkg.binary;
}

/** The runtime to run on this machine, verified; throws an actionable error otherwise. */
export function hostRuntime(target, { override, env = process.env } = {}) {
  if (override) {
    if (!existsSync(override)) throw new BuildError(`--runtime ${override} does not exist`);
    return path.resolve(override);
  }
  if (env.RENDRIX_RUNTIME && !existsSync(env.RENDRIX_RUNTIME)) throw new BuildError(`RENDRIX_RUNTIME points to '${env.RENDRIX_RUNTIME}', which does not exist. Unset it or point it at a rendrix-runtime executable.`);
  const found = locateRuntime(target, { env });
  if (!found) {
    throw new BuildError(inSourceCheckout()
      ? 'The Rendrix runtime is not built. Run `cargo build --release -p rendrix-runtime --manifest-path engine/Cargo.toml`, or set RENDRIX_RUNTIME.'
      : missingRuntimeMessage());
  }
  return found.source === 'package' ? verifyPackage(found.package) : path.resolve(found.path);
}

/** Node can replace itself with the runtime, leaving no parent process behind. */
export const canReplaceProcess = () => typeof process.execve === 'function' && process.platform !== 'win32' && !process.versions.bun && !process.env.RENDRIX_NO_EXEC;

const flush = stream => new Promise(resolve => { if (stream.writableLength) stream.write('', resolve); else resolve(); });

/**
 * Run the program as if it had been started directly: same streams, environment, signals and
 * exit status. Where Node has `execve` this does not return.
 */
export async function execRuntime(file, args) {
  if (canReplaceProcess()) {
    accessSync(file, constants.X_OK);
    await Promise.all([flush(process.stdout), flush(process.stderr)]);
    const emitWarning = process.emitWarning;
    process.emitWarning = () => {}; // `execve` announces itself as experimental
    try { process.execve(file, [file, ...args], { ...process.env }); }
    finally { process.emitWarning = emitWarning; }
  }
  return new Promise((resolve, reject) => {
    const child = spawn(file, args, { stdio: 'inherit' });
    const handlers = new Map();
    for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
      // A terminal sends Ctrl+C to the whole process group, so the child already has it.
      const handler = () => { if (!(signal === 'SIGINT' && process.stdin.isTTY)) child.kill(signal); };
      handlers.set(signal, handler);
      process.on(signal, handler);
    }
    const restore = () => { for (const [signal, handler] of handlers) process.off(signal, handler); };
    child.on('error', e => { restore(); reject(new BuildError(`could not start ${file}: ${e.message}`)); });
    child.on('exit', (code, signal) => {
      restore();
      if (signal) { process.kill(process.pid, signal); setTimeout(() => resolve(1), 100); } else resolve(code ?? 1);
    });
  });
}
