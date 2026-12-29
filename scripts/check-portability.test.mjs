import test from 'node:test';
import assert from 'node:assert/strict';
import { checkPortability } from './check-portability.mjs';

function pe(dll) {
  const b = Buffer.alloc(0x600);
  b.writeUInt32LE(0x80, 0x3c);
  b.write('PE\0\0', 0x80, 'latin1');
  b.writeUInt16LE(1, 0x86); // one section
  b.writeUInt16LE(240, 0x94); // optional header size
  b.writeUInt16LE(0x20b, 0x98);
  b.writeUInt32LE(0x1000, 0x98 + 112 + 8); // import directory
  const section = 0x98 + 240;
  b.writeUInt32LE(0x200, section + 8);
  b.writeUInt32LE(0x1000, section + 12);
  b.writeUInt32LE(0x200, section + 16);
  b.writeUInt32LE(0x400, section + 20);
  b.writeUInt32LE(0x1040, 0x400 + 12);
  b.write(dll, 0x440, 'latin1');
  return b;
}

function macho(major, minor) {
  const b = Buffer.alloc(64);
  b.writeUInt32LE(0xfeedfacf, 0);
  b.writeUInt32LE(1, 16);
  b.writeUInt32LE(0x32, 32);
  b.writeUInt32LE(24, 36);
  b.writeUInt32LE((major << 16) | (minor << 8), 44);
  return b;
}

test('a glibc newer than the supported one is refused', () => {
  assert.equal(checkPortability('linux-x64', Buffer.from('GLIBC_2.2.5\0GLIBC_2.35\0')).ok, true);
  const bad = checkPortability('linux-arm64', Buffer.from('GLIBC_2.39\0GLIBC_2.4\0'));
  assert.equal(bad.ok, false);
  assert.match(bad.message, /glibc 2\.39/);
});

test('a Windows binary that needs the Visual C++ redistributable is refused', () => {
  assert.equal(checkPortability('win32-x64', pe('KERNEL32.dll')).ok, true);
  assert.match(checkPortability('win32-x64', pe('VCRUNTIME140.dll')).message, /VCRUNTIME140\.dll/);
});

test('a macOS deployment target above the supported one is refused', () => {
  assert.equal(checkPortability('darwin-arm64', macho(11, 0)).ok, true);
  assert.equal(checkPortability('darwin-x64', macho(14, 2)).ok, false);
});
