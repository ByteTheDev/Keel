// Put a built runtime into its npm platform package and record what was put there.
//
//   node scripts/stage-runtime.mjs <target-key> [path/to/rendrix-runtime[.exe]]
//
// Writes packages/runtime-<key>/bin/<binary> and runtime.json (version, size, SHA-256). The CLI
// refuses a package whose binary does not match. Neither file is committed.
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { RUNTIME_PACKAGES } from '../packages/cli/src/platforms.mjs';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

export function stageRuntime(key, source, packageDir = path.join(repo, 'packages', `runtime-${key}`)) {
  const spec = RUNTIME_PACKAGES[key];
  if (!spec) throw new Error(`unknown runtime target '${key}' (${Object.keys(RUNTIME_PACKAGES).join(', ')})`);
  const file = path.join(packageDir, 'bin', spec.binary);
  mkdirSync(path.dirname(file), { recursive: true });
  copyFileSync(source, file);
  chmodSync(file, 0o755);
  const bytes = readFileSync(file);
  const { version } = JSON.parse(readFileSync(path.join(packageDir, 'package.json'), 'utf8'));
  const meta = { target: key, version, size: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') };
  writeFileSync(path.join(packageDir, 'runtime.json'), JSON.stringify(meta, null, 2) + '\n');
  return meta;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [key, source] = process.argv.slice(2);
  if (!key) {
    console.error('usage: node scripts/stage-runtime.mjs <target-key> [binary]');
    process.exit(2);
  }
  const fallback = path.join(repo, 'engine', 'target', 'release', RUNTIME_PACKAGES[key]?.binary ?? 'rendrix-runtime');
  const meta = stageRuntime(key, source ? path.resolve(source) : fallback);
  console.log(`staged ${key} ${meta.version}: ${meta.size} bytes, sha256 ${meta.sha256}`);
}
