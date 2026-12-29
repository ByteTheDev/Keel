// Finding and checking the native runtime: platform resolution, package integrity, and what is
// said when there is no runtime to run.
import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import os from 'node:os';
import { chmodSync, mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { RUNTIME_PACKAGES, packageName, hostLibc } from '../src/platforms.mjs';
import { VERSION, hostRuntime, installedPackage, locateRuntime, missingRuntimeMessage, verifyPackage } from '../src/runtime.mjs';
import { resolveTarget } from '../src/app/target.mjs';
import { cacheDir } from '../src/cache.mjs';

const cli = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const repo = path.resolve(cli, '..', '..');
const posix = process.platform === 'win32' && 'uses a shell script as the binary';

/** A platform package on disk, with a shell script standing in for the binary. */
async function fakePackage({ version = VERSION, script = '#!/bin/sh\necho ok\n', meta = {}, omitMeta = false } = {}) {
  const { stageRuntime } = await import('../../../scripts/stage-runtime.mjs');
  const root = mkdtempSync(path.join(os.tmpdir(), 'rendrix-pkg-'));
  const dir = path.join(root, 'pkg');
  mkdirSync(dir);
  writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ name: packageName('linux-x64'), version }));
  writeFileSync(path.join(root, 'binary'), script);
  const staged = stageRuntime('linux-x64', path.join(root, 'binary'), dir);
  if (omitMeta) rmSync(path.join(dir, 'runtime.json'));
  else writeFileSync(path.join(dir, 'runtime.json'), JSON.stringify({ ...staged, ...meta }));
  const pkg = installedPackage('linux-x64', () => path.join(dir, 'package.json'));
  return { pkg, cache: path.join(root, 'cache'), remove: () => rmSync(root, { recursive: true, force: true }) };
}

test('the platform list, package manifests, CLI dependencies and release matrix agree', () => {
  const manifest = JSON.parse(readFileSync(path.join(cli, 'package.json'), 'utf8'));
  const keys = Object.keys(RUNTIME_PACKAGES).sort();
  assert.deepEqual(Object.keys(manifest.optionalDependencies).sort(), keys.map(packageName));
  assert.deepEqual(readdirSync(path.join(repo, 'packages')).filter(n => n.startsWith('runtime-')).sort(), keys.map(k => `runtime-${k}`));
  const workflow = readFileSync(path.join(repo, '.github', 'workflows', 'release.yml'), 'utf8');
  for (const [key, spec] of Object.entries(RUNTIME_PACKAGES)) {
    const pkg = JSON.parse(readFileSync(path.join(repo, 'packages', `runtime-${key}`, 'package.json'), 'utf8'));
    assert.equal(pkg.name, packageName(key));
    assert.equal(manifest.optionalDependencies[pkg.name], pkg.version, 'exact version pin');
    assert.deepEqual([pkg.os, pkg.cpu, pkg.libc?.[0]], [[spec.os], [spec.cpu], spec.libc], key);
    assert.deepEqual(pkg.files, [`bin/${spec.binary}`, 'runtime.json'], key);
    assert.equal(pkg.preferUnplugged, true, 'Yarn must unpack the binary');
    assert.match(workflow, new RegExp(`key: ${key}\\b`), key);
  }
  assert.ok(manifest.files.includes('types'), 'the published CLI carries the declarations');
});

test('only the installed platform package for the target is used', () => {
  assert.equal(installedPackage('freebsd-x64'), null);
  assert.equal(installedPackage('linux-x64', () => { throw new Error('not installed'); }), null);
  const found = installedPackage('win32-x64', () => path.join('x', 'package.json'));
  assert.equal(found.binary, path.join('x', 'bin', 'rendrix-runtime.exe'));
});

test('RENDRIX_RUNTIME wins, and a wrong one is reported rather than ignored', () => {
  const target = resolveTarget('linux-x64');
  assert.deepEqual(locateRuntime(target, { env: { RENDRIX_RUNTIME: process.execPath } }), { source: 'env', path: process.execPath });
  assert.throws(() => hostRuntime(target, { env: { RENDRIX_RUNTIME: '/no/such/runtime' } }), /RENDRIX_RUNTIME points to/);
  assert.throws(() => hostRuntime(target, { override: '/no/such/runtime' }), /--runtime/);
});

test('a missing runtime says why and what to do', () => {
  assert.match(missingRuntimeMessage({ platform: 'linux', arch: 'x64', libc: 'glibc' }), /optional dependency @renasine-studios\/rendrix-runtime-linux-x64[\s\S]*--include=optional/);
  assert.match(missingRuntimeMessage({ platform: 'linux', arch: 'x64', libc: 'musl' }), /musl[\s\S]*RENDRIX_RUNTIME/);
  assert.match(missingRuntimeMessage({ platform: 'freebsd', arch: 'x64', libc: null }), /no prebuilt runtime for freebsd-x64.*linux-x64/);
  assert.equal(hostLibc({ getReport: () => ({ header: {} }) }), process.platform === 'linux' ? 'musl' : null);
});

test('an installed runtime is checked once, then trusted until the file changes', { skip: posix }, async () => {
  const f = await fakePackage();
  try {
    chmodSync(f.pkg.binary, 0o644);
    assert.equal(verifyPackage(f.pkg, { cache: f.cache }), f.pkg.binary);
    assert.ok(statSync(f.pkg.binary).mode & 0o111, 'a lost executable bit is restored');
    assert.equal(readdirSync(path.join(f.cache, 'verified')).length, 1);
    writeFileSync(f.pkg.binary, '#!/bin/sh\necho no\n'); // same length, different bytes
    assert.throws(() => verifyPackage(f.pkg, { cache: f.cache }), /damaged \(SHA-256/);
  } finally { f.remove(); }
});

test('a version mismatch, a truncated binary and a missing record are refused', { skip: posix }, async () => {
  for (const [options, expected] of [
    [{ version: '0.0.1' }, /released together/],
    [{ meta: { size: 3 } }, /damaged \(.*expected 3/],
    [{ meta: { target: 'darwin-x64' } }, /damaged \(runtime\.json describes/],
    [{ omitMeta: true }, /incomplete/],
  ]) {
    const f = await fakePackage(options);
    try { assert.throws(() => verifyPackage(f.pkg, { cache: f.cache }), expected); } finally { f.remove(); }
  }
});

test('a runtime this system cannot load explains the missing piece', { skip: posix }, async () => {
  for (const [message, expected] of [
    ['x: error while loading shared libraries: libasound.so.2: cannot open', /libasound\.so\.2[\s\S]*apt-get install libasound2/],
    ["x: /lib/libc.so.6: version `GLIBC_2.35' not found", /glibc 2\.35/],
  ]) {
    const f = await fakePackage({ script: `#!/bin/sh\ncat >&2 <<'MSG'\n${message}\nMSG\nexit 127\n` });
    try { assert.throws(() => verifyPackage(f.pkg, { cache: f.cache }), expected); } finally { f.remove(); }
  }
});

test('the cache stays in the user\'s own directory', () => {
  assert.equal(cacheDir({ RENDRIX_CACHE_DIR: 'here' }), path.resolve('here'));
  assert.equal(cacheDir({ XDG_CACHE_HOME: '/x' }, 'linux'), path.join('/x', 'rendrix'));
  assert.ok(cacheDir({}, 'darwin').startsWith(os.homedir()));
});
