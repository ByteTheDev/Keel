// Per-user cache: compiled standalone programs and runtime verification stamps. What is in it
// gets executed, so it stays in the user's own directory and never in a shared temp folder.

import os from 'node:os';
import path from 'node:path';
import { mkdirSync, renameSync, writeFileSync, rmSync } from 'node:fs';

export function cacheDir(env = process.env, platform = process.platform) {
  if (env.RENDRIX_CACHE_DIR) return path.resolve(env.RENDRIX_CACHE_DIR);
  if (platform === 'win32') return path.join(env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local'), 'rendrix', 'cache');
  if (platform === 'darwin') return path.join(os.homedir(), 'Library', 'Caches', 'rendrix');
  return path.join(env.XDG_CACHE_HOME || path.join(os.homedir(), '.cache'), 'rendrix');
}

/** Write through a rename, so a concurrent reader sees the old file or the new one. */
export function writeAtomic(file, data) {
  mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  const tmp = `${file}.${process.pid}.tmp`;
  try {
    writeFileSync(tmp, data, { mode: 0o600 });
    renameSync(tmp, file);
  } finally {
    rmSync(tmp, { force: true });
  }
}
