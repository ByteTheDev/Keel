// Standard WebAssembly JavaScript API backed by Rendrix's native `wasmi` runtime.
//
// Supports:
// - WebAssembly.validate, compile, instantiate, compileStreaming, instantiateStreaming
// - WebAssembly.Module (+ Module.exports, Module.imports, Module.customSections)
// - WebAssembly.Instance (exports: functions, Memory, Global, Table; imports: JS functions, Memory, Global, WASI)
// - WebAssembly.Memory (transparent JS read/write synchronization with Wasm linear memory)
// - WebAssembly.Global, WebAssembly.Table
// - WebAssembly.CompileError, LinkError, RuntimeError
// - Deterministic memory limits, fuel execution budgets, and content-addressed compiled module cache.

(function initWebAssembly() {
  if (!N('wasm_available')) return;

  class CompileError extends Error {
    constructor(msg) { super(msg); this.name = 'CompileError'; }
  }
  class LinkError extends Error {
    constructor(msg) { super(msg); this.name = 'LinkError'; }
  }
  class RuntimeError extends Error {
    constructor(msg) { super(msg); this.name = 'RuntimeError'; }
  }

  function toBytes(src) {
    if (src instanceof Uint8Array) return src;
    if (ArrayBuffer.isView(src)) return new Uint8Array(src.buffer, src.byteOffset, src.byteLength);
    if (src instanceof ArrayBuffer) return new Uint8Array(src);
    throw new TypeError('WebAssembly: expected ArrayBuffer or TypedArray');
  }

  function mapError(e) {
    const msg = String(e && e.message ? e.message : e);
    if (msg.startsWith('CompileError:')) return new CompileError(msg.slice(13).trim());
    if (msg.startsWith('LinkError:')) return new LinkError(msg.slice(10).trim());
    if (msg.startsWith('RuntimeError:')) return new RuntimeError(msg.slice(13).trim());
    return e instanceof Error ? e : new RuntimeError(msg);
  }

  function encodeArg(v) {
    if (typeof v === 'bigint') return { t: 'i64', v: v.toString() };
    if (typeof v === 'number') return { t: 'num', v };
    if (typeof v === 'boolean') return { t: 'num', v: v ? 1 : 0 };
    return { t: 'num', v: Number(v) || 0 };
  }

  function decodeVal(v) {
    if (v && typeof v === 'object' && v.t === 'i64') return BigInt(v.v);
    if (v && typeof v === 'object' && 'v' in v) return v.v;
    return v;
  }

  class Memory {
    constructor(desc, _internal) {
      if (_internal) {
        this._instId = _internal.instId;
        this._exportName = _internal.exportName;
        this._memId = _internal.memId || 0;
        this._buf = new ArrayBuffer(_internal.byteLength || 0);
        this._dirty = false;
        this._refreshFromHost();
        return;
      }
      if (!desc || typeof desc.initial !== 'number') {
        throw new TypeError('WebAssembly.Memory: descriptor.initial is required');
      }
      const meta = JSON.parse(N('wasm_memory_new', desc.initial | 0, desc.maximum !== undefined ? (desc.maximum | 0) : -1));
      this._instId = 0;
      this._exportName = '';
      this._memId = meta.id;
      this._buf = new ArrayBuffer(meta.byteLength);
      this._dirty = true;
    }
    _refreshFromHost() {
      const b64 = this._instId
        ? N('wasm_memory_read', this._instId, this._exportName)
        : N('wasm_standalone_memory_read', this._memId);
      const bytes = b64ToBytes(b64);
      if (this._buf.byteLength !== bytes.byteLength) {
        this._buf = new ArrayBuffer(bytes.byteLength);
        this._dirty = false;
      }
      new Uint8Array(this._buf).set(bytes);
    }
    _flushToHost() {
      const u8 = new Uint8Array(this._buf);
      if (this._instId) {
        N('wasm_memory_write', this._instId, this._exportName, bytesToB64(u8));
      } else if (this._memId) {
        N('wasm_standalone_memory_write', this._memId, bytesToB64(u8));
      }
    }
    get buffer() {
      this._dirty = true;
      return this._buf;
    }
    grow(delta) {
      this._flushToHost();
      const prev = this._instId
        ? N('wasm_memory_grow', this._instId, this._exportName, delta | 0)
        : N('wasm_standalone_memory_grow', this._memId, delta | 0);
      this._refreshFromHost();
      return prev;
    }
  }

  class Global {
    constructor(desc, value = 0, _internal) {
      if (_internal) {
        this._instId = _internal.instId;
        this._exportName = _internal.exportName;
        this._type = _internal.valType;
        this._mutable = !!_internal.mutable;
        return;
      }
      if (!desc || typeof desc.value !== 'string') throw new TypeError('WebAssembly.Global: descriptor.value is required');
      this._instId = 0;
      this._exportName = '';
      this._type = desc.value;
      this._mutable = !!desc.mutable;
      this._value = desc.value === 'i64' ? BigInt(value || 0) : Number(value || 0);
    }
    get value() {
      if (this._instId) {
        return decodeVal(JSON.parse(N('wasm_global_get', this._instId, this._exportName)));
      }
      return this._value;
    }
    set value(v) {
      if (!this._mutable) throw new TypeError('WebAssembly.Global is immutable');
      if (this._instId) {
        N('wasm_global_set', this._instId, this._exportName, JSON.stringify(encodeArg(v)));
      } else {
        this._value = this._type === 'i64' ? BigInt(v) : Number(v);
      }
    }
    valueOf() { return this.value; }
  }

  class Table {
    constructor(desc) {
      if (!desc || typeof desc.initial !== 'number') throw new TypeError('WebAssembly.Table: descriptor.initial is required');
      this._element = desc.element || 'anyfunc';
      this._items = new Array(desc.initial | 0).fill(null);
      this._max = desc.maximum;
    }
    get length() { return this._items.length; }
    get(idx) {
      if (idx < 0 || idx >= this._items.length) throw new RangeError('Table index out of bounds');
      return this._items[idx];
    }
    set(idx, val) {
      if (idx < 0 || idx >= this._items.length) throw new RangeError('Table index out of bounds');
      this._items[idx] = val;
    }
    grow(delta, val = null) {
      const old = this._items.length;
      if (this._max !== undefined && old + delta > this._max) throw new RangeError('Table maximum exceeded');
      for (let i = 0; i < delta; i++) this._items.push(val);
      return old;
    }
  }

  class Module {
    constructor(bytes) {
      const u8 = toBytes(bytes);
      try {
        const meta = JSON.parse(N('wasm_compile', bytesToB64(u8)));
        this._id = meta.id;
        this._exports = meta.exports || [];
        this._imports = meta.imports || [];
      } catch (e) {
        throw mapError(e);
      }
    }
    static exports(mod) {
      if (!(mod instanceof Module)) throw new TypeError('Expected WebAssembly.Module');
      return mod._exports.map(x => ({ name: x.name, kind: x.kind }));
    }
    static imports(mod) {
      if (!(mod instanceof Module)) throw new TypeError('Expected WebAssembly.Module');
      return mod._imports.map(x => ({ module: x.module, name: x.name, kind: x.kind }));
    }
    static customSections(mod, name) {
      if (!(mod instanceof Module)) throw new TypeError('Expected WebAssembly.Module');
      const list = JSON.parse(N('wasm_custom_sections', mod._id, String(name)));
      return list.map(b64 => b64ToBytes(b64).buffer);
    }
  }

  class Instance {
    constructor(mod, importObject = {}) {
      if (!(mod instanceof Module)) throw new TypeError('Expected WebAssembly.Module');
      const importSpecs = [];
      const hostFuncs = new Map();
      const importedMemories = [];
      let fnSeq = 1;

      for (const imp of mod._imports) {
        const ns = importObject && importObject[imp.module];
        const val = ns && ns[imp.name];
        if (val === undefined) {
          // Allow built-in `wasi_snapshot_preview1` to auto-bind on the Rust side.
          if (imp.module === 'wasi_snapshot_preview1') continue;
          throw new LinkError(`Missing import: ${imp.module}.${imp.name}`);
        }
        if (imp.kind === 'function') {
          if (typeof val !== 'function') throw new LinkError(`Import ${imp.module}.${imp.name} must be a function`);
          const fid = fnSeq++;
          hostFuncs.set(fid, val);
          importSpecs.push({ module: imp.module, name: imp.name, kind: 'function', fnId: fid });
        } else if (imp.kind === 'memory') {
          if (!(val instanceof Memory)) throw new LinkError(`Import ${imp.module}.${imp.name} must be a WebAssembly.Memory`);
          val._flushToHost();
          importedMemories.push(val);
          importSpecs.push({ module: imp.module, name: imp.name, kind: 'memory', memId: val._memId });
        } else if (imp.kind === 'global') {
          const gv = val instanceof Global ? val.value : val;
          importSpecs.push({ module: imp.module, name: imp.name, kind: 'global', value: encodeArg(gv) });
        }
      }

      let meta;
      try {
        meta = JSON.parse(N('wasm_instantiate', mod._id, JSON.stringify(importSpecs)));
      } catch (e) {
        throw mapError(e);
      }

      this._id = meta.id;
      const exportedMemories = [];
      const exportsObj = Object.create(null);

      const syncMemoriesBeforeCall = () => {
        // Once `.buffer` has been accessed, JS may hold a live TypedArray view across calls,
        // so keep `_dirty` sticky until `_buf` is replaced (e.g. by grow()).
        for (const m of exportedMemories) if (m._dirty) m._flushToHost();
        for (const m of importedMemories) if (m._dirty) m._flushToHost();
      };
      const syncMemoriesAfterCall = () => {
        for (const m of exportedMemories) m._refreshFromHost();
        for (const m of importedMemories) m._refreshFromHost();
      };

      for (const exp of (meta.exports || [])) {
        if (exp.kind === 'memory') {
          const mem = new Memory(null, { instId: this._id, exportName: exp.name, byteLength: exp.byteLength || 0 });
          exportedMemories.push(mem);
          exportsObj[exp.name] = mem;
        } else if (exp.kind === 'global') {
          exportsObj[exp.name] = new Global(null, 0, { instId: this._id, exportName: exp.name, valType: exp.valType, mutable: exp.mutable });
        } else if (exp.kind === 'function') {
          const exportName = exp.name;
          const instId = this._id;
          exportsObj[exportName] = function(...args) {
            syncMemoriesBeforeCall();
            const encoded = args.map(encodeArg);
            let res;
            let pendingCallId = 0;
            try {
              res = JSON.parse(N('wasm_call', instId, exportName, JSON.stringify(encoded)));
              while (res.state === 'host_call') {
                pendingCallId = res.callId;
                syncMemoriesAfterCall();
                const fn = hostFuncs.get(res.fnId);
                if (!fn) throw new RuntimeError(`Unknown host import callback #${res.fnId}`);
                const jsArgs = (res.args || []).map(decodeVal);
                const ret = fn(...jsArgs);
                syncMemoriesBeforeCall();
                const retList = res.resultCount === 0
                  ? []
                  : res.resultCount === 1
                    ? [encodeArg(ret)]
                    : (Array.isArray(ret) ? ret.map(encodeArg) : [encodeArg(ret)]);
                const cid = pendingCallId;
                pendingCallId = 0;
                res = JSON.parse(N('wasm_resume', cid, JSON.stringify(retList)));
              }
            } catch (e) {
              if (pendingCallId) { try { N('wasm_cancel_call', pendingCallId); } catch (_) {} }
              syncMemoriesAfterCall();
              throw mapError(e);
            }
            syncMemoriesAfterCall();
            const vals = (res.results || []).map(decodeVal);
            if (vals.length === 0) return undefined;
            if (vals.length === 1) return vals[0];
            return vals;
          };
        }
      }

      this.exports = Object.freeze(exportsObj);
    }
  }

  function validate(bytes) {
    try {
      const u8 = toBytes(bytes);
      return !!N('wasm_validate', bytesToB64(u8));
    } catch (_) {
      return false;
    }
  }

  function compile(bytes) {
    return new Promise((resolve, reject) => {
      try {
        resolve(new Module(bytes));
      } catch (e) {
        reject(e);
      }
    });
  }

  function instantiate(bytesOrModule, importObject = {}) {
    return new Promise((resolve, reject) => {
      try {
        if (bytesOrModule instanceof Module) {
          resolve(new Instance(bytesOrModule, importObject));
        } else {
          const mod = new Module(bytesOrModule);
          const instance = new Instance(mod, importObject);
          resolve({ module: mod, instance });
        }
      } catch (e) {
        reject(e);
      }
    });
  }

  async function compileStreaming(source) {
    const resp = await source;
    const buf = await resp.arrayBuffer();
    return compile(buf);
  }

  async function instantiateStreaming(source, importObject = {}) {
    const resp = await source;
    const buf = await resp.arrayBuffer();
    return instantiate(buf, importObject);
  }

  const WebAssemblyObj = Object.freeze({
    validate,
    compile,
    instantiate,
    compileStreaming,
    instantiateStreaming,
    Module,
    Instance,
    Memory,
    Global,
    Table,
    CompileError,
    LinkError,
    RuntimeError,
  });

  Object.defineProperty(global, 'WebAssembly', {
    value: WebAssemblyObj,
    writable: true,
    configurable: true,
    enumerable: false,
  });
})();
