// Refuse a release binary that would not start on the oldest system we say it supports.
//
//   node scripts/check-portability.mjs <target-key> <binary>
//
// Linux: no glibc symbol newer than MAX_GLIBC. Windows: no import of the Visual C++
// redistributable, which a fresh Windows does not have. macOS: deployment target at most MAX_MACOS.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

export const MAX_GLIBC = [2, 35]; // Ubuntu 22.04, Debian 12
export const MAX_MACOS = [11, 0];

const newer = (a, b) => a[0] > b[0] || (a[0] === b[0] && a[1] > b[1]);

export function glibcRequired(bytes) {
  let max = null;
  for (const m of bytes.toString('latin1').matchAll(/GLIBC_(\d+)\.(\d+)/g)) {
    const v = [Number(m[1]), Number(m[2])];
    if (!max || newer(v, max)) max = v;
  }
  return max;
}

/** DLL names in a PE file's import table. */
export function peImports(bytes) {
  const pe = bytes.readUInt32LE(0x3c);
  if (bytes.toString('latin1', pe, pe + 4) !== 'PE\0\0') throw new Error('not a PE file');
  const sections = bytes.readUInt16LE(pe + 6);
  const optional = pe + 24;
  const table = optional + bytes.readUInt16LE(pe + 20);
  const directories = optional + (bytes.readUInt16LE(optional) === 0x20b ? 112 : 96);
  const offset = rva => {
    for (let i = 0; i < sections; i++) {
      const s = table + i * 40;
      const start = bytes.readUInt32LE(s + 12);
      if (rva >= start && rva < start + Math.max(bytes.readUInt32LE(s + 8), bytes.readUInt32LE(s + 16))) return rva - start + bytes.readUInt32LE(s + 20);
    }
    throw new Error(`PE address ${rva} is in no section`);
  };
  const names = [];
  const imports = bytes.readUInt32LE(directories + 8);
  if (!imports) return names;
  for (let at = offset(imports); bytes.readUInt32LE(at + 12); at += 20) {
    const name = offset(bytes.readUInt32LE(at + 12));
    names.push(bytes.toString('latin1', name, bytes.indexOf(0, name)));
  }
  return names;
}

/** Minimum macOS version of a thin 64-bit Mach-O file. */
export function machoMinimum(bytes) {
  if (bytes.readUInt32LE(0) !== 0xfeedfacf) throw new Error('not a 64-bit Mach-O file');
  for (let i = 0, at = 32; i < bytes.readUInt32LE(16); i++, at += bytes.readUInt32LE(at + 4)) {
    const command = bytes.readUInt32LE(at);
    const field = command === 0x32 ? at + 12 : command === 0x24 ? at + 8 : 0; // BUILD_VERSION, VERSION_MIN_MACOSX
    if (field) return [bytes.readUInt32LE(field) >>> 16, (bytes.readUInt32LE(field) >>> 8) & 0xff];
  }
  throw new Error('no minimum macOS version recorded');
}

export function checkPortability(key, bytes) {
  if (key.startsWith('linux-')) {
    const need = glibcRequired(bytes);
    if (need && newer(need, MAX_GLIBC)) return { ok: false, message: `needs glibc ${need.join('.')}; the limit is ${MAX_GLIBC.join('.')}. Build on an older distribution.` };
    return { ok: true, message: `glibc ${need ? need.join('.') : 'not required'}` };
  }
  if (key.startsWith('win32-')) {
    const imports = peImports(bytes);
    const redist = imports.filter(n => /^(vcruntime|msvcp)\d+.*\.dll$/i.test(n));
    if (redist.length) return { ok: false, message: `imports ${redist.join(', ')}. Build with RUSTFLAGS="-C target-feature=+crt-static".` };
    return { ok: true, message: `${imports.length} system DLL imports, no Visual C++ redistributable` };
  }
  const min = machoMinimum(bytes);
  if (newer(min, MAX_MACOS)) return { ok: false, message: `needs macOS ${min.join('.')}; the limit is ${MAX_MACOS.join('.')}. Set MACOSX_DEPLOYMENT_TARGET.` };
  return { ok: true, message: `macOS ${min.join('.')} or later` };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [key, file] = process.argv.slice(2);
  if (!file) {
    console.error('usage: node scripts/check-portability.mjs <target-key> <binary>');
    process.exit(2);
  }
  const result = checkPortability(key, readFileSync(file));
  console.log(`${result.ok ? 'ok' : 'FAIL'} ${key}: ${result.message}`);
  process.exit(result.ok ? 0 : 1);
}
