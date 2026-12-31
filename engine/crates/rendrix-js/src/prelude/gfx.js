
// ----- rendrix.gfx: shader effects on elements, compute, and GPU statistics -----------------------
// Continues webgpu.js, whose names are in scope. The WGSL contract is in rendrix-gfx's effects.rs.
const { settleCanvas } = env;

/** A shader that did not compile. `messages` locates every problem in the application's code. */
class ShaderError extends Error {
  constructor(label, code, messages, fallback) {
    const lines = code.split('\n');
    const found = messages.filter(m => m.type === 'error').map(m => {
      const own = m.lineNum > 0 && m.lineNum <= lines.length;
      return { type: m.type, message: m.message, line: own ? m.lineNum : 0, column: own ? m.linePos : 0 };
    });
    if (!found.length) found.push({ type: 'error', message: fallback || 'unknown error', line: 0, column: 0 });
    const text = found.map(m => m.line ? `  ${m.line}:${m.column} ${m.message}\n    | ${lines[m.line - 1]}\n    | ${' '.repeat(Math.max(0, m.column - 1))}^` : `  ${m.message}`);
    super(`${label ? `shader '${label}'` : 'shader'} does not compile\n${text.join('\n')}`);
    this.name = 'ShaderError';
    this.messages = found;
  }
}

// ----- uniforms: WGSL types inferred from default values, laid out by the uniform rules -----
const VECTORS = { 1: ['f32', 4, 4], 2: ['vec2f', 8, 8], 3: ['vec3f', 16, 12], 4: ['vec4f', 16, 16], 16: ['mat4x4f', 16, 64] };
function numbers(name, v) {
  if (typeof v === 'string') {
    const c = N('canvas_color', v);
    if (!c) throw new TypeError(`uniform '${name}': '${v}' is not a colour`);
    return c;
  }
  const list = typeof v === 'number' ? [v] : typeof v === 'boolean' ? [+v] : Array.isArray(v) || ArrayBuffer.isView(v) ? Array.from(v, Number) : null;
  if (!list || !VECTORS[list.length] || (list.length === 1 && typeof v === 'object')) throw new TypeError(`uniform '${name}': expected a number, a colour, or 2, 3, 4 or 16 numbers`);
  return list;
}
function uniformLayout(defaults) {
  const fields = new Map();
  let at = 0, align = 16;
  for (const [name, value] of Object.entries(defaults || {})) {
    const count = numbers(name, value).length, [type, a, size] = VECTORS[count];
    at = Math.ceil(at / a) * a;
    fields.set(name, { type, at, count });
    at += size; align = Math.max(align, a);
  }
  return { fields, size: Math.ceil(at / align) * align };
}
function writeUniforms(layout, values, view) {
  for (const [name, value] of Object.entries(values || {})) {
    const f = layout.fields.get(name);
    if (!f) throw new TypeError(`the shader has no uniform '${name}'`);
    const list = numbers(name, value);
    if (list.length !== f.count) throw new TypeError(`uniform '${name}' is a ${f.type}`);
    view.set(list, f.at / 4);
  }
}

// ----- textures -----
const CLEAR = { width: 1, height: 1 };
function upload(source, into) {
  if (source instanceof GPUTexture) return source._h;
  if (source === CLEAR) return handleOf(call('gfx_texture', 1, 1, new Uint8Array(4), into || 0));
  const w = source instanceof HTMLImageElement ? source.naturalWidth : source && source.width, h = source instanceof HTMLImageElement ? source.naturalHeight : source && source.height;
  return handleOf(call('gfx_texture', w, h, pixelsOf(source, 0, 0, w, h), into || 0));
}
function handleOf([handle, kind, message]) {
  if (kind) fail('OperationError', message);
  return handle;
}

const everyShader = new Set();
const ready = () => N('gpu_ready');
const whenReady = f => { if (ready()) f(); else waitingForAdapter.push(() => ready() && f()); };

class Shader {
  constructor(desc) {
    if (!desc || typeof desc.code !== 'string') throw new TypeError('createShader: code is required');
    if (!/\bfn\s+effect\s*\(/.test(desc.code)) throw new TypeError('createShader: the code must define fn effect(in: EffectInput) -> vec4f');
    const textures = Array.isArray(desc.textures) ? Object.fromEntries(desc.textures.map(n => [n, null])) : { ...desc.textures };
    const layout = uniformLayout(desc.uniforms);
    if (layout.size > 4096) throw new RangeError('createShader: uniforms are limited to 4096 bytes');
    this.label = desc.label === undefined ? '' : String(desc.label);
    const state = { code: desc.code, layout, defaults: { ...desc.uniforms }, textures, animate: desc.animate === undefined ? /\.\s*time\b/.test(desc.code) : !!desc.animate, defaultMargin: +desc.margin || 0, defaultBackdropBlur: +desc.backdropBlur || 0, handle: 0, waiting: [], effects: new Set(), disposed: false };
    Object.defineProperty(this, '_s', { value: state });
    this.ready = new Promise((resolve, reject) => { state.resolve = resolve; state.reject = reject; });
    this.ready.catch(() => {}); // reported below, whether or not anyone waits
    everyShader.add(new WeakRef(this));
    whenReady(() => this._compile());
  }
  _compile() {
    const s = this._s;
    if (s.disposed) return;
    const fields = [...s.layout.fields].map(([name, f]) => [name, f.type]);
    const [handle, kind, message, info] = call('gfx_program', s.code, JSON.stringify(fields), s.layout.size, JSON.stringify(Object.keys(s.textures)), this.label);
    if (kind) {
      const error = new ShaderError(this.label, s.code, info ? JSON.parse(info) : [], message);
      console.error(`[rendrix.gfx] ${error.message}`);
      s.waiting = [];
      return s.reject(error);
    }
    s.handle = handle;
    const waiting = s.waiting;
    s.waiting = [];
    for (const e of waiting) e._attach();
    s.resolve(this);
  }
  /** Draw `element` through this shader. An element has one effect; a new one replaces it. */
  apply(element, options = {}) {
    if (!element || !element[ID] || element.nodeType !== 1) throw new TypeError('apply: an element is required');
    if (this._s.disposed) fail('InvalidStateError', 'apply: the shader was disposed');
    const e = new Effect(this, element, options);
    if (element._gfxEffect) element._gfxEffect.dispose();
    Object.defineProperty(element, '_gfxEffect', { value: e, configurable: true, writable: true });
    this._s.effects.add(new WeakRef(e));
    if (this._s.handle) e._attach(); else this._s.waiting.push(e);
    return e;
  }
  /** Remove the shader from every element and free it. */
  dispose() {
    const s = this._s;
    if (s.disposed) return;
    for (const r of [...s.effects]) { const e = r.deref(); if (e) e.dispose(); }
    s.disposed = true;
    if (s.handle) N('gpu_drop', words([s.handle]));
    s.handle = 0;
  }
}

const releasedTextures = new FinalizationRegistry(list => N('gpu_drop', words([list.effect, ...list.owned])));
class Effect {
  constructor(shader, element, { uniforms, textures, animate, margin, backdropBlur } = {}) {
    const s = shader._s;
    this.shader = shader; this.element = element;
    const m = margin === undefined ? s.defaultMargin : (+margin || 0);
    const bb = backdropBlur === undefined ? s.defaultBackdropBlur : Math.max(0, +backdropBlur || 0);
    const state = { data: new Float32Array(s.layout.size / 4), sources: {}, held: { effect: 0, owned: [] }, animate: animate === undefined ? s.animate : !!animate, margin: m, backdropBlur: bb, disposed: false };
    Object.defineProperty(this, '_s', { value: state });
    writeUniforms(s.layout, s.defaults, state.data);
    writeUniforms(s.layout, uniforms, state.data);
    for (const name of Object.keys(s.textures)) state.sources[name] = s.textures[name] || CLEAR;
    this._sources(textures);
    releasedTextures.register(this, state.held, state);
  }
  _sources(textures) {
    const changed = [];
    for (const [name, source] of Object.entries(textures || {})) {
      if (!(name in this._s.sources)) throw new TypeError(`the shader has no texture '${name}'`);
      this._s.sources[name] = source || CLEAR;
      changed.push(name);
    }
    return changed;
  }
  // Texture handles in declaration order, uploading what `names` lists. Uploads go into the
  // texture the name already has when the size allows.
  _textures(names) {
    const s = this._s, old = s.handles || {}, now = {};
    for (const name of Object.keys(s.sources)) {
      const own = old[name] && old[name].own ? old[name].h : 0;
      if (old[name] && !names.includes(name)) { now[name] = old[name]; continue; }
      const h = upload(s.sources[name], own);
      now[name] = { h, own: !(s.sources[name] instanceof GPUTexture) };
    }
    const keep = new Set(Object.values(now).map(t => t.h)), gone = s.held.owned.filter(h => !keep.has(h));
    if (gone.length) N('gpu_drop', words(gone));
    s.handles = now;
    s.held.owned = Object.values(now).filter(t => t.own).map(t => t.h);
    return Object.values(now).map(t => t.h);
  }
  _attach() {
    const s = this._s;
    if (s.disposed) return;
    s.handles = null; s.held.owned = []; s.held.effect = 0;
    const textures = this._textures(Object.keys(s.sources));
    s.held.effect = call('gfx_effect', this.shader._s.handle, this.element[ID], new Uint8Array(s.data.buffer), textures, s.animate, s.margin, s.backdropBlur);
  }
  /** Change uniforms and textures; the others keep their values. */
  set({ uniforms, textures } = {}) {
    const s = this._s;
    if (s.disposed) return this;
    writeUniforms(this.shader._s.layout, uniforms, s.data);
    const changed = this._sources(textures);
    if (s.held.effect) call('gfx_effect_set', s.held.effect, uniforms ? new Uint8Array(s.data.buffer) : null, changed.length ? this._textures(changed) : null);
    return this;
  }
  /** Draw the element without the shader again. */
  dispose() {
    const s = this._s;
    if (s.disposed) return;
    s.disposed = true;
    releasedTextures.unregister(s);
    for (const r of this.shader._s.effects) if (r.deref() === this) this.shader._s.effects.delete(r);
    this.shader._s.waiting = this.shader._s.waiting.filter(e => e !== this);
    if (this.element._gfxEffect === this) this.element._gfxEffect = null;
    if (s.held.effect) N('gfx_detach', this.element[ID], s.held.effect);
    if (s.held.owned.length) N('gpu_drop', words(s.held.owned));
    s.held.effect = 0; s.held.owned = [];
  }
}

// The device was replaced: compile every shader again and put it back on its elements.
function restoreShaders() {
  for (const ref of [...everyShader]) {
    const shader = ref.deref();
    if (!shader || shader._s.disposed) { everyShader.delete(ref); continue; }
    const s = shader._s;
    s.handle = 0;
    s.waiting = [...s.effects].map(r => r.deref()).filter(Boolean);
    shader._compile();
  }
}

// ----- compute -----
let computeDevice = null;
async function deviceForCompute() {
  if (!computeDevice || computeDevice._gone) {
    const adapter = await gpu.requestAdapter();
    if (!adapter) fail('NotSupportedError', 'no GPU is available');
    computeDevice = await adapter.requestDevice({ label: 'rendrix.gfx' });
  }
  return computeDevice;
}
class Compute {
  constructor(desc) {
    if (!desc || typeof desc.code !== 'string') throw new TypeError('createCompute: code is required');
    this.label = desc.label === undefined ? '' : String(desc.label);
    Object.defineProperty(this, '_s', { value: { code: desc.code, entryPoint: desc.entryPoint, constants: desc.constants, built: null, idle: new Map() } });
    this.ready = this._build().then(() => this);
    this.ready.catch(() => {});
  }
  _build() {
    const s = this._s;
    if (s.built && !(s.device && s.device._gone)) return s.built;
    s.device = null;
    s.idle.clear();
    return s.built = deviceForCompute().then(async device => {
      s.device = device;
      device.pushErrorScope('validation');
      const module = device.createShaderModule({ code: s.code, label: this.label }), info = await module.getCompilationInfo();
      const bad = await device.popErrorScope();
      if (bad) throw new ShaderError(this.label, s.code, info.messages, bad.message);
      return { device, pipeline: await device.createComputePipelineAsync({ label: this.label, layout: 'auto', compute: { module, entryPoint: s.entryPoint, constants: s.constants } }) };
    });
  }
  _buffer(device, size, usage) {
    const key = usage + ':' + size, idle = this._s.idle.get(key);
    return { key, buffer: (idle && idle.pop()) || device.createBuffer({ size, usage }) };
  }
  /**
   * Run the shader over `workgroups` with one array per binding of group 0, and resolve with
   * their contents afterwards. `{ uniform: array }` binds a uniform buffer, which is not returned.
   */
  async run(workgroups, buffers = []) {
    const { device, pipeline } = await this._build(), s = this._s;
    const [x, y = 1, z = 1] = typeof workgroups === 'number' ? [workgroups] : workgroups;
    const used = [], take = (size, usage) => { const b = this._buffer(device, size, usage); used.push(b); return b.buffer; };
    const inputs = buffers.map(b => {
      const uniform = !!b && !ArrayBuffer.isView(b), data = uniform ? b.uniform : b;
      if (!ArrayBuffer.isView(data)) throw new TypeError('run: buffers must be typed arrays');
      const size = Math.ceil(data.byteLength / (uniform ? 16 : 4)) * (uniform ? 16 : 4);
      let bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
      if (size !== bytes.length) { const padded = new Uint8Array(size); padded.set(bytes); bytes = padded; }
      return { data, size, bytes, uniform };
    });
    device.pushErrorScope('validation'); device.pushErrorScope('out-of-memory');
    for (const i of inputs) {
      i.gpu = take(i.size, i.uniform ? 0x48 : 0x8c);
      if (i.size) device.queue.writeBuffer(i.gpu, 0, i.bytes);
      if (!i.uniform) i.read = take(i.size, 0x9);
    }
    const encoder = device.createCommandEncoder(), pass = encoder.beginComputePass();
    pass.setPipeline(pipeline);
    if (inputs.length) pass.setBindGroup(0, device.createBindGroup({ layout: pipeline.getBindGroupLayout(0), entries: inputs.map((i, binding) => ({ binding, resource: { buffer: i.gpu } })) }));
    pass.dispatchWorkgroups(x, y, z);
    pass.end();
    for (const i of inputs) if (i.read) encoder.copyBufferToBuffer(i.gpu, 0, i.read, 0, i.size);
    device.queue.submit([encoder.finish()]);
    const [memory, invalid] = await Promise.all([device.popErrorScope(), device.popErrorScope()]);
    if (memory || invalid) fail('OperationError', (memory || invalid).message);
    const results = await Promise.all(inputs.filter(i => i.read).map(async i => {
      await i.read.mapAsync(1);
      const Type = i.data.constructor === DataView ? Uint8Array : i.data.constructor;
      const out = new Type(i.read.getMappedRange().slice(0, i.data.byteLength));
      i.read.unmap();
      return out;
    }));
    // Only buffers of a finished run are used again.
    if (!s.disposed) for (const { key, buffer } of used) s.idle.set(key, [...(s.idle.get(key) || []), buffer].slice(-4));
    return results;
  }
  dispose() {
    const s = this._s;
    s.disposed = true;
    for (const list of s.idle.values()) for (const b of list) b.destroy();
    s.idle.clear();
  }
}

// ----- studio-grade built-in shader presets --------------------------------------------------
const presets = Object.freeze({
  /** Optical Apple-style Liquid Glass: superellipse bevel refraction, RGB chromatic dispersion,
   *  Dual-Kawase frosted interior, Fresnel edge specular, and live GPU pointer caustics. */
  liquidGlass(opts = {}) {
    return new Shader({
      label: 'preset:liquidGlass',
      backdropBlur: opts.blur === undefined ? 18 : +opts.blur,
      animate: false,
      uniforms: {
        tint: opts.tint === undefined ? 'rgba(255, 255, 255, 0.10)' : opts.tint,
        accent: opts.accent === undefined ? 'rgba(180, 225, 255, 1.0)' : opts.accent,
        refraction: opts.refraction === undefined ? 18.0 : +opts.refraction,
        dispersion: opts.dispersion === undefined ? 4.5 : +opts.dispersion,
        bevel: opts.bevel === undefined ? 26.0 : +opts.bevel,
        vibrancy: opts.vibrancy === undefined ? 1.35 : +opts.vibrancy,
        specular: opts.specular === undefined ? 1.0 : +opts.specular,
        pointerRadius: opts.pointerRadius === undefined ? 150.0 : +opts.pointerRadius,
      },
      code: `
fn effect(in: EffectInput) -> vec4f {
  let halfSize = in.size * 0.5;
  let p = in.position - halfSize;
  let d = sdfBox(p, halfSize, in.radii, in.cornerShape);
  let eps = 1.5;
  let gx = sdfBox(p + vec2f(eps, 0.0), halfSize, in.radii, in.cornerShape)
         - sdfBox(p - vec2f(eps, 0.0), halfSize, in.radii, in.cornerShape);
  let gy = sdfBox(p + vec2f(0.0, eps), halfSize, in.radii, in.cornerShape)
         - sdfBox(p - vec2f(0.0, eps), halfSize, in.radii, in.cornerShape);
  let n2 = normalize(vec2f(gx, gy) + vec2f(1e-5, 0.0));

  let bevelPx = max(u.bevel, 4.0);
  let edgeDepth = clamp(-d / bevelPx, 0.0, 1.0);
  let slope = pow(1.0 - edgeDepth, 2.2);
  let refractPx = n2 * (slope * u.refraction);
  let dispPx = n2 * (slope * u.dispersion);

  let uvBase = in.uv - refractPx / max(in.size, vec2f(1.0));
  let duv = dispPx / max(in.size, vec2f(1.0));

  let sharpR = sampleBackdrop(uvBase + duv).r;
  let sharpG = sampleBackdrop(uvBase).g;
  let sharpB = sampleBackdrop(uvBase - duv).b;
  let blurR = sampleBackdropBlur(uvBase + duv * 0.7).r;
  let blurG = sampleBackdropBlur(uvBase).g;
  let blurB = sampleBackdropBlur(uvBase - duv * 0.7).b;

  let rimClarity = smoothstep(0.55, 0.0, edgeDepth) * 0.58;
  var glass = mix(vec3f(blurR, blurG, blurB), vec3f(sharpR, sharpG, sharpB), rimClarity);

  let luma = dot(glass, vec3f(0.2126, 0.7152, 0.0722));
  glass = mix(vec3f(luma), glass, u.vibrancy);
  glass = mix(glass, u.tint.rgb, u.tint.a);

  let lightDir = normalize(vec2f(-0.55, -0.83));
  let rimMask = smoothstep(bevelPx * 0.65, 0.0, -d);
  let hairline = smoothstep(2.2, 0.0, abs(d + 0.8));
  let specTop = pow(max(dot(n2, lightDir), 0.0), 2.5);
  let specBot = pow(max(dot(n2, -lightDir), 0.0), 3.0) * 0.35;
  glass += vec3f(1.0) * (rimMask * (0.06 + 0.28 * specTop + 0.14 * specBot) + hairline * (0.20 + 0.48 * specTop)) * u.specular;

  let ptrPx = in.pointer * in.size;
  let ptrDist = length(in.position - ptrPx);
  let ptrSoft = exp(-ptrDist * ptrDist / max(u.pointerRadius * u.pointerRadius, 400.0));
  let ptrRim = exp(-ptrDist / (u.pointerRadius * 0.9)) * hairline;
  let ptrActive = mix(0.25, 1.0, in.pointerInside) * (1.0 + 0.35 * in.pointerPressed);
  glass += u.accent.rgb * (ptrSoft * 0.16 + ptrRim * 0.55) * ptrActive * u.specular;

  let fg = sampleContent(in.uv);
  let outRgb = fg.rgb + glass * (1.0 - fg.a);
  return vec4f(clamp(outRgb, vec3f(0.0), vec3f(1.0)), 1.0);
}`,
    });
  },

  /** Iridescent prismatic titanium/foil sheen reactive to GPU-tracked pointer position. */
  holographic(opts = {}) {
    return new Shader({
      label: 'preset:holographic',
      uniforms: {
        intensity: opts.intensity === undefined ? 0.55 : +opts.intensity,
        speed: opts.speed === undefined ? 0.45 : +opts.speed,
        scale: opts.scale === undefined ? 2.4 : +opts.scale,
        sparkle: opts.sparkle === undefined ? 0.22 : +opts.sparkle,
      },
      code: `
fn rx_hash21(p: vec2f) -> f32 {
  var q = fract(p * vec2f(123.34, 456.21));
  q += dot(q, q + 45.32);
  return fract(q.x * q.y);
}
fn effect(in: EffectInput) -> vec4f {
  let base = sampleContent(in.uv);
  let halfSize = in.size * 0.5;
  let d = sdfBox(in.position - halfSize, halfSize, in.radii, in.cornerShape);
  let cursor = mix(vec2f(0.5 + 0.28 * sin(in.time * u.speed), 0.5 + 0.22 * cos(in.time * u.speed * 0.8)), clamp(in.pointer, vec2f(0.0), vec2f(1.0)), in.pointerInside);
  let rel = in.uv - cursor;
  let angle = dot(in.uv * u.scale, normalize(vec2f(0.8, 0.6) + rel * 1.4));
  let phase = angle + length(rel) * 1.8 + in.time * u.speed * 0.35;
  let rainbow = 0.5 + 0.5 * cos(6.2831853 * (phase + vec3f(0.0, 0.33, 0.67)));
  let sheen = exp(-dot(rel, rel) * 3.2) * 0.85 + 0.25;
  let cell = floor(in.position * 0.35);
  let spark = pow(rx_hash21(cell + floor(cursor * 14.0)), 18.0) * u.sparkle * (0.4 + sheen);
  let border = smoothstep(2.2, 0.0, abs(d + 1.0));
  let foil = rainbow * sheen * u.intensity + vec3f(spark) + rainbow * border * 0.55;
  let rgb = base.rgb + foil * base.a * 0.65;
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), base.a);
}`,
    });
  },

  /** Cursor-tracked radial spotlight with illuminated superellipse glass border (Linear/Raycast style). */
  spotlight(opts = {}) {
    return new Shader({
      label: 'preset:spotlight',
      animate: false,
      uniforms: {
        color: opts.color === undefined ? 'rgba(110, 175, 255, 1.0)' : opts.color,
        radius: opts.radius === undefined ? 220.0 : +opts.radius,
        intensity: opts.intensity === undefined ? 0.26 : +opts.intensity,
        borderBoost: opts.borderBoost === undefined ? 0.85 : +opts.borderBoost,
      },
      code: `
fn effect(in: EffectInput) -> vec4f {
  let base = sampleContent(in.uv);
  let halfSize = in.size * 0.5;
  let d = sdfBox(in.position - halfSize, halfSize, in.radii, in.cornerShape);
  let ptrPx = in.pointer * in.size;
  let dist = length(in.position - ptrPx);
  let r = max(u.radius, 20.0);
  let glow = exp(-dist * dist / (r * r));
  let rim = smoothstep(2.0, 0.0, abs(d + 0.9)) * exp(-dist / (r * 0.85));
  let engaged = mix(0.18, 1.0, in.pointerInside) * (1.0 + 0.25 * in.pointerPressed);
  let add = u.color.rgb * (glow * u.intensity + rim * u.borderBoost) * engaged;
  let rgb = base.rgb + add * max(base.a, rim);
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), max(base.a, rim * engaged * 0.8));
}`,
    });
  },

  /** Flowing animated domain-warped aurora borealis ribbons behind element content. */
  aurora(opts = {}) {
    return new Shader({
      label: 'preset:aurora',
      uniforms: {
        colorA: opts.colorA === undefined ? '#0b1026' : opts.colorA,
        colorB: opts.colorB === undefined ? '#16d6a8' : opts.colorB,
        colorC: opts.colorC === undefined ? '#6e56ff' : opts.colorC,
        speed: opts.speed === undefined ? 0.45 : +opts.speed,
        intensity: opts.intensity === undefined ? 0.85 : +opts.intensity,
      },
      code: `
fn effect(in: EffectInput) -> vec4f {
  let t = in.time * u.speed;
  let uv = in.uv;
  let w1 = sin(uv.x * 4.2 + t * 1.1 + sin(uv.y * 3.1 - t * 0.7));
  let w2 = cos(uv.x * 3.1 - t * 0.8 + sin(uv.y * 4.5 + t * 0.9));
  let ribbon1 = exp(-pow((uv.y - 0.36 - 0.16 * w1) * 4.2, 2.0));
  let ribbon2 = exp(-pow((uv.y - 0.62 - 0.18 * w2) * 3.8, 2.0));
  var bg = u.colorA.rgb * (0.8 + 0.3 * (1.0 - uv.y));
  bg += u.colorB.rgb * ribbon1 * u.intensity * 0.75;
  bg += u.colorC.rgb * ribbon2 * u.intensity * 0.80;
  let fg = sampleContent(uv);
  let rgb = fg.rgb + bg * (1.0 - fg.a);
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}`,
    });
  },

  /** Smooth animated 4-point organic mesh gradient with subtle film-grain anti-banding. */
  meshGradient(opts = {}) {
    return new Shader({
      label: 'preset:meshGradient',
      uniforms: {
        color1: opts.color1 === undefined ? '#1a1040' : opts.color1,
        color2: opts.color2 === undefined ? '#4f46e5' : opts.color2,
        color3: opts.color3 === undefined ? '#06b6d4' : opts.color3,
        color4: opts.color4 === undefined ? '#ec4899' : opts.color4,
        speed: opts.speed === undefined ? 0.35 : +opts.speed,
        grain: opts.grain === undefined ? 0.025 : +opts.grain,
      },
      code: `
fn effect(in: EffectInput) -> vec4f {
  let t = in.time * u.speed;
  let uv = in.uv;
  let p1 = vec2f(0.22 + 0.16 * sin(t * 0.9), 0.25 + 0.14 * cos(t * 0.7));
  let p2 = vec2f(0.78 + 0.14 * cos(t * 0.8), 0.24 + 0.16 * sin(t * 1.1));
  let p3 = vec2f(0.25 + 0.15 * cos(t * 1.0), 0.78 + 0.13 * sin(t * 0.6));
  let p4 = vec2f(0.76 + 0.16 * sin(t * 0.7), 0.76 + 0.15 * cos(t * 0.9));
  let w1 = exp(-dot(uv - p1, uv - p1) * 3.0);
  let w2 = exp(-dot(uv - p2, uv - p2) * 3.0);
  let w3 = exp(-dot(uv - p3, uv - p3) * 3.0);
  let w4 = exp(-dot(uv - p4, uv - p4) * 3.0);
  let sum = max(w1 + w2 + w3 + w4, 1e-4);
  var bg = (u.color1.rgb * w1 + u.color2.rgb * w2 + u.color3.rgb * w3 + u.color4.rgb * w4) / sum;
  let n = fract(sin(dot(in.position, vec2f(12.9898, 78.233))) * 43758.5453) - 0.5;
  bg += vec3f(n * u.grain);
  let fg = sampleContent(uv);
  let rgb = fg.rgb + bg * (1.0 - fg.a);
  return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}`,
    });
  },

  /** Interactive chromatic ripple distorting backdrop & content from the live pointer position. */
  chromaticRipple(opts = {}) {
    return new Shader({
      label: 'preset:chromaticRipple',
      uniforms: {
        amplitude: opts.amplitude === undefined ? 0.012 : +opts.amplitude,
        frequency: opts.frequency === undefined ? 26.0 : +opts.frequency,
        speed: opts.speed === undefined ? 4.5 : +opts.speed,
        aberration: opts.aberration === undefined ? 0.004 : +opts.aberration,
      },
      code: `
fn effect(in: EffectInput) -> vec4f {
  let center = mix(vec2f(0.5, 0.5), clamp(in.pointer, vec2f(0.0), vec2f(1.0)), in.pointerInside);
  let aspect = vec2f(in.size.x / max(in.size.y, 1.0), 1.0);
  let delta = (in.uv - center) * aspect;
  let dist = length(delta);
  let dir = delta / max(dist, 1e-4) / aspect;
  let boost = 1.0 + 0.85 * in.pointerPressed;
  let wave = sin(dist * u.frequency - in.time * u.speed) * exp(-dist * 3.5);
  let off = dir * (wave * u.amplitude * boost);
  let chr = dir * (u.aberration * boost * (0.4 + abs(wave) * 2.0));
  let r = sampleContent(in.uv + off + chr);
  let g = sampleContent(in.uv + off);
  let b = sampleContent(in.uv + off - chr);
  return vec4f(r.r, g.g, b.b, max(max(r.a, g.a), b.a));
}`,
    });
  },

  /** Multi-ring HDR emissive neon bloom that bleeds outside the element border box. */
  neonBloom(opts = {}) {
    const margin = opts.margin === undefined ? 20 : +opts.margin;
    return new Shader({
      label: 'preset:neonBloom',
      margin,
      animate: false,
      uniforms: {
        color: opts.color === undefined ? '#38bdf8' : opts.color,
        intensity: opts.intensity === undefined ? 1.15 : +opts.intensity,
        spread: opts.spread === undefined ? 10.0 : +opts.spread,
      },
      code: `
fn effect(in: EffectInput) -> vec4f {
  let base = sampleContent(in.uv);
  var glow = vec3f(0.0);
  var glowA = 0.0;
  let inv = vec2f(1.0) / max(in.size, vec2f(1.0));
  for (var ring = 1; ring <= 2; ring = ring + 1) {
    let rad = u.spread * f32(ring) * 0.55;
    let w = select(0.55, 0.35, ring == 2) / 8.0;
    for (var k = 0; k < 8; k = k + 1) {
      let a = f32(k) * 0.78539816 + f32(ring) * 0.39269908;
      let s = sampleContent(in.uv + vec2f(cos(a), sin(a)) * rad * inv);
      glow += s.rgb * w;
      glowA += s.a * w;
    }
  }
  let halo = mix(glow, u.color.rgb * glowA, 0.55) * u.intensity;
  let outRgb = base.rgb + halo * (1.0 - base.a * 0.35);
  return vec4f(clamp(outRgb, vec3f(0.0), vec3f(1.0)), clamp(max(base.a, glowA * u.intensity), 0.0, 1.0));
}`,
    });
  },

  /** Retro barrel-curved CRT display with phosphor scanlines, RGB aberration, and vignette. */
  crt(opts = {}) {
    return new Shader({
      label: 'preset:crt',
      uniforms: {
        curvature: opts.curvature === undefined ? 0.14 : +opts.curvature,
        scanline: opts.scanline === undefined ? 0.18 : +opts.scanline,
        aberration: opts.aberration === undefined ? 0.0025 : +opts.aberration,
        vignette: opts.vignette === undefined ? 0.28 : +opts.vignette,
      },
      code: `
fn effect(in: EffectInput) -> vec4f {
  let c = in.uv * 2.0 - vec2f(1.0);
  let r2 = dot(c, c);
  let warped = c * (1.0 + u.curvature * r2);
  let uv = warped * 0.5 + vec2f(0.5);
  if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
    return vec4f(0.02, 0.02, 0.03, 1.0);
  }
  let r = sampleContent(uv + vec2f(u.aberration, 0.0)).r;
  let g = sampleContent(uv).g;
  let b = sampleContent(uv - vec2f(u.aberration, 0.0)).b;
  let scan = 1.0 - u.scanline * (0.5 + 0.5 * sin(uv.y * in.size.y * 3.14159));
  let vig = clamp(1.0 - r2 * u.vignette, 0.2, 1.0);
  return vec4f(vec3f(r, g, b) * scan * vig, 1.0);
}`,
    });
  },
});

const gfx = {
  get supported() { return ready(); },
  get adapter() { const raw = N('gpu_adapter'); return raw ? new GPUAdapter(JSON.parse(raw)).info : null; },
  stats: () => JSON.parse(N('gpu_stats')),
  get memoryBudget() { return N('gpu_budget', 0); },
  set memoryBudget(bytes) {
    if (!(bytes > 0)) throw new RangeError('memoryBudget must be a positive number of bytes');
    N('gpu_budget', +bytes);
  },
  createShader: desc => new Shader(desc),
  createCompute: desc => new Compute(desc),
  presets,
};
return { gpu, classes, gfx, event: (kind, data, reason) => { event(kind, data, reason); if (kind === 'attached' && reason !== undefined) restoreShaders(); } };
