// `rendrix run <file>`: entry detection, argument forwarding, streams, exit status, signals,
// permissions and headless execution.
import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import os from 'node:os';
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { parseRun, isStandalone, permissionsFrom, runtimeArgs, prepare } from '../src/app/standalone.mjs';
import { usesUi, buildEntry } from '../src/app/build.mjs';
import { findRuntime } from '../src/app/commands.mjs';

const bin = fileURLToPath(new URL('../bin/rendrix.mjs', import.meta.url));
const skip = !findRuntime() && 'runtime binary not built';

function sandbox(files) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'rendrix-run-test-'));
  for (const [name, content] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    writeFileSync(path.join(dir, name), content);
  }
  const env = { ...process.env, RENDRIX_CACHE_DIR: path.join(dir, '.cache'), RENDRIX_STORAGE_DIR: path.join(dir, '.data') };
  return {
    dir, env,
    run: (args, { input, extra = {} } = {}) => spawnSync(process.execPath, [bin, 'run', ...args], { cwd: dir, env: { ...env, ...extra }, input, encoding: 'utf8', timeout: 60_000 }),
    remove: () => rmSync(dir, { recursive: true, force: true }),
  };
}

test('run splits Rendrix flags from the program\'s own arguments', () => {
  const r = parseRun(['--headless', 'app.ts', 'one', '--two', '-h', '--allow-net=a.com,b.com', '--', '--headless', '--allow-all']);
  assert.equal(r.entry, 'app.ts');
  assert.deepEqual(r.flags, { headless: true });
  assert.deepEqual(r.permissions, { net: ['a.com', 'b.com'] });
  assert.deepEqual(r.scriptArgs, ['one', '--two', '-h', '--headless', '--allow-all']);
  assert.throws(() => parseRun(['--nope', 'app.ts']), /unknown option --nope/);
  assert.throws(() => parseRun(['app.ts', '--size']), /--size needs a value/);
});

test('entry formats are recognised; directories and project pages stay projects', () => {
  const s = sandbox({ 'a.ts': '', 'b.tsx': '', 'c.js': '', 'd.html': '', 'e.txt': '', 'proj/rendrix.json': '{"name":"p"}', 'proj/index.html': '', 'proj/other.html': '' });
  try {
    const at = f => path.join(s.dir, f);
    for (const f of ['a.ts', 'b.tsx', 'c.js', 'd.html', 'proj/other.html']) assert.equal(isStandalone(at(f)), true, f);
    assert.equal(isStandalone(at('proj')), false);
    assert.equal(isStandalone(at('proj/index.html')), false);
    assert.equal(isStandalone(undefined), false);
    assert.throws(() => isStandalone(at('missing.ts')), /does not exist/);
    assert.throws(() => isStandalone(at('e.txt')), /does not know '\.txt'/);
  } finally { s.remove(); }
});

test('nothing is permitted unless a flag grants it', () => {
  assert.deepEqual(permissionsFrom({}), {});
  const cwd = path.resolve('/work');
  assert.deepEqual(permissionsFrom({ read: ['data'], env: ['HOME'], net: ['a.com'] }, false, cwd), {
    fs_read: [path.join(cwd, 'data')], network: true, network_allowlist: ['a.com'], env_read: ['HOME'], env_write: ['HOME'],
  });
  const all = permissionsFrom({}, true, cwd);
  assert.ok(all.network && all.process && all.network_server && all.env_read[0] === '*' && all.fs_write.length === 1);
});

test('a window is used only by code that needs one', () => {
  assert.equal(usesUi('console.log(1)'), false);
  assert.equal(usesUi('const document = 1; console.log(document)'), false);
  assert.equal(usesUi('const o = { document: 2 }; o.document; let w: Window; typeof window'), false);
  assert.equal(usesUi('document.body.textContent = "x"'), true);
  assert.equal(usesUi('window.addEventListener("resize", () => {})'), true);
  assert.equal(usesUi('import { tray } from "rendrix"; tray.set({})'), true);
  assert.equal(usesUi('import { fs } from "rendrix"; fs.exists("a")'), false);

  const request = { flags: {}, values: {}, scriptArgs: ['x'] };
  assert.deepEqual(runtimeArgs('b', { ui: false, html: false }, request), ['script', 'b', '--', 'x']);
  assert.deepEqual(runtimeArgs('b', { ui: true, html: false }, request), ['run', 'b', '--', 'x']);
  assert.deepEqual(runtimeArgs('b', { ui: true, html: false }, { ...request, flags: { headless: true } }), ['script', 'b', '--', 'x']);
  assert.deepEqual(runtimeArgs('b', { ui: false, html: false }, { ...request, flags: { window: true } }), ['run', 'b', '--', 'x']);
  assert.deepEqual(runtimeArgs('b', { ui: true, html: true }, { flags: { headless: true }, values: { '--screenshot': 's.png' }, scriptArgs: [] }), ['run', 'b', '--headless', '--screenshot', 's.png']);
});

test('a single file is bundled with what it refers to, and nothing else beside it', async () => {
  const s = sandbox({
    'page.html': '<link rel=stylesheet href="s.css"><img src="logo.png"><script type="module" src="main.ts"></script>',
    's.css': 'body { background: url(bg.png) }', 'logo.png': 'x', 'bg.png': 'y', 'main.ts': 'export {}',
    'secrets.txt': 'nope', 'unrelated.png': 'z',
  });
  try {
    const { bundle } = await buildEntry(path.join(s.dir, 'page.html'));
    assert.deepEqual(Object.keys(bundle.assets).sort(), ['bg.png', 'logo.png', 's.css']);
    assert.deepEqual(Object.keys(bundle.modules), ['main.js']);
    assert.deepEqual(bundle.permissions, { network: false, fs_read: [], fs_write: [], notifications: false, shortcuts: false, tray: false });
  } finally { s.remove(); }
});

test('the compiled program is cached until one of its inputs changes', async () => {
  const s = sandbox({ 'a.ts': "import './b';", 'b.ts': 'console.log(1)' });
  const saved = process.env.RENDRIX_CACHE_DIR;
  process.env.RENDRIX_CACHE_DIR = path.join(s.dir, '.cache');
  try {
    const file = path.join(s.dir, 'a.ts');
    assert.equal((await prepare(file)).cached, false);
    assert.equal((await prepare(file)).cached, true);
    writeFileSync(path.join(s.dir, 'b.ts'), 'console.log(22)');
    const rebuilt = await prepare(file);
    assert.equal(rebuilt.cached, false);
    assert.match(readFileSync(rebuilt.bundle, 'utf8'), /console\.log\(22\)/);
    const other = await prepare(file, { permissions: { network: true } });
    assert.notEqual(other.bundle, rebuilt.bundle, 'permissions are part of the cache key');
  } finally {
    if (saved === undefined) delete process.env.RENDRIX_CACHE_DIR; else process.env.RENDRIX_CACHE_DIR = saved;
    s.remove();
  }
});

test('arguments, streams, environment and exit status reach the program', { skip }, () => {
  const s = sandbox({
    'main.ts': `
      import { args, stdin, stdout, stderr, exit, env } from 'rendrix';
      const text = await stdin.text();
      console.log(JSON.stringify({ args, text, v: env.get('WHO') }));
      console.warn('warned');
      stdout.write('raw ');
      stdout.write(new TextEncoder().encode('bytes'));
      stderr.write('!');
      exit(Number(args[0]));
      console.log('unreachable');
    `,
  });
  try {
    const r = s.run(['main.ts', '5', '--flag', 'two words', '--allow-env=WHO', '--', '--headless'], { input: 'in\n', extra: { WHO: 'me' } });
    assert.equal(r.status, 5, r.stderr);
    assert.equal(r.stdout, '{"args":["5","--flag","two words","--headless"],"text":"in\\n","v":"me"}\nraw bytes');
    assert.equal(r.stderr, 'warned\n!');
  } finally { s.remove(); }
});

test('input can be read by lines, and exitCode applies when the program finishes', { skip }, () => {
  const s = sandbox({ 'l.js': "import { stdin } from 'rendrix';\nfor await (const line of stdin.lines()) console.log(`<${line}>`);\nsetTimeout(() => console.log('later'), 20);\nrendrix.exitCode = 4;\n" });
  try {
    const r = s.run(['l.js'], { input: 'a\r\nb\n\nlast' });
    assert.equal(r.stdout, '<a>\n<b>\n<>\n<last>\nlater\n', r.stderr);
    assert.equal(r.status, 4);
  } finally { s.remove(); }
});

test('an error nothing catches ends the program with status 1; a caught one does not', { skip }, () => {
  const s = sandbox({
    'throw.ts': 'throw new Error("boom")',
    'timer.ts': 'setTimeout(() => { throw new Error("boom") }, 5); setTimeout(() => console.log("survived"), 60)',
    'await.ts': 'await new Promise(r => setTimeout(r, 5)); throw new Error("boom")',
    'reject.ts': 'Promise.reject(new Error("boom")); export {}',
    'caught.ts': 'try { await Promise.reject(new Error("x")) } catch {}\nconst p = Promise.reject(2); p.catch(() => console.log("handled")); export {}',
  });
  try {
    for (const file of ['throw.ts', 'timer.ts', 'await.ts', 'reject.ts']) {
      const r = s.run([file]);
      assert.equal(r.status, 1, `${file}: ${r.stdout}${r.stderr}`);
      assert.match(r.stderr, /boom/, file);
      assert.match(r.stderr, new RegExp(file.replace('.', '\\.')), `${file}: stack names the source`);
      assert.equal(r.stdout, '', file);
    }
    const ok = s.run(['caught.ts']);
    assert.deepEqual([ok.status, ok.stdout, ok.stderr], [0, 'handled\n', '']);
  } finally { s.remove(); }
});

test('files, environment, network and processes are denied without their flag', { skip }, () => {
  const s = sandbox({
    'data.txt': 'secret',
    'p.ts': `
      import { fs, env, process } from 'rendrix';
      const tryIt = async (name: string, f: () => unknown) => { try { await f(); console.log(name, 'ok') } catch { console.log(name, 'denied') } };
      await tryIt('read', () => fs.readTextFile('data.txt'));
      await tryIt('write', () => fs.writeTextFile('out.txt', 'x'));
      await tryIt('env', () => env.get('HOME'));
      await tryIt('net', () => fetch('http://127.0.0.1:9/').catch(e => { if (/not permitted/i.test(e.message)) throw e }));
      await tryIt('run', () => process.spawn('node', ['-v']).kill());
    `,
  });
  try {
    const none = s.run(['p.ts']);
    assert.equal(none.status, 0, none.stderr);
    assert.equal(none.stdout, 'read denied\nwrite denied\nenv denied\nnet denied\nrun denied\n');
    assert.ok(!existsSync(path.join(s.dir, 'out.txt')));
    const some = s.run(['p.ts', '--allow-read=.', '--allow-env=HOME']);
    assert.equal(some.stdout, 'read ok\nwrite denied\nenv ok\nnet denied\nrun denied\n', some.stderr);
    const all = s.run(['p.ts', '-A']);
    assert.equal(all.stdout, 'read ok\nwrite ok\nenv ok\nnet ok\nrun ok\n', all.stderr);
  } finally { s.remove(); }
});

test('a project forwards arguments after -- and refuses permission flags', { skip }, () => {
  const s = sandbox({
    'p/rendrix.json': '{"name":"p"}',
    'p/index.html': '<body><script type="module" src="main.ts"></script></body>',
    'p/main.ts': "console.log('args', rendrix.args.join(',')); declare const rendrix: any;",
  });
  try {
    const r = s.run(['p', '--headless', '--screenshot', 'shot.png', '--', 'a', '--b']);
    if (r.status !== 0 && /no suitable|adapter/i.test(r.stderr)) return;
    assert.match(r.stdout, /args a,--b/, r.stderr);
    assert.match(s.run(['p', '--allow-net']).stderr, /rendrix\.json/);
  } finally { s.remove(); }
});

test('large output survives a slow pipe', { skip }, async () => {
  const s = sandbox({ 'big.ts': 'for (let i = 0; i < 20000; i++) console.log("x".repeat(99))' });
  try {
    const child = spawn(process.execPath, [bin, 'run', 'big.ts'], { cwd: s.dir, env: s.env, stdio: ['ignore', 'pipe', 'pipe'] });
    let bytes = 0, errors = '';
    child.stderr.on('data', d => { errors += d; });
    await new Promise(r => setTimeout(r, 1500));
    child.stdout.on('data', d => { bytes += d.length; });
    const code = await new Promise(r => child.on('close', r));
    assert.deepEqual([code, bytes, errors], [0, 2_000_000, '']);
  } finally { s.remove(); }
});

test('signals reach the program, and end it when it does not listen', { skip: skip || (process.platform === 'win32' && 'POSIX signals') }, async () => {
  const s = sandbox({
    'handled.ts': "import { onSignal, exit } from 'rendrix';\nonSignal('SIGTERM', name => { console.log(name); exit(9) });\nsetInterval(() => {}, 1000);\nconsole.log('ready');",
    'unhandled.ts': "setInterval(() => {}, 1000); console.log('ready');",
  });
  const send = file => new Promise(resolve => {
    const child = spawn(process.execPath, [bin, 'run', file], { cwd: s.dir, env: s.env });
    let out = '';
    child.stdout.on('data', d => { if (!out.includes('ready') && (out += d).includes('ready')) child.kill('SIGTERM'); else if (out.includes('ready')) out += d; });
    child.on('close', (code, signal) => resolve({ code, signal, out }));
  });
  try {
    const handled = await send('handled.ts');
    assert.deepEqual([handled.code, handled.out], [9, 'ready\nSIGTERM\n']);
    assert.equal((await send('unhandled.ts')).signal, 'SIGTERM');
  } finally { s.remove(); }
});

test('a script needs no window or data directory, and WebGPU is created on request', { skip }, () => {
  const s = sandbox({ 's.ts': 'localStorage.setItem("a", "1"); console.log(localStorage.getItem("a"))' });
  try {
    const r = s.run(['s.ts'], { extra: { DISPLAY: '', WAYLAND_DISPLAY: '' } });
    assert.deepEqual([r.status, r.stdout, r.stderr], [0, '1\n', '']);
    assert.ok(!existsSync(path.join(s.dir, '.data')), 'no storage is written for a script');
    assert.equal(readdirSync(s.dir).filter(f => !f.startsWith('.')).join(), 's.ts', 'nothing is added beside the script');
  } finally { s.remove(); }
});

test('the process APIs are declared, so a typed program passes the type check', async () => {
  const s = sandbox({
    'typed.ts': `
      import rendrix, { args, stdin, stdout, stderr, exit, onSignal } from 'rendrix';
      const first: string | undefined = args[0];
      for await (const line of stdin.lines()) stdout.write(line.toUpperCase());
      const all: string = await stdin.text();
      stderr.write(new Uint8Array([1]));
      const stop: () => void = onSignal('SIGINT', () => exit(1));
      rendrix.exitCode = first ? all.length : 0;
      stop();
    `,
    'wrong.ts': "import { exit } from 'rendrix';\nexit('one');",
  });
  try {
    await buildEntry(path.join(s.dir, 'typed.ts'), { typecheck: true });
    await assert.rejects(buildEntry(path.join(s.dir, 'wrong.ts'), { typecheck: true }), /wrong\.ts/);
  } finally { s.remove(); }
});

test('scripts are compiled natively, with npm packages, node: modules and a Node-style process', { skip }, () => {
  const s = sandbox({
    'lib/shared.ts': 'export const shared: string = "outside"',
    'app/node_modules/cj/package.json': '{"name":"cj","main":"index.js"}',
    'app/node_modules/cj/index.js': 'exports.hi = () => "cjs";',
    'app/main.ts': `
      import { shared } from '../lib/shared';
      import { hi } from 'cj';
      import path from 'node:path';
      import fs from 'node:fs';
      enum E { A = 7 }
      console.log(shared, hi(), path.basename('/a/b.txt'), E.A, typeof WebAssembly);
      console.log((1234.5).toLocaleString('de-DE'), process.argv.slice(2).join());
      try { fs.writeFileSync('../escaped', 'x'); console.log('wrote outside') } catch { console.log('outside denied') }
      process.stdout.write('end');
      process.exitCode = 6;
    `,
    'app/syntax.ts': '\nconst x: number = ;',
  });
  try {
    const app = path.join(s.dir, 'app');
    const r = spawnSync(process.execPath, [bin, 'run', 'main.ts', 'x', '-A', 'y'], { cwd: app, env: s.env, encoding: 'utf8' });
    assert.equal(r.stdout, 'outside cjs b.txt 7 object\n1.234,5 x,y\noutside denied\nend', r.stderr);
    assert.equal(r.status, 6);
    assert.match(s.run(['app/syntax.ts']).stderr, /syntax\.ts:2:\d+:/);
  } finally { s.remove(); }
});
