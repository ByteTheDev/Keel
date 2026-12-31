// Run a WASI Preview 1 command: node wasi.cjs program.wasm [args...]
// The program sees no host directory unless WASI_PREOPEN lists some (separated like PATH).
const fs = require('node:fs');
const { WASI } = require('node:wasi');
const path = require('node:path');
const dirs = (process.env.WASI_PREOPEN || '').split(path.delimiter).filter(Boolean);
const wasi = new WASI({
  version: 'preview1',
  args: ['program', ...process.argv.slice(3)],
  env: process.env,
  preopens: Object.fromEntries(dirs.map((d) => [d, d])),
});
const moduleBytes = fs.readFileSync(process.argv[2]);
const code = new WebAssembly.Module(moduleBytes);
const instance = new WebAssembly.Instance(code, wasi.getImportObject());
const start = process.hrtime.bigint();
process.exitCode = wasi.start(instance);
// WASI_TIME names a file for the milliseconds spent in the program itself.
if (process.env.WASI_TIME) fs.writeFileSync(process.env.WASI_TIME, String(Number(process.hrtime.bigint() - start) / 1e6));
