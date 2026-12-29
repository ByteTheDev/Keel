// Install the packed npm packages the way a user would, on a PATH with no Rust toolchain, and
// run through what a fresh machine must be able to do.
//
//   node scripts/smoke-install.mjs [--manager npm|npx|pnpm|yarn|bun] [--runtime path] [--keep]
//                                  [--no-gpu]
//
// The runtime packaged is engine/target/release's, or --runtime. `--no-gpu` skips the steps that
// render, for machines with no graphics adapter at all. Needs network access for `typescript`
// (and for the package manager itself with pnpm or yarn).
import { spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { RUNTIME_PACKAGES, packageName } from '../packages/cli/src/platforms.mjs';
import { stageRuntime } from './stage-runtime.mjs';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const argv = process.argv.slice(2);
const option = name => (argv.includes(name) ? argv[argv.indexOf(name) + 1] : undefined);
const manager = option('--manager') || 'npm';
const gpu = !argv.includes('--no-gpu');
const win = process.platform === 'win32';

const key = `${process.platform}-${process.arch}`;
const spec = RUNTIME_PACKAGES[key];
if (!spec) throw new Error(`no runtime package for ${key}`);
const source = path.resolve(option('--runtime') || path.join(repo, 'engine', 'target', 'release', spec.binary));
if (!existsSync(source)) throw new Error(`build the runtime first: ${source} is missing`);

const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'rendrix-smoke-')));
const home = path.join(root, 'home');
const prefix = path.join(root, 'prefix');
const work = path.join(root, 'work');
for (const dir of [home, prefix, work]) mkdirSync(dir);

// Only Node, npm and the system's own directories: no ~/.cargo, no Homebrew toolchains.
const nodeDir = path.dirname(process.execPath);
const systemPath = win ? [nodeDir, `${process.env.SystemRoot}\\System32`, process.env.SystemRoot] : [nodeDir, '/usr/bin', '/bin'];
const bins = win ? [prefix] : [path.join(prefix, 'bin')];
const env = {
  PATH: [...bins, ...systemPath].join(path.delimiter),
  HOME: home, USERPROFILE: home, TMPDIR: os.tmpdir(), TEMP: os.tmpdir(), TMP: os.tmpdir(),
  RENDRIX_CACHE_DIR: path.join(root, 'cache'), RENDRIX_STORAGE_DIR: path.join(root, 'data'),
  npm_config_cache: path.join(root, 'npm-cache'), npm_config_prefix: prefix,
  npm_config_fund: 'false', npm_config_audit: 'false', npm_config_update_notifier: 'false',
  ...(win ? { SystemRoot: process.env.SystemRoot, PATHEXT: process.env.PATHEXT, ComSpec: process.env.ComSpec, LOCALAPPDATA: path.join(home, 'AppData', 'Local'), APPDATA: path.join(home, 'AppData', 'Roaming') } : {}),
};
if (process.env.DISPLAY) env.DISPLAY = process.env.DISPLAY;

function run(command, args, { cwd = work, input, status = 0, extra = {} } = {}) {
  const r = spawnSync(command, args, { cwd, env: { ...env, ...extra }, input, encoding: 'utf8', shell: win, timeout: 600_000 });
  if (![status].flat().includes(r.status)) {
    throw new Error(`${command} ${args.join(' ')} exited ${r.status ?? r.signal} (expected ${[status].flat().join(' or ')})\n${r.stdout}\n${r.stderr}\n${r.error ?? ''}`);
  }
  return r;
}
const step = name => console.log(`✓ ${name}`);
const expect = (condition, message) => { if (!condition) throw new Error(message); };

try {
  expect(spawnSync(win ? 'where' : 'which', ['cargo'], { env }).status !== 0, 'cargo is on the test PATH');
  step(`clean PATH: no cargo or rustc (${key}, ${manager})`);

  // Pack copies, never the working tree: the CLI copy's optional dependency points at the
  // local runtime tarball, which is what the registry would serve after publishing.
  const packages = path.join(root, 'packages');
  const runtimeDir = path.join(packages, `runtime-${key}`);
  cpSync(path.join(repo, 'packages', `runtime-${key}`), runtimeDir, { recursive: true, filter: f => !/[\\/]bin([\\/]|$)|runtime\.json$/.test(path.relative(repo, f)) });
  stageRuntime(key, source, runtimeDir);
  const pack = dir => {
    const out = run('npm', ['pack', '--json', '--pack-destination', packages], { cwd: dir });
    const [info] = JSON.parse(out.stdout.slice(out.stdout.indexOf('[\n')));
    return { file: path.join(packages, info.filename), size: info.size, unpacked: info.unpackedSize };
  };
  const runtime = pack(runtimeDir);
  const cliDir = path.join(packages, 'cli');
  cpSync(path.join(repo, 'packages', 'cli'), cliDir, { recursive: true, filter: f => !/node_modules|[\\/]test([\\/]|$)/.test(f) });
  cpSync(path.join(repo, 'packages', 'types'), path.join(packages, 'types'), { recursive: true });
  const manifestPath = path.join(cliDir, 'package.json');
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
  manifest.optionalDependencies = { [packageName(key)]: `file:${runtime.file.split(path.sep).join('/')}` };
  writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));
  const cli = pack(cliDir);
  step(`packed: CLI ${(cli.size / 1e6).toFixed(2)} MB, runtime ${(runtime.size / 1e6).toFixed(2)} MB (${(runtime.unpacked / 1e6).toFixed(2)} MB unpacked)`);

  let rendrix = ['rendrix', []];
  const local = path.join(root, 'local');
  const started = Date.now();
  if (manager === 'npm') {
    run('npm', ['install', '-g', cli.file]);
  } else if (manager === 'npx') {
    rendrix = ['npx', ['--yes', `--package=${cli.file}`, 'rendrix']];
  } else {
    mkdirSync(local);
    writeFileSync(path.join(local, 'package.json'), JSON.stringify({ name: 'consumer', private: true, dependencies: { [manifest.name]: `file:${cli.file.split(path.sep).join('/')}` } }));
    if (manager === 'bun') {
      const bun = spawnSync(win ? 'where' : 'which', ['bun'], { encoding: 'utf8' }).stdout.split(/\r?\n/)[0];
      expect(bun, 'bun is not installed');
      run(bun, ['install'], { cwd: local });
    } else {
      // Yarn 1 (classic): the version that installs into node_modules by default.
      if (manager === 'yarn') writeFileSync(path.join(local, 'yarn.lock'), '');
      run('npx', ['--yes', manager === 'yarn' ? 'yarn@1' : 'pnpm@10', 'install', ...(manager === 'pnpm' ? [] : ['--non-interactive'])], { cwd: local });
    }
    rendrix = [path.join(local, 'node_modules', '.bin', win ? 'rendrix.cmd' : 'rendrix'), []];
  }
  const r = (args, options) => run(rendrix[0], [...rendrix[1], ...args], options);
  expect(r(['--version']).stdout.trim() === manifest.version, 'wrong --version');
  step(`installed with ${manager} in ${((Date.now() - started) / 1000).toFixed(1)} s`);

  writeFileSync(path.join(work, 'script.ts'), `
    const input: string = await rendrix.stdin.text();
    console.log(JSON.stringify({ args: rendrix.args, input, env: rendrix.env.get('SMOKE') }));
    rendrix.exit(Number(rendrix.args[0]));
    declare const rendrix: any;
  `);
  const out = r(['run', 'script.ts', '7', '--allow-env=SMOKE'], { input: 'piped', status: 7, extra: { SMOKE: 'yes' } });
  expect(out.stdout === '{"args":["7"],"input":"piped","env":"yes"}\n', `unexpected script output: ${out.stdout}${out.stderr}`);
  step('run script.ts: stdin, arguments, environment, exit code');
  writeFileSync(path.join(work, 'plain.js'), 'console.log("from js")\n');
  expect(r(['run', 'plain.js', '--headless']).stdout === 'from js\n', 'run plain.js --headless');
  step('run plain.js --headless');

  writeFileSync(path.join(work, 'page.html'), '<!doctype html><body style="margin:0;background:#c00"><h1>Hi</h1></body>');
  writeFileSync(path.join(work, 'view.tsx'), "document.body.style.background = '#00c';\ndocument.body.appendChild(<h1>Hello</h1>);\n");
  expect(r(['run', 'page.html', '--headless']).status === 0, 'run page.html --headless');
  step('run page.html --headless');
  if (gpu) {
    for (const [entry, shot] of [['page.html', 'page.png'], ['view.tsx', 'view.png']]) {
      r(['run', entry, '--headless', '--screenshot', shot, '--size', '320x200']);
      expect(statSync(path.join(work, shot)).size > 500, `${shot} is empty`);
    }
    step('run page.html and view.tsx render offscreen');
  }

  r(['init', 'app']);
  const app = path.join(work, 'app');
  r(['check'], { cwd: app });
  step('init, then check: types resolve with nothing else installed');
  r(['build'], { cwd: app });
  step('build');
  if (gpu) {
    r(['run', '--headless'], { cwd: app });
    r(['render', 'page.html', '-o', 'render.png']);
    step('run project and render');
    r(['package'], { cwd: app });
    const dist = path.join(app, 'dist');
    const packaged = process.platform === 'darwin' ? path.join(dist, 'app.app', 'Contents', 'MacOS', 'app')
      : win ? path.join(dist, 'app.exe')
      : path.join(dist, readdirSync(dist).find(n => n.startsWith('app-') && !n.endsWith('.gz')), 'bin', 'app');
    expect(existsSync(packaged), `no packaged executable at ${packaged} (${readdirSync(dist)})`);
    run(packaged, ['--headless'], { cwd: app });
    step('package, then launch the packaged executable');
  }
  // Without a GPU, doctor reports the missing adapter.
  const report = JSON.parse(r(['doctor', '--json'], { status: gpu ? 0 : [0, 1] }).stdout);
  expect(report.checks.find(c => c.id === 'runtime-integrity')?.status === 'ok', 'doctor: runtime integrity');
  step('doctor verifies the installed runtime');
  console.log(`\nclean install passed (${key}, ${manager})`);
} finally {
  if (argv.includes('--keep')) console.log(`kept ${root}`);
  else rmSync(root, { recursive: true, force: true });
}
