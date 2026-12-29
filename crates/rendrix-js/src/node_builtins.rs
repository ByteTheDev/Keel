//! Compatible implementations of commonly used Node.js built-in modules (`node:*`).
//!
//! Architecture:
//! - Zero Node.js embedding: every module is pure JavaScript backed by Rendrix's own
//!   native Rust operations (`rendrix.fs`, `rendrix.net`, `rendrix.http`, `rendrix.sys`,
//!   `rendrix.env`, `rendrix.process`, `crypto`, `CompressionStream`, etc.).
//! - All capability-gated operations preserve Rendrix's permission model identically.
//! - Registered lazily or at module-map setup via [`register_node_builtins`].

use crate::engine_trait::JsEngine;

/// Register all supported `node:*` built-in ES modules in `js`.
pub fn register_node_builtins(js: &mut dyn JsEngine) {
    js.add_module("node:path", MOD_PATH.to_string());
    js.add_module("node:path/posix", MOD_PATH.to_string());
    js.add_module("node:path/win32", MOD_PATH_WIN32.to_string());
    js.add_module("node:url", MOD_URL.to_string());
    js.add_module("node:events", MOD_EVENTS.to_string());
    js.add_module("node:buffer", MOD_BUFFER.to_string());
    js.add_module("node:util", MOD_UTIL.to_string());
    js.add_module("node:assert", MOD_ASSERT.to_string());
    js.add_module("node:assert/strict", MOD_ASSERT.to_string());
    js.add_module("node:crypto", MOD_CRYPTO.to_string());
    js.add_module("node:os", MOD_OS.to_string());
    js.add_module("node:process", MOD_PROCESS.to_string());
    js.add_module("node:fs", MOD_FS.to_string());
    js.add_module("node:fs/promises", MOD_FS_PROMISES.to_string());
    js.add_module("node:http", MOD_HTTP.to_string());
    js.add_module("node:net", MOD_NET.to_string());
    js.add_module("node:dns", MOD_DNS.to_string());
    js.add_module("node:dns/promises", MOD_DNS_PROMISES.to_string());
    js.add_module("node:stream", MOD_STREAM.to_string());
    js.add_module("node:querystring", MOD_QUERYSTRING.to_string());
    js.add_module("node:string_decoder", MOD_STRING_DECODER.to_string());
    js.add_module("node:timers", MOD_TIMERS.to_string());
    js.add_module("node:timers/promises", MOD_TIMERS_PROMISES.to_string());
    js.add_module("node:child_process", MOD_CHILD_PROCESS.to_string());
    js.add_module("node:zlib", MOD_ZLIB.to_string());
}

/// Global `Buffer` and `process` shims installed into `globalThis` so npm libraries that
/// reference them without explicit `import` work out of the box.
pub const NODE_GLOBALS_JS: &str = r#"
// ----- Global Buffer (Uint8Array subclass) ----------------------------------------------------
if (typeof globalThis.Buffer === 'undefined') {
  const __enc = new TextEncoder();
  const __dec = new TextDecoder();
  function __hexToBytes(str) {
    const clean = str.length % 2 === 0 ? str : str.slice(0, -1);
    const out = new Uint8Array(clean.length / 2);
    for (let i = 0; i < out.length; i++) out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16) || 0;
    return out;
  }
  function __bytesToHex(u8) {
    let s = '';
    for (let i = 0; i < u8.length; i++) s += u8[i].toString(16).padStart(2, '0');
    return s;
  }
  function __b64ToU8(str) {
    const bin = atob(String(str).replace(/-/g, '+').replace(/_/g, '/'));
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  function __u8ToB64(u8) {
    let bin = '';
    for (let i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
    return btoa(bin);
  }
  function __encodeStr(str, encoding = 'utf8') {
    const enc = String(encoding || 'utf8').toLowerCase();
    if (enc === 'utf8' || enc === 'utf-8') return __enc.encode(str);
    if (enc === 'hex') return __hexToBytes(str);
    if (enc === 'base64' || enc === 'base64url') return __b64ToU8(str);
    if (enc === 'latin1' || enc === 'binary' || enc === 'ascii') {
      const out = new Uint8Array(str.length);
      for (let i = 0; i < str.length; i++) out[i] = str.charCodeAt(i) & 0xff;
      return out;
    }
    return __enc.encode(str);
  }
  class Buffer extends Uint8Array {
    static isBuffer(v) { return v instanceof Buffer; }
    static isEncoding(e) {
      return ['utf8', 'utf-8', 'hex', 'base64', 'base64url', 'latin1', 'binary', 'ascii'].includes(String(e || '').toLowerCase());
    }
    static from(value, encodingOrOffset, length) {
      if (typeof value === 'string') {
        const bytes = __encodeStr(value, encodingOrOffset || 'utf8');
        const b = new Buffer(bytes.length);
        b.set(bytes);
        return b;
      }
      if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
        const u8 = value instanceof ArrayBuffer
          ? new Uint8Array(value, encodingOrOffset || 0, length !== undefined ? length : undefined)
          : new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
        const b = new Buffer(u8.length);
        b.set(u8);
        return b;
      }
      if (Array.isArray(value) || (value && typeof value.length === 'number')) {
        const b = new Buffer(value.length);
        for (let i = 0; i < value.length; i++) b[i] = value[i] & 0xff;
        return b;
      }
      throw new TypeError('Buffer.from: unsupported input type');
    }
    static alloc(size, fill = 0, encoding = 'utf8') {
      const b = new Buffer(size >>> 0);
      if (fill !== 0 && fill !== undefined) b.fill(typeof fill === 'string' ? __encodeStr(fill, encoding)[0] || 0 : fill);
      return b;
    }
    static allocUnsafe(size) { return new Buffer(size >>> 0); }
    static byteLength(str, encoding = 'utf8') {
      if (typeof str === 'string') return __encodeStr(str, encoding).length;
      if (ArrayBuffer.isView(str)) return str.byteLength;
      if (str instanceof ArrayBuffer) return str.byteLength;
      return 0;
    }
    static concat(list, totalLength) {
      const len = totalLength !== undefined ? totalLength >>> 0 : list.reduce((a, b) => a + b.length, 0);
      const out = new Buffer(len);
      let off = 0;
      for (const item of list) {
        const slice = off + item.length > len ? item.subarray(0, len - off) : item;
        out.set(slice, off);
        off += slice.length;
        if (off >= len) break;
      }
      return out;
    }
    static compare(a, b) {
      const len = Math.min(a.length, b.length);
      for (let i = 0; i < len; i++) {
        if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1;
      }
      return a.length === b.length ? 0 : (a.length < b.length ? -1 : 1);
    }
    toString(encoding = 'utf8', start = 0, end = this.length) {
      const slice = (start !== 0 || end !== this.length) ? this.subarray(start, end) : this;
      const enc = String(encoding || 'utf8').toLowerCase();
      if (enc === 'utf8' || enc === 'utf-8') return __dec.decode(slice);
      if (enc === 'hex') return __bytesToHex(slice);
      if (enc === 'base64') return __u8ToB64(slice);
      if (enc === 'base64url') return __u8ToB64(slice).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
      if (enc === 'latin1' || enc === 'binary' || enc === 'ascii') {
        let s = '';
        for (let i = 0; i < slice.length; i++) s += String.fromCharCode(slice[i]);
        return s;
      }
      return __dec.decode(slice);
    }
    write(str, offset = 0, length = this.length - offset, encoding = 'utf8') {
      if (typeof offset === 'string') { encoding = offset; offset = 0; length = this.length; }
      else if (typeof length === 'string') { encoding = length; length = this.length - offset; }
      const bytes = __encodeStr(str, encoding);
      const n = Math.min(bytes.length, length, this.length - offset);
      this.set(bytes.subarray(0, n), offset);
      return n;
    }
    equals(other) { return Buffer.compare(this, other) === 0; }
    compare(other) { return Buffer.compare(this, other); }
    copy(target, targetStart = 0, sourceStart = 0, sourceEnd = this.length) {
      const slice = this.subarray(sourceStart, sourceEnd);
      const n = Math.min(slice.length, target.length - targetStart);
      target.set(slice.subarray(0, n), targetStart);
      return n;
    }
    slice(start, end) {
      const sub = super.subarray(start, end);
      Object.setPrototypeOf(sub, Buffer.prototype);
      return sub;
    }
    toJSON() { return { type: 'Buffer', data: Array.from(this) }; }
  }
  globalThis.Buffer = Buffer;
}

// ----- Global process shim (permission-respecting) --------------------------------------------
if (typeof globalThis.process === 'undefined') {
  const __sysInfo = (() => {
    try { return globalThis.rendrix && globalThis.rendrix.sys ? globalThis.rendrix.sys.info() : {}; }
    catch (_) { return {}; }
  })();
  const __platformMap = { macos: 'darwin', windows: 'win32', linux: 'linux' };
  const __archMap = { aarch64: 'arm64', x86_64: 'x64', x86: 'ia32' };
  const __envProxy = new Proxy({}, {
    get(_t, prop) {
      if (typeof prop !== 'string') return undefined;
      try {
        const v = globalThis.rendrix?.env?.get(prop);
        return v === null || v === undefined ? undefined : v;
      } catch (_) { return undefined; }
    },
    set(_t, prop, val) {
      if (typeof prop !== 'string') return false;
      globalThis.rendrix?.env?.set(prop, String(val));
      return true;
    },
    deleteProperty(_t, prop) {
      if (typeof prop !== 'string') return false;
      globalThis.rendrix?.env?.delete(prop);
      return true;
    },
    ownKeys() {
      try { return Object.keys(globalThis.rendrix?.env?.list() || {}); } catch (_) { return []; }
    },
    getOwnPropertyDescriptor(_t, prop) {
      try {
        const v = globalThis.rendrix?.env?.get(String(prop));
        if (v !== null && v !== undefined) return { value: v, writable: true, enumerable: true, configurable: true };
      } catch (_) {}
      return undefined;
    },
  });
  const __hrtime = (prev) => {
    const ms = performance.now();
    let sec = Math.floor(ms / 1000);
    let ns = Math.floor((ms - sec * 1000) * 1e6);
    if (Array.isArray(prev)) {
      sec -= prev[0];
      ns -= prev[1];
      if (ns < 0) { sec -= 1; ns += 1e9; }
    }
    return [sec, ns];
  };
  __hrtime.bigint = () => BigInt(Math.floor(performance.now() * 1e6));
  let __argv = null;
  const __signals = new Map();
  const __stream = out => ({
    get isTTY() { return out().isTTY; },
    write(chunk, encoding, done) { out().write(chunk); const cb = typeof encoding === 'function' ? encoding : done; if (cb) queueMicrotask(cb); return true; },
  });
  const __proc = {
    env: __envProxy,
    // `rendrix.args` behind Node's two leading entries; assignable, as in Node.
    get argv() { return __argv || (__argv = ['rendrix-runtime', '', ...N('proc_args')]); },
    set argv(value) { __argv = value; },
    execPath: 'rendrix-runtime',
    platform: __platformMap[__sysInfo.platform] || __sysInfo.platform || 'unknown',
    arch: __archMap[__sysInfo.arch] || __sysInfo.arch || 'unknown',
    version: 'v22.0.0-rendrix',
    versions: { rendrix: globalThis.rendrix?.version || '1.1.0', quickjs: '0.14.0' },
    pid: __sysInfo.pid || 1,
    cwd: () => globalThis.__rendrix_cwd || N('proc_cwd'),
    get exitCode() { return globalThis.rendrix.exitCode; },
    set exitCode(code) { globalThis.rendrix.exitCode = code; },
    exit(code) { globalThis.rendrix.exit(code); },
    nextTick(fn, ...args) { queueMicrotask(() => fn(...args)); },
    hrtime: __hrtime,
    stdin: globalThis.rendrix.stdin,
    stdout: __stream(() => globalThis.rendrix.stdout),
    stderr: __stream(() => globalThis.rendrix.stderr),
    // Signals are delivered; other process events have no source here.
    on(name, handler) {
      if (String(name).startsWith('SIG')) {
        const key = name + ':';
        if (!__signals.has(key)) __signals.set(key, new Map());
        __signals.get(key).set(handler, globalThis.rendrix.onSignal(name, handler));
      }
      return __proc;
    },
    once(name, handler) {
      const wrapped = (...args) => { __proc.off(name, wrapped); handler(...args); };
      return __proc.on(name, wrapped);
    },
    off(name, handler) {
      const stop = __signals.get(name + ':')?.get(handler);
      if (stop) { stop(); __signals.get(name + ':').delete(handler); }
      return __proc;
    },
    removeListener(name, handler) { return __proc.off(name, handler); },
    emit() { return false; },
  };
  globalThis.process = __proc;
}
"#;

const MOD_PATH: &str = r#"
export const sep = '/';
export const delimiter = ':';

function _normalizeParts(parts, allowAboveRoot) {
  const res = [];
  for (const p of parts) {
    if (!p || p === '.') continue;
    if (p === '..') {
      if (res.length && res[res.length - 1] !== '..') res.pop();
      else if (allowAboveRoot) res.push('..');
    } else {
      res.push(p);
    }
  }
  return res;
}

export function isAbsolute(p) { return typeof p === 'string' && p.startsWith('/'); }

export function normalize(p) {
  if (!p) return '.';
  const abs = p.startsWith('/');
  const trailing = p.endsWith('/') && p.length > 1;
  const parts = _normalizeParts(p.split('/'), !abs);
  let out = (abs ? '/' : '') + parts.join('/');
  if (!out) out = abs ? '/' : '.';
  if (trailing && !out.endsWith('/')) out += '/';
  return out;
}

export function join(...paths) {
  const joined = paths.filter(p => typeof p === 'string' && p.length > 0).join('/');
  return joined ? normalize(joined) : '.';
}

export function resolve(...paths) {
  let resolved = '';
  let abs = false;
  for (let i = paths.length - 1; i >= -1 && !abs; i--) {
    const p = i >= 0 ? paths[i] : (typeof process !== 'undefined' && process.cwd ? process.cwd() : '/');
    if (!p) continue;
    resolved = p + '/' + resolved;
    abs = p.startsWith('/');
  }
  const parts = _normalizeParts(resolved.split('/'), !abs);
  return (abs ? '/' : '') + parts.join('/') || (abs ? '/' : '.');
}

export function dirname(p) {
  if (!p) return '.';
  const clean = p.length > 1 && p.endsWith('/') ? p.slice(0, -1) : p;
  const idx = clean.lastIndexOf('/');
  if (idx < 0) return '.';
  if (idx === 0) return '/';
  return clean.slice(0, idx);
}

export function basename(p, ext) {
  if (!p) return '';
  let clean = p;
  while (clean.length > 1 && clean.endsWith('/')) clean = clean.slice(0, -1);
  const idx = clean.lastIndexOf('/');
  let base = idx >= 0 ? clean.slice(idx + 1) : clean;
  if (ext && base.endsWith(ext) && base.length > ext.length) base = base.slice(0, -ext.length);
  return base;
}

export function extname(p) {
  const base = basename(p);
  const idx = base.lastIndexOf('.');
  if (idx <= 0) return '';
  return base.slice(idx);
}

export function parse(p) {
  const root = isAbsolute(p) ? '/' : '';
  const dir = dirname(p);
  const base = basename(p);
  const ext = extname(base);
  const name = ext ? base.slice(0, -ext.length) : base;
  return { root, dir: dir === '.' && !p.includes('/') ? '' : dir, base, ext, name };
}

export function format(obj) {
  const dir = obj.dir || obj.root || '';
  const base = obj.base || ((obj.name || '') + (obj.ext || ''));
  if (!dir) return base;
  return dir.endsWith('/') ? dir + base : dir + '/' + base;
}

export function relative(from, to) {
  const f = resolve(from).split('/').filter(Boolean);
  const t = resolve(to).split('/').filter(Boolean);
  let i = 0;
  while (i < f.length && i < t.length && f[i] === t[i]) i++;
  return [...Array(f.length - i).fill('..'), ...t.slice(i)].join('/');
}

const posix = { sep, delimiter, isAbsolute, normalize, join, resolve, dirname, basename, extname, parse, format, relative };
export { posix };
export default { ...posix, posix };
"#;

const MOD_PATH_WIN32: &str = r#"
import posix from 'node:path';
export const sep = '\\';
export const delimiter = ';';
export const isAbsolute = p => /^([A-Za-z]:[\\/]|\\\\|\/)/.test(p || '');
export const normalize = p => posix.normalize(String(p || '').replace(/\\/g, '/')).replace(/\//g, '\\');
export const join = (...a) => posix.join(...a.map(s => String(s).replace(/\\/g, '/'))).replace(/\//g, '\\');
export const resolve = (...a) => posix.resolve(...a.map(s => String(s).replace(/\\/g, '/'))).replace(/\//g, '\\');
export const dirname = p => posix.dirname(String(p || '').replace(/\\/g, '/')).replace(/\//g, '\\');
export const basename = (p, ext) => posix.basename(String(p || '').replace(/\\/g, '/'), ext);
export const extname = p => posix.extname(String(p || '').replace(/\\/g, '/'));
export const parse = p => posix.parse(String(p || '').replace(/\\/g, '/'));
export const format = o => posix.format(o).replace(/\//g, '\\');
export const relative = (a, b) => posix.relative(String(a).replace(/\\/g, '/'), String(b).replace(/\\/g, '/')).replace(/\//g, '\\');
export default { sep, delimiter, isAbsolute, normalize, join, resolve, dirname, basename, extname, parse, format, relative };
"#;

const MOD_URL: &str = r#"
export const URL = globalThis.URL;
export const URLSearchParams = globalThis.URLSearchParams;
export function fileURLToPath(u) {
  const s = typeof u === 'string' ? u : u.href;
  if (!s.startsWith('file://')) throw new TypeError('The URL must be of scheme file');
  return decodeURIComponent(s.slice(7));
}
export function pathToFileURL(p) {
  const norm = String(p).startsWith('/') ? String(p) : '/' + String(p);
  return new URL('file://' + encodeURI(norm));
}
export function parse(urlStr) {
  const u = new URL(urlStr, 'http://localhost');
  return { href: u.href, protocol: u.protocol, host: u.host, hostname: u.hostname, port: u.port, pathname: u.pathname, search: u.search, hash: u.hash, query: u.search.slice(1) };
}
export function format(u) { return typeof u === 'string' ? u : u.href; }
export default { URL, URLSearchParams, fileURLToPath, pathToFileURL, parse, format };
"#;

const MOD_EVENTS: &str = r#"
export class EventEmitter {
  constructor() { this._events = new Map(); this._maxListeners = 10; }
  setMaxListeners(n) { this._maxListeners = n; return this; }
  getMaxListeners() { return this._maxListeners; }
  on(ev, fn) {
    let list = this._events.get(ev);
    if (!list) { list = []; this._events.set(ev, list); }
    list.push(fn);
    return this;
  }
  addListener(ev, fn) { return this.on(ev, fn); }
  prependListener(ev, fn) {
    let list = this._events.get(ev);
    if (!list) { list = []; this._events.set(ev, list); }
    list.unshift(fn);
    return this;
  }
  once(ev, fn) {
    const wrap = (...args) => { this.off(ev, wrap); fn.apply(this, args); };
    wrap.listener = fn;
    return this.on(ev, wrap);
  }
  off(ev, fn) {
    const list = this._events.get(ev);
    if (!list) return this;
    const idx = list.findIndex(f => f === fn || f.listener === fn);
    if (idx >= 0) list.splice(idx, 1);
    if (!list.length) this._events.delete(ev);
    return this;
  }
  removeListener(ev, fn) { return this.off(ev, fn); }
  removeAllListeners(ev) {
    if (ev === undefined) this._events.clear();
    else this._events.delete(ev);
    return this;
  }
  emit(ev, ...args) {
    const list = this._events.get(ev);
    if (!list || !list.length) {
      if (ev === 'error') {
        const err = args[0] instanceof Error ? args[0] : new Error(String(args[0] || 'Unhandled error event'));
        throw err;
      }
      return false;
    }
    for (const fn of [...list]) fn.apply(this, args);
    return true;
  }
  listeners(ev) { return [...(this._events.get(ev) || [])]; }
  listenerCount(ev) { return (this._events.get(ev) || []).length; }
  eventNames() { return [...this._events.keys()]; }
}
export default EventEmitter;
"#;

const MOD_BUFFER: &str = r#"
export const Buffer = globalThis.Buffer;
export const kMaxLength = 0x7fffffff;
export default { Buffer, kMaxLength };
"#;

const MOD_UTIL: &str = r#"
export const TextEncoder = globalThis.TextEncoder;
export const TextDecoder = globalThis.TextDecoder;

export function inspect(val) {
  if (typeof val === 'string') return JSON.stringify(val);
  try { return JSON.stringify(val, null, 2); } catch (_) { return String(val); }
}

export function format(fmt, ...args) {
  if (typeof fmt !== 'string') return [fmt, ...args].map(a => typeof a === 'string' ? a : inspect(a)).join(' ');
  let i = 0;
  let out = fmt.replace(/%[sdifjoO%]/g, m => {
    if (m === '%%') return '%';
    if (i >= args.length) return m;
    const v = args[i++];
    if (m === '%s') return String(v);
    if (m === '%d' || m === '%i') return String(parseInt(v, 10));
    if (m === '%f') return String(Number(v));
    if (m === '%j') { try { return JSON.stringify(v); } catch (_) { return '[Circular]'; } }
    return inspect(v);
  });
  while (i < args.length) out += ' ' + (typeof args[i] === 'string' ? args[i] : inspect(args[i])), i++;
  return out;
}

export function promisify(fn) {
  return function(...args) {
    return new Promise((res, rej) => {
      fn.call(this, ...args, (err, val) => err ? rej(err) : res(val));
    });
  };
}

export function callbackify(fn) {
  return function(...args) {
    const cb = args.pop();
    Promise.resolve(fn.apply(this, args)).then(v => cb(null, v), e => cb(e));
  };
}

export function inherits(ctor, superCtor) {
  ctor.super_ = superCtor;
  Object.setPrototypeOf(ctor.prototype, superCtor.prototype);
}

export function isDeepStrictEqual(a, b) {
  if (Object.is(a, b)) return true;
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
  if (Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
  if (a instanceof Date) return a.getTime() === b.getTime();
  if (a instanceof RegExp) return a.source === b.source && a.flags === b.flags;
  if (ArrayBuffer.isView(a) && ArrayBuffer.isView(b)) {
    const u1 = new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
    const u2 = new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
    if (u1.length !== u2.length) return false;
    for (let i = 0; i < u1.length; i++) if (u1[i] !== u2[i]) return false;
    return true;
  }
  const ka = Object.keys(a), kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  for (const k of ka) if (!Object.prototype.hasOwnProperty.call(b, k) || !isDeepStrictEqual(a[k], b[k])) return false;
  return true;
}

export const types = {
  isUint8Array: v => v instanceof Uint8Array,
  isTypedArray: v => ArrayBuffer.isView(v) && !(v instanceof DataView),
  isArrayBuffer: v => v instanceof ArrayBuffer,
  isDate: v => v instanceof Date,
  isRegExp: v => v instanceof RegExp,
  isPromise: v => v instanceof Promise,
  isMap: v => v instanceof Map,
  isSet: v => v instanceof Set,
};

export function deprecate(fn) { return fn; }
export default { TextEncoder, TextDecoder, inspect, format, promisify, callbackify, inherits, isDeepStrictEqual, types, deprecate };
"#;

const MOD_ASSERT: &str = r#"
import { isDeepStrictEqual } from 'node:util';
export class AssertionError extends Error {
  constructor(opts = {}) {
    super(opts.message || `Assertion failed: ${opts.actual} ${opts.operator || '==='} ${opts.expected}`);
    this.name = 'AssertionError';
    this.actual = opts.actual;
    this.expected = opts.expected;
    this.operator = opts.operator;
  }
}
export function ok(val, msg) { if (!val) throw new AssertionError({ message: msg || 'Expected truthy value', actual: val, expected: true, operator: '==' }); }
export function strictEqual(a, b, msg) { if (!Object.is(a, b)) throw new AssertionError({ message: msg, actual: a, expected: b, operator: '===' }); }
export function notStrictEqual(a, b, msg) { if (Object.is(a, b)) throw new AssertionError({ message: msg, actual: a, expected: b, operator: '!==' }); }
export const equal = strictEqual;
export const notEqual = notStrictEqual;
export function deepStrictEqual(a, b, msg) { if (!isDeepStrictEqual(a, b)) throw new AssertionError({ message: msg || 'Values are not deeply equal', actual: a, expected: b, operator: 'deepStrictEqual' }); }
export const deepEqual = deepStrictEqual;
export function throws(fn, expected, msg) {
  let threw = false, err;
  try { fn(); } catch (e) { threw = true; err = e; }
  if (!threw) throw new AssertionError({ message: msg || 'Missing expected exception' });
  if (expected instanceof RegExp && !expected.test(String(err.message || err))) throw new AssertionError({ message: msg || `Error did not match ${expected}` });
}
export async function rejects(fn, expected, msg) {
  let threw = false, err;
  try { await (typeof fn === 'function' ? fn() : fn); } catch (e) { threw = true; err = e; }
  if (!threw) throw new AssertionError({ message: msg || 'Missing expected rejection' });
  if (expected instanceof RegExp && !expected.test(String(err.message || err))) throw new AssertionError({ message: msg || `Rejection did not match ${expected}` });
}
export function match(str, re, msg) { if (!re.test(String(str))) throw new AssertionError({ message: msg || `Expected ${str} to match ${re}` }); }
export function fail(msg) { throw new AssertionError({ message: msg || 'Failed' }); }
function assert(val, msg) { return ok(val, msg); }
Object.assign(assert, { ok, equal, notEqual, strictEqual, notStrictEqual, deepEqual, deepStrictEqual, throws, rejects, match, fail, AssertionError });
export default assert;
"#;

const MOD_CRYPTO: &str = r#"
export const webcrypto = globalThis.crypto;
export function randomBytes(size) {
  const b = Buffer.alloc(size);
  globalThis.crypto.getRandomValues(b);
  return b;
}
export function randomUUID() { return globalThis.crypto.randomUUID(); }
export function randomInt(min, max) {
  if (max === undefined) { max = min; min = 0; }
  const range = max - min;
  const u = new Uint32Array(1);
  globalThis.crypto.getRandomValues(u);
  return min + (u[0] % range);
}
export function timingSafeEqual(a, b) {
  if (a.byteLength !== b.byteLength) throw new RangeError('Input buffers must have the same byte length');
  const u1 = new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
  const u2 = new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
  let diff = 0;
  for (let i = 0; i < u1.length; i++) diff |= u1[i] ^ u2[i];
  return diff === 0;
}
export function createHash(alg) {
  const chunks = [];
  const norm = String(alg).toLowerCase().replace('-', '');
  const map = { sha1: 'SHA-1', sha256: 'SHA-256', sha384: 'SHA-384', sha512: 'SHA-512' };
  const subtleAlg = map[norm];
  if (!subtleAlg) throw new Error(`node:crypto createHash: unsupported algorithm '${alg}' (supported: sha1, sha256, sha384, sha512)`);
  return {
    update(data, enc = 'utf8') {
      chunks.push(typeof data === 'string' ? Buffer.from(data, enc) : Buffer.from(data));
      return this;
    },
    digest(enc) {
      const full = Buffer.concat(chunks);
      const hex = globalThis.rendrix?.security?.hashSync
        ? globalThis.rendrix.security.hashSync(subtleAlg, full)
        : null;
      if (hex !== null) {
        const buf = Buffer.from(hex, 'hex');
        return enc ? buf.toString(enc) : buf;
      }
      throw new Error('node:crypto createHash().digest() requires crypto.subtle.digest() async in this build');
    },
  };
}
export default { webcrypto, randomBytes, randomUUID, randomInt, timingSafeEqual, createHash };
"#;

const MOD_OS: &str = r#"
const _info = () => globalThis.rendrix.sys.info();
const _mem = () => globalThis.rendrix.sys.memory();
const _cpu = () => globalThis.rendrix.sys.cpu();
const _pmap = { macos: 'darwin', windows: 'win32', linux: 'linux' };
const _amap = { aarch64: 'arm64', x86_64: 'x64', x86: 'ia32' };
export const EOL = process.platform === 'win32' ? '\r\n' : '\n';
export function platform() { const i = _info(); return _pmap[i.platform] || i.platform || process.platform; }
export function arch() { const i = _info(); return _amap[i.arch] || i.arch || process.arch; }
export function cpus() { const c = _cpu(); return Array.from({ length: c.cores || 1 }, () => ({ model: c.model || 'CPU', speed: 0 })); }
export function totalmem() { return _mem().totalBytes || 0; }
export function freemem() { return _mem().availableBytes || 0; }
export function uptime() { return globalThis.rendrix.sys.uptime(); }
export function hostname() { return _info().hostname || 'localhost'; }
export function homedir() { return _info().homeDir || process.env.HOME || '/'; }
export function tmpdir() { return _info().tempDir || '/tmp'; }
export default { EOL, platform, arch, cpus, totalmem, freemem, uptime, hostname, homedir, tmpdir };
"#;

const MOD_PROCESS: &str = r#"
export const env = globalThis.process.env;
export const argv = globalThis.process.argv;
export const stdin = globalThis.process.stdin;
export const platform = globalThis.process.platform;
export const arch = globalThis.process.arch;
export const version = globalThis.process.version;
export const versions = globalThis.process.versions;
export const pid = globalThis.process.pid;
export const cwd = globalThis.process.cwd;
export const exit = globalThis.process.exit;
export const nextTick = globalThis.process.nextTick;
export const hrtime = globalThis.process.hrtime;
export const stdout = globalThis.process.stdout;
export const stderr = globalThis.process.stderr;
export default globalThis.process;
"#;

const MOD_FS_PROMISES: &str = r#"
const rfs = globalThis.rendrix.fs;
export async function readFile(path, opts) {
  const enc = typeof opts === 'string' ? opts : opts?.encoding;
  const bytes = await rfs.readFile(path);
  const buf = Buffer.from(bytes);
  return enc ? buf.toString(enc) : buf;
}
export async function writeFile(path, data, opts) {
  const enc = typeof opts === 'string' ? opts : opts?.encoding;
  const buf = typeof data === 'string' ? Buffer.from(data, enc || 'utf8') : data;
  await rfs.writeFile(path, buf);
}
export async function appendFile(path, data, opts) {
  const enc = typeof opts === 'string' ? opts : opts?.encoding;
  const buf = typeof data === 'string' ? Buffer.from(data, enc || 'utf8') : data;
  await rfs.appendFile(path, buf);
}
export async function stat(path) {
  const s = await rfs.stat(path);
  return { ...s, isFile: () => !!s.isFile, isDirectory: () => !!s.isDirectory, isSymbolicLink: () => !!s.isSymlink };
}
export async function lstat(path) {
  const s = await rfs.lstat(path);
  return { ...s, isFile: () => !!s.isFile, isDirectory: () => !!s.isDirectory, isSymbolicLink: () => !!s.isSymlink };
}
export async function mkdir(path, opts = {}) { await rfs.mkdir(path, { recursive: !!opts.recursive }); }
export async function readdir(path) { return rfs.readDir(path); }
export async function rm(path, opts = {}) { await rfs.remove(path, { recursive: !!opts.recursive }); }
export async function unlink(path) { await rfs.remove(path, { recursive: false }); }
export async function rename(from, to) { await rfs.rename(from, to); }
export async function copyFile(from, to) { await rfs.copyFile(from, to); }
export default { readFile, writeFile, appendFile, stat, lstat, mkdir, readdir, rm, unlink, rename, copyFile };
"#;

const MOD_FS: &str = r#"
import * as promises from 'node:fs/promises';
const rfs = globalThis.rendrix.fs;
export { promises };
export function readFileSync(path, opts) {
  const enc = typeof opts === 'string' ? opts : opts?.encoding;
  const bytes = rfs.readBytesSync(path);
  const buf = Buffer.from(bytes);
  return enc ? buf.toString(enc) : buf;
}
export function writeFileSync(path, data, opts) {
  const enc = typeof opts === 'string' ? opts : opts?.encoding;
  const buf = typeof data === 'string' ? Buffer.from(data, enc || 'utf8') : data;
  rfs.writeBytesSync(path, buf);
}
export function existsSync(path) {
  try { return !!rfs.existsSync(path); } catch (_) { return false; }
}
export function readdirSync(path) { return rfs.readDirSync(path); }
export function mkdirSync(path, opts = {}) { rfs.mkdirSync(path, opts); }
export function statSync(path) {
  const s = rfs.statSync(path);
  return { ...s, isFile: () => !!s.isFile, isDirectory: () => !!s.isDirectory, isSymbolicLink: () => !!s.isSymlink };
}
export default { promises, readFileSync, writeFileSync, existsSync, readdirSync, mkdirSync, statSync };
"#;

const MOD_HTTP: &str = r#"
import { EventEmitter } from 'node:events';

export function createServer(requestListener) {
  const server = new EventEmitter();
  if (typeof requestListener === 'function') server.on('request', requestListener);
  let handle = null;
  server.listen = function(port = 0, host = '127.0.0.1', cb) {
    if (typeof host === 'function') { cb = host; host = '127.0.0.1'; }
    handle = globalThis.rendrix.http.createServer(async (rawReq) => {
      let statusCode = 200;
      let statusMessage = 'OK';
      const headers = {};
      const chunks = [];
      let finished = false;
      let resolveDone;
      const done = new Promise(r => { resolveDone = r; });
      const res = {
        get statusCode() { return statusCode; },
        set statusCode(v) { statusCode = v; },
        get statusMessage() { return statusMessage; },
        set statusMessage(v) { statusMessage = v; },
        setHeader(k, v) { headers[String(k).toLowerCase()] = String(v); },
        getHeader(k) { return headers[String(k).toLowerCase()]; },
        writeHead(code, msgOrHeaders, maybeHeaders) {
          statusCode = code;
          if (typeof msgOrHeaders === 'string') { statusMessage = msgOrHeaders; Object.assign(headers, maybeHeaders || {}); }
          else if (msgOrHeaders && typeof msgOrHeaders === 'object') Object.assign(headers, msgOrHeaders);
          return res;
        },
        write(chunk) {
          if (chunk !== undefined && chunk !== null) chunks.push(typeof chunk === 'string' ? Buffer.from(chunk) : Buffer.from(chunk));
          return true;
        },
        end(chunk) {
          if (chunk !== undefined && chunk !== null) res.write(chunk);
          if (!finished) { finished = true; resolveDone(); }
        },
      };
      const req = {
        method: rawReq.method,
        url: rawReq.path,
        headers: rawReq.headers || {},
        body: rawReq.body,
      };
      server.emit('request', req, res);
      await done;
      return { status: statusCode, statusText: statusMessage, headers, body: Buffer.concat(chunks) };
    }, { host, port });
    server.address = () => ({ address: host, port: handle.port, family: 'IPv4' });
    if (typeof cb === 'function') queueMicrotask(cb);
    server.emit('listening');
    return server;
  };
  server.close = function(cb) {
    if (handle) { handle.close(); handle = null; }
    if (typeof cb === 'function') queueMicrotask(cb);
    server.emit('close');
    return server;
  };
  return server;
}

export const METHODS = ['GET', 'HEAD', 'POST', 'PUT', 'DELETE', 'CONNECT', 'OPTIONS', 'TRACE', 'PATCH'];
export const STATUS_CODES = { 200: 'OK', 201: 'Created', 204: 'No Content', 400: 'Bad Request', 401: 'Unauthorized', 403: 'Forbidden', 404: 'Not Found', 405: 'Method Not Allowed', 500: 'Internal Server Error', 503: 'Service Unavailable' };
export default { createServer, METHODS, STATUS_CODES };
"#;

const MOD_NET: &str = r#"
export const connect = opts => globalThis.rendrix.net.connect(opts);
export const createConnection = connect;
export const createServer = (opts, cb) => globalThis.rendrix.net.createServer(opts, cb);
export default { connect, createConnection, createServer };
"#;

const MOD_DNS_PROMISES: &str = r#"
export async function lookup(host) {
  const res = await globalThis.rendrix.net.lookup(host);
  const addr = res.addresses && res.addresses[0];
  if (!addr) throw new Error(`ENOTFOUND ${host}`);
  return { address: addr, family: addr.includes(':') ? 6 : 4 };
}
export async function resolve(host) {
  const res = await globalThis.rendrix.net.lookup(host);
  return res.addresses || [];
}
export default { lookup, resolve };
"#;

const MOD_DNS: &str = r#"
import * as promises from 'node:dns/promises';
export { promises };
export function lookup(host, cb) {
  promises.lookup(host).then(r => cb(null, r.address, r.family), e => cb(e));
}
export default { promises, lookup };
"#;

const MOD_STREAM: &str = r#"
import { EventEmitter } from 'node:events';
export class Stream extends EventEmitter {
  pipe(dest) {
    this.on('data', chunk => dest.write(chunk));
    this.on('end', () => { if (typeof dest.end === 'function') dest.end(); });
    return dest;
  }
}
export class Readable extends Stream {
  static from(iterable) {
    const s = new Readable();
    queueMicrotask(async () => {
      try {
        for await (const chunk of iterable) s.emit('data', chunk);
        s.emit('end');
      } catch (e) { s.emit('error', e); }
    });
    return s;
  }
}
export class Writable extends Stream {
  write(chunk, cb) { if (this._write) this._write(chunk, 'utf8', cb || (() => {})); return true; }
  end(chunk, cb) { if (chunk !== undefined) this.write(chunk); this.emit('finish'); if (typeof cb === 'function') cb(); }
}
export class PassThrough extends Stream {
  write(chunk) { this.emit('data', chunk); return true; }
  end(chunk) { if (chunk !== undefined) this.write(chunk); this.emit('end'); this.emit('finish'); }
}
export const ReadableStream = globalThis.ReadableStream;
export const WritableStream = globalThis.WritableStream;
export const TransformStream = globalThis.TransformStream;
export default { Stream, Readable, Writable, PassThrough, ReadableStream, WritableStream, TransformStream };
"#;

const MOD_QUERYSTRING: &str = r#"
export function parse(str, sep = '&', eq = '=') {
  const out = {};
  if (!str) return out;
  for (const part of String(str).split(sep)) {
    if (!part) continue;
    const idx = part.indexOf(eq);
    const k = decodeURIComponent((idx >= 0 ? part.slice(0, idx) : part).replace(/\+/g, ' '));
    const v = idx >= 0 ? decodeURIComponent(part.slice(idx + eq.length).replace(/\+/g, ' ')) : '';
    if (k in out) out[k] = Array.isArray(out[k]) ? [...out[k], v] : [out[k], v];
    else out[k] = v;
  }
  return out;
}
export function stringify(obj, sep = '&', eq = '=') {
  const parts = [];
  for (const [k, v] of Object.entries(obj || {})) {
    const vals = Array.isArray(v) ? v : [v];
    for (const item of vals) parts.push(encodeURIComponent(k) + eq + encodeURIComponent(String(item ?? '')));
  }
  return parts.join(sep);
}
export const decode = parse;
export const encode = stringify;
export default { parse, stringify, decode, encode };
"#;

const MOD_STRING_DECODER: &str = r#"
export class StringDecoder {
  constructor(encoding = 'utf8') { this.encoding = encoding; this._dec = new TextDecoder(encoding === 'utf8' ? 'utf-8' : encoding); }
  write(buf) { return this._dec.decode(buf, { stream: true }); }
  end(buf) { return buf ? this._dec.decode(buf) : this._dec.decode(); }
}
export default { StringDecoder };
"#;

const MOD_TIMERS: &str = r#"
export const setTimeout = globalThis.setTimeout;
export const clearTimeout = globalThis.clearTimeout;
export const setInterval = globalThis.setInterval;
export const clearInterval = globalThis.clearInterval;
export const setImmediate = globalThis.setImmediate;
export const clearImmediate = globalThis.clearImmediate;
export default { setTimeout, clearTimeout, setInterval, clearInterval, setImmediate, clearImmediate };
"#;

const MOD_TIMERS_PROMISES: &str = r#"
export function setTimeout(ms = 0, value) {
  return new Promise(res => globalThis.setTimeout(() => res(value), ms));
}
export function setImmediate(value) {
  return new Promise(res => globalThis.setImmediate(() => res(value)));
}
export default { setTimeout, setImmediate };
"#;

const MOD_CHILD_PROCESS: &str = r#"
export function spawn(cmd, args = [], opts = {}) {
  return globalThis.rendrix.process.spawn(cmd, args, opts);
}
export default { spawn };
"#;

const MOD_ZLIB: &str = r#"
async function _pipe(stream, data) {
  const w = stream.writable.getWriter();
  w.write(typeof data === 'string' ? Buffer.from(data) : new Uint8Array(data));
  w.close();
  const r = stream.readable.getReader();
  const chunks = [];
  for (;;) {
    const { done, value } = await r.read();
    if (done) break;
    chunks.push(value);
  }
  return Buffer.concat(chunks);
}
export function gzip(data, cb) {
  const p = _pipe(new CompressionStream('gzip'), data);
  if (typeof cb === 'function') p.then(b => cb(null, b), e => cb(e));
  return p;
}
export function gunzip(data, cb) {
  const p = _pipe(new DecompressionStream('gzip'), data);
  if (typeof cb === 'function') p.then(b => cb(null, b), e => cb(e));
  return p;
}
export function deflate(data, cb) {
  const p = _pipe(new CompressionStream('deflate'), data);
  if (typeof cb === 'function') p.then(b => cb(null, b), e => cb(e));
  return p;
}
export function inflate(data, cb) {
  const p = _pipe(new DecompressionStream('deflate'), data);
  if (typeof cb === 'function') p.then(b => cb(null, b), e => cb(e));
  return p;
}
export default { gzip, gunzip, deflate, inflate };
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use crate::{JsRuntime, Permissions, Val};
    use rendrix_core::Engine;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn node_builtins_work_in_headless_script_profile() {
        let engine = Rc::new(RefCell::new(Engine::headless_script()));
        let mut js = JsRuntime::headless_script(engine, "node-test", Permissions::default())
            .expect("headless script runtime");

        js.add_module(
            "entry.js",
            r#"
import path from 'node:path';
import { EventEmitter } from 'node:events';
import { Buffer } from 'node:buffer';
import util from 'node:util';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import qs from 'node:querystring';
import { fileURLToPath, pathToFileURL } from 'node:url';
import os from 'node:os';

assert.strictEqual(path.join('/a', 'b', '../c/file.ts'), '/a/c/file.ts');
assert.strictEqual(path.extname('foo.tsx'), '.tsx');
assert.strictEqual(path.basename('/x/y/z.js', '.js'), 'z');

const ee = new EventEmitter();
let fired = 0;
ee.once('ping', v => { fired += v; });
ee.emit('ping', 7);
ee.emit('ping', 99);
assert.strictEqual(fired, 7);

const buf = Buffer.from('hello rendrix', 'utf8');
assert.strictEqual(Buffer.isBuffer(buf), true);
assert.strictEqual(buf.toString('base64'), 'aGVsbG8gcmVuZHJpeA==');
assert.strictEqual(Buffer.from(buf.toString('hex'), 'hex').toString('utf8'), 'hello rendrix');

assert.strictEqual(util.format('%s=%d', 'n', 42), 'n=42');
assert.strictEqual(util.isDeepStrictEqual({ a: [1, 2] }, { a: [1, 2] }), true);

const sha = crypto.createHash('sha256').update('abc').digest('hex');
assert.strictEqual(sha, 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
assert.strictEqual(crypto.randomBytes(16).length, 16);

assert.deepStrictEqual(qs.parse('a=1&b=hello+world'), { a: '1', b: 'hello world' });
assert.strictEqual(fileURLToPath(pathToFileURL('/tmp/a.txt')), '/tmp/a.txt');
assert.ok(os.platform().length > 0);
assert.ok(process.platform.length > 0);

globalThis.__ok = () => 'all-node-builtins-passed';
"#
            .to_string(),
        );
        js.run_module("entry.js").expect("entry module runs");
        let res = js.eval("__ok()").expect("call __ok");
        assert_eq!(res, Val::Str("all-node-builtins-passed".into()));
    }

    #[test]
    fn node_fs_respects_rendrix_permissions() {
        let engine = Rc::new(RefCell::new(Engine::headless_script()));
        let mut js = JsRuntime::headless_script(engine, "fs-perm-test", Permissions::default())
            .expect("headless script runtime");

        js.add_module(
            "entry.js",
            r#"
import fs from 'node:fs';
let denied = false;
try { fs.readFileSync('/etc/hosts', 'utf8'); } catch (e) { denied = /denied|permission|permitted/i.test(String(e)); }
globalThis.__denied = () => denied;
"#
            .to_string(),
        );
        js.run_module("entry.js").expect("entry module runs");
        assert_eq!(js.eval("__denied()").unwrap(), Val::Bool(true));
    }
}
