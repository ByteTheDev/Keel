// Run by `npm pack` / `npm publish`: the published CLI carries the `rendrix` module's type
// declarations, so that projects type-check with nothing else installed.
import { copyFileSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const cli = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const source = path.resolve(cli, '..', 'types');
const out = path.join(cli, 'types');

rmSync(out, { recursive: true, force: true });
mkdirSync(out);
for (const file of readdirSync(source)) if (file.endsWith('.d.ts')) copyFileSync(path.join(source, file), path.join(out, file));
