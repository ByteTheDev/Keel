// Startup time, resident memory and installed size of an installed `rendrix`.
//
//   node scripts/bench-startup.mjs <dir containing node_modules/@renasine-studios/rendrix> [...]
//     [--runs N] [--json]
//
// Give two install directories to compare releases. "cold" empties the CLI's compile cache before
// every run; it does not drop the operating system's file cache. Steps a release cannot do are
// reported as "n/a".
import { spawn, spawnSync, execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync, lstatSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const argv = process.argv.slice(2);
const runs = Number(argv.includes('--runs') ? argv[argv.indexOf('--runs') + 1] : 15);
const json = argv.includes('--json');
const installs = argv.filter((a, i) => !a.startsWith('--') && argv[i - 1] !== '--runs').map(d => path.resolve(d));
if (!installs.length) { console.error('usage: node scripts/bench-startup.mjs <install dir> [...] [--runs N] [--json]'); process.exit(2); }

const root = mkdtempSync(path.join(os.tmpdir(), 'rendrix-bench-'));
const cache = path.join(root, 'cache');
const env = { ...process.env, RENDRIX_CACHE_DIR: cache, RENDRIX_STORAGE_DIR: path.join(root, 'data') };
delete env.RENDRIX_RUNTIME;

writeFileSync(path.join(root, 'script.ts'), 'const n: number = 1;\nconsole.log(n);\n');
writeFileSync(path.join(root, 'idle.ts'), 'setInterval(() => {}, 1000);\n');
for (const [name, body] of [['project', "document.body.textContent = 'hi';\n"], ['idle', 'setInterval(() => {}, 1000);\n']]) {
  mkdirSync(path.join(root, name, 'src'), { recursive: true });
  writeFileSync(path.join(root, name, 'rendrix.json'), JSON.stringify({ name, window: { width: 640, height: 400 } }));
  writeFileSync(path.join(root, name, 'index.html'), '<!doctype html><body><script type="module" src="src/main.ts"></script></body>');
  writeFileSync(path.join(root, name, 'src', 'main.ts'), body);
}

function time(bin, args, { cold = false } = {}) {
  const samples = [];
  for (let i = 0; i < runs; i++) {
    if (cold) rmSync(path.join(cache, 'programs'), { recursive: true, force: true });
    const start = process.hrtime.bigint();
    const r = spawnSync(bin, args, { cwd: root, env, encoding: 'utf8' });
    if (r.status !== 0) return null;
    samples.push(Number(process.hrtime.bigint() - start) / 1e6);
  }
  samples.sort((a, b) => a - b);
  return Math.round(samples[samples.length >> 1]);
}

/** RSS in MB of a process and its descendants (POSIX only). */
function tree(pid) {
  const rows = execFileSync('ps', ['-A', '-o', 'pid=,ppid=,rss='], { encoding: 'utf8' }).trim().split('\n').map(l => l.trim().split(/\s+/).map(Number));
  const ids = new Set([pid]);
  for (let grew = true; grew;) {
    grew = false;
    for (const [id, parent] of rows) if (ids.has(parent) && !ids.has(id)) { ids.add(id); grew = true; }
  }
  const members = rows.filter(r => ids.has(r[0]));
  return { processes: members.length, mb: Math.round(members.reduce((sum, r) => sum + r[2], 0) / 102.4) / 10 };
}

async function idle(bin, args) {
  if (process.platform === 'win32') return null;
  const child = spawn(bin, args, { cwd: root, env, stdio: 'ignore', detached: true });
  await new Promise(r => setTimeout(r, 3000));
  const result = child.exitCode === null ? tree(child.pid) : null;
  try { process.kill(-child.pid, 'SIGKILL'); } catch { /* already gone */ }
  return result;
}

function size(dir) {
  let total = 0;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) total += size(p);
    else if (e.isFile()) total += lstatSync(p).size;
  }
  return total;
}

const results = [];
for (const dir of installs) {
  const bin = path.join(dir, 'node_modules', '.bin', 'rendrix');
  const modules = path.join(dir, 'node_modules');
  const scoped = path.join(modules, '@renasine-studios');
  const mb = bytes => Math.round(bytes / 1e5) / 10;
  results.push({
    install: dir,
    version: spawnSync(bin, ['--version'], { encoding: 'utf8' }).stdout.trim(),
    sizeMB: { total: mb(size(modules)), cli: mb(size(path.join(scoped, 'rendrix'))), runtime: mb(readdirSync(scoped).filter(n => n.startsWith('rendrix-runtime-')).reduce((s, n) => s + size(path.join(scoped, n)), 0)), typescript: mb(size(path.join(modules, 'typescript'))) },
    ms: {
      version: time(bin, ['--version']),
      scriptCold: time(bin, ['run', 'script.ts'], { cold: true }),
      scriptWarm: time(bin, ['run', 'script.ts']),
      projectHeadless: time(bin, ['run', 'project', '--headless']),
    },
    idle: {
      script: await idle(bin, ['run', 'idle.ts']),
      projectHeadlessGpu: await idle(bin, ['run', 'idle', '--headless', '--devtools-port', '0']),
    },
  });
}
rmSync(root, { recursive: true, force: true });

if (json) console.log(JSON.stringify(results, null, 2));
else {
  const row = (label, pick) => console.log(label.padEnd(34) + results.map(r => String(pick(r) ?? 'n/a').padStart(18)).join(''));
  row('', r => r.version);
  row('installed size, total (MB)', r => r.sizeMB.total);
  row('  CLI package', r => r.sizeMB.cli);
  row('  runtime package', r => r.sizeMB.runtime);
  row('  typescript', r => r.sizeMB.typescript);
  row('--version (ms, median)', r => r.ms.version);
  row('run script.ts, cold (ms)', r => r.ms.scriptCold);
  row('run script.ts, warm (ms)', r => r.ms.scriptWarm);
  row('run project --headless (ms)', r => r.ms.projectHeadless);
  row('idle script RSS (MB / processes)', r => r.idle.script && `${r.idle.script.mb} / ${r.idle.script.processes}`);
  row('idle headless app with GPU', r => r.idle.projectHeadlessGpu && `${r.idle.projectHeadlessGpu.mb} / ${r.idle.projectHeadlessGpu.processes}`);
}
