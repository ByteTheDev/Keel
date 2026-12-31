// ---------------------------------------------------------------------------------------------
// DOM: wrappers over the native arena DOM. A wrapper is just a handle (node id); identity is
// preserved through a weak cache so `el === el` and expando properties/listeners survive.
// ---------------------------------------------------------------------------------------------

const ID = ID_SYMBOL;
const TREE_GROUP = Symbol('rendrix.group');
const wrapperCache = new Map();
const registry = typeof FinalizationRegistry === 'function'
  ? new FinalizationRegistry(id => {
      const r = wrapperCache.get(id);
      if (r && !r.deref()) wrapperCache.delete(id);
      N('release', id);
    })
  : null;

// Wrappers of nodes in the document are held strongly in `strongWrappers` so identity, expandos
// and listeners survive GC. Wrappers of nodes in a detached tree share a per-tree `Set` stored on
// each wrapper via `TREE_GROUP` and indexed weakly by root id in `detachedGroups`: holding ANY
// wrapper in a detached tree keeps every wrapped descendant (and its listeners) alive, while once
// script drops the whole detached tree the group, wrappers and self-referencing listeners form a
// closed JS cycle that QuickJS collects and frees natively.
const strongWrappers = new Map();
const detachedGroups = new Map();
const groupRegistry = typeof FinalizationRegistry === 'function'
  ? new FinalizationRegistry(rootId => {
      const r = detachedGroups.get(rootId);
      if (r && !r.deref()) detachedGroups.delete(rootId);
    })
  : null;

function detachFromGroup(w, old) {
  old.delete(w);
  if (old.size === 0) {
    const ref = detachedGroups.get(old._root);
    if (ref && ref.deref() === old) detachedGroups.delete(old._root);
  }
}

function joinDetachedGroup(w, rootId) {
  const ref = detachedGroups.get(rootId);
  let g = ref && ref.deref();
  const old = w[TREE_GROUP];
  if (old && old === g) return;
  if (old) detachFromGroup(w, old);
  if (!g) {
    g = new Set();
    g._root = rootId;
    detachedGroups.set(rootId, new WeakRef(g));
    if (groupRegistry) groupRegistry.register(g, rootId);
  }
  g.add(w);
  w[TREE_GROUP] = g;
}

function syncGroup(g) {
  if (!g) return;
  for (const w of [...g]) {
    const id = w[ID];
    if (N('is_connected', id)) {
      g.delete(w);
      w[TREE_GROUP] = null;
      strongWrappers.set(id, w);
    } else {
      const r = N('root_of', id);
      if (r !== g._root) joinDetachedGroup(w, r);
    }
  }
  if (g.size === 0) {
    const ref = detachedGroups.get(g._root);
    if (ref && ref.deref() === g) detachedGroups.delete(g._root);
  }
}

function adopt(obj, id) {
  Object.defineProperty(obj, ID, { value: id });
  N('retain', id);
  wrapperCache.set(id, new WeakRef(obj));
  if (registry) registry.register(obj, id);
  if (N('is_connected', id)) strongWrappers.set(id, obj);
  else joinDetachedGroup(obj, N('root_of', id));
  return obj;
}
function upgradePending() {}
function reconcileStrong() {
  const moved = N('take_detached_wrapped');
  for (let i = 0; i < moved.length; i += 2) {
    const id = moved[i], rootId = moved[i + 1];
    let w = strongWrappers.get(id);
    if (w) strongWrappers.delete(id);
    else { const r = wrapperCache.get(id); w = r && r.deref(); }
    if (w) joinDetachedGroup(w, rootId);
  }
}
function nodesFreed() {
  for (const id of N('take_freed')) {
    strongWrappers.delete(id);
    wrapperCache.delete(id);
    detachedGroups.delete(id);
  }
}

function deliverScrollEvents() {
  const ids = N('take_scrolled');
  if (!ids.length) return;
  const docEl = document.documentElement;
  const docElId = docEl ? docEl[ID] : -1;
  for (const id of ids) {
    if (id === docElId || id === document[ID]) {
      const ev = new Event('scroll', { bubbles: true, cancelable: false });
      ev.isTrusted = true;
      document.dispatchEvent(ev);
    } else {
      const el = wrap(id);
      if (el) {
        const ev = new Event('scroll', { bubbles: false, cancelable: false });
        ev.isTrusted = true;
        el.dispatchEvent(ev);
      }
    }
  }
}

// Run a mutating native op and surface native errors as DOMException.
function mut(op, ...args) {
  try { return N(op, ...args); }
  catch (e) {
    const m = /^(\w+Error): ?([\s\S]*)$/.exec(e && e.message || '');
    if (m) throw new DOMException(m[2], m[1]);
    throw e;
  }
}

const kebab = s => s.replace(/[A-Z]/g, m => '-' + m.toLowerCase());
const camel = s => s.replace(/-([a-z])/g, (_, c) => c.toUpperCase());

class NodeList extends Array {
  static get [Symbol.species]() { return Array; }
  item(i) { return this[i] || null; }
}
class HTMLCollection extends NodeList {
  namedItem(name) { return this.find(e => e.id === name || e.getAttribute('name') === name) || null; }
}

function wrap(id) {
  if (id === null || id === undefined) return null;
  const r = wrapperCache.get(id);
  const hit = r && r.deref();
  if (hit) return hit;
  const type = N('node_type', id);
  if (type === 1) {
    const tag = N('tag', id);
    const obj = Object.create(elementClass(tag).prototype);
    obj._tag = tag;
    obj._upperTag = tag ? tag.toUpperCase() : '';
    return adopt(obj, id);
  }
  let proto;
  if (type === 3) proto = Text.prototype;
  else if (type === 8) proto = Comment.prototype;
  else if (type === 9) proto = Document.prototype;
  else proto = DocumentFragment.prototype;
  return adopt(Object.create(proto), id);
}
const wrapAll = ids => ids.map(wrap);
const idOf = n => { if (!n || n[ID] === undefined) throw new TypeError('argument is not a Node'); return n[ID]; };

function toNode(x) { return x instanceof Node ? x : document.createTextNode(String(x)); }

// ----- Node -----------------------------------------------------------------------------------

class Node extends EventTarget {
  static ELEMENT_NODE = 1; static TEXT_NODE = 3; static COMMENT_NODE = 8; static DOCUMENT_NODE = 9; static DOCUMENT_FRAGMENT_NODE = 11;
  static DOCUMENT_POSITION_DISCONNECTED = 1; static DOCUMENT_POSITION_PRECEDING = 2; static DOCUMENT_POSITION_FOLLOWING = 4;
  static DOCUMENT_POSITION_CONTAINS = 8; static DOCUMENT_POSITION_CONTAINED_BY = 16;
  get nodeType() { return N('node_type', this[ID]); }
  get nodeName() {
    switch (this.nodeType) { case 1: return this.tagName; case 3: return '#text'; case 8: return '#comment'; case 9: return '#document'; default: return '#document-fragment'; }
  }
  get nodeValue() { return N('text_data', this[ID]); }
  set nodeValue(v) { if (this.nodeType === 3 || this.nodeType === 8) N('set_text_data', this[ID], String(v)); }
  get parentNode() { return wrap(N('parent', this[ID])); }
  get parentElement() { const p = this.parentNode; return p && p.nodeType === 1 ? p : null; }
  get firstChild() { return wrap(N('first_child', this[ID])); }
  get lastChild() { return wrap(N('last_child', this[ID])); }
  get nextSibling() { return wrap(N('next_sibling', this[ID])); }
  get previousSibling() { return wrap(N('prev_sibling', this[ID])); }
  get childNodes() { return NodeList.from(wrapAll(N('children', this[ID]))); }
  get isConnected() { return N('is_connected', this[ID]); }
  get ownerDocument() { return this.nodeType === 9 ? null : document; }
  get baseURI() { return location.href; }
  hasChildNodes() { return N('first_child', this[ID]) !== null; }
  appendChild(c) { const g = c && c[TREE_GROUP]; mut('append_child', this[ID], idOf(c)); if (g) syncGroup(g); return c; }
  insertBefore(c, ref) { const g = c && c[TREE_GROUP]; mut('insert_before', this[ID], idOf(c), ref ? idOf(ref) : null); if (g) syncGroup(g); return c; }
  removeChild(c) { mut('remove_child', this[ID], idOf(c)); return c; }
  replaceChild(n, o) { const g = n && n[TREE_GROUP]; mut('replace_child', this[ID], idOf(n), idOf(o)); if (g) syncGroup(g); return o; }
  cloneNode(deep = false) { return wrap(N('clone_node', this[ID], !!deep)); }
  contains(o) { return !!o && N('contains', this[ID], idOf(o)); }
  getRootNode() { let n = this; while (n.parentNode) n = n.parentNode; return n; }
  isSameNode(o) { return this === o; }
  isEqualNode(o) { return !!o && this.nodeType === o.nodeType && (this.nodeType === 1 ? this.outerHTML === o.outerHTML : this.textContent === o.textContent); }
  normalize() {}
  compareDocumentPosition(o) {
    if (this === o) return 0;
    const aid = this[ID], bid = idOf(o);
    if (N('contains', aid, bid)) return 20;
    if (N('contains', bid, aid)) return 10;
    const pa = [], pb = [];
    for (let cur = aid; cur !== null && cur !== undefined; cur = N('parent', cur)) pa.push(cur);
    for (let cur = bid; cur !== null && cur !== undefined; cur = N('parent', cur)) pb.push(cur);
    if (pa[pa.length - 1] !== pb[pb.length - 1]) return 1 | 32 | (aid < bid ? 4 : 2);
    let ia = pa.length - 1, ib = pb.length - 1;
    while (ia > 0 && ib > 0 && pa[ia - 1] === pb[ib - 1]) { ia--; ib--; }
    const lca = pa[ia];
    const ca = pa[ia - 1], cb = pb[ib - 1];
    const kids = N('children', lca);
    return kids.indexOf(ca) < kids.indexOf(cb) ? 4 : 2;
  }
  get textContent() { return this.nodeType === 9 ? null : N('text_content', this[ID]); }
  set textContent(v) { if (this.nodeType === 9) return; N('set_text_content', this[ID], v == null ? '' : String(v)); }
  _eventParent() { const p = N('parent', this[ID]); return p === null ? null : wrap(p); }
}

class CharacterData extends Node {
  get data() { return N('text_data', this[ID]); }
  set data(v) { N('set_text_data', this[ID], String(v)); }
  get length() { return this.data.length; }
  get nextElementSibling() { let n = this.nextSibling; while (n && n.nodeType !== 1) n = n.nextSibling; return n; }
  get previousElementSibling() { let n = this.previousSibling; while (n && n.nodeType !== 1) n = n.previousSibling; return n; }
  appendData(s) { this.data += s; }
  substringData(o, c) { return this.data.substr(o, c); }
  remove() { const p = this.parentNode; if (p) p.removeChild(this); }
}
class Text extends CharacterData {
  constructor(data = '') { super(); adopt(this, N('create_text', String(data))); }
  get nodeType() { return 3; }
  get wholeText() { return this.data; }
}
class Comment extends CharacterData {
  constructor(data = '') { super(); adopt(this, N('create_comment', String(data))); }
  get nodeType() { return 8; }
}

function nodesToInsertable(nodes) {
  if (nodes.length === 1) return toNode(nodes[0]);
  const f = document.createDocumentFragment();
  for (const n of nodes) f.appendChild(toNode(n));
  return f;
}

// ParentNode / ChildNode mixins
function parentNodeMixin(P) {
  Object.defineProperties(P, {
    children: { get() { return HTMLCollection.from(wrapAll(N('children', this[ID])).filter(n => n.nodeType === 1)); }, configurable: true },
    childElementCount: { get() { let n = 0; for (const id of N('children', this[ID])) if (N('node_type', id) === 1) n++; return n; }, configurable: true },
    firstElementChild: { get() { for (const id of N('children', this[ID])) if (N('node_type', id) === 1) return wrap(id); return null; }, configurable: true },
    lastElementChild: { get() { const kids = N('children', this[ID]); for (let i = kids.length - 1; i >= 0; i--) if (N('node_type', kids[i]) === 1) return wrap(kids[i]); return null; }, configurable: true },
  });
  P.querySelector = function (sel) { return wrap(mut('query', this[ID], String(sel))); };
  P.querySelectorAll = function (sel) { return NodeList.from(wrapAll(mut('query_all', this[ID], String(sel)))); };
  P.append = function (...nodes) { if (nodes.length) this.appendChild(nodesToInsertable(nodes)); };
  P.prepend = function (...nodes) {
    if (!nodes.length) return;
    let first = this.firstChild;
    while (first && nodes.includes(first)) first = first.nextSibling;
    this.insertBefore(nodesToInsertable(nodes), first);
  };
  P.replaceChildren = function (...nodes) { N('set_text_content', this[ID], ''); if (nodes.length) this.append(...nodes); };
}
function childNodeMixin(P) {
  P.remove = function () { const p = this.parentNode; if (p) p.removeChild(this); };
  P.before = function (...nodes) {
    const p = this.parentNode;
    if (!p || !nodes.length) return;
    let ref = this;
    while (ref && nodes.includes(ref)) ref = ref.nextSibling;
    p.insertBefore(nodesToInsertable(nodes), ref);
  };
  P.after = function (...nodes) {
    const p = this.parentNode;
    if (!p || !nodes.length) return;
    let next = this.nextSibling;
    while (next && nodes.includes(next)) next = next.nextSibling;
    p.insertBefore(nodesToInsertable(nodes), next);
  };
  P.replaceWith = function (...nodes) {
    const p = this.parentNode;
    if (!p) return;
    let next = this.nextSibling;
    while (next && nodes.includes(next)) next = next.nextSibling;
    const node = nodes.length ? nodesToInsertable(nodes) : null;
    if (this.parentNode === p) p.removeChild(this);
    if (node) p.insertBefore(node, next);
  };
}
childNodeMixin(CharacterData.prototype);

class DocumentFragment extends Node {
  constructor() { super(); adopt(this, N('create_fragment')); }
  get nodeType() { return 11; }
  getElementById(id) {
    const esc = String(id).replace(/\\/g, '\\\\').replace(/"/g, '\\"');
    return this.querySelector(`[id="${esc}"]`);
  }
}
parentNodeMixin(DocumentFragment.prototype);

// ----- Range / Selection (minimal but functional) --------------------------------------
let designModeValue = 'off';

function nodeLength(n) {
  if (!n) return 0;
  if (n.nodeType === 3 || n.nodeType === 8) return (n.data || '').length;
  return n.childNodes ? n.childNodes.length : 0;
}
function textIn(node) {
  if (!node) return '';
  if (node.nodeType === 3) return node.data || '';
  if (node.nodeType === 1 || node.nodeType === 11 || node.nodeType === 9) {
    let s = '';
    for (const c of node.childNodes || []) s += textIn(c);
    return s;
  }
  return '';
}

class Range {
  constructor() { this.startContainer = null; this.startOffset = 0; this.endContainer = null; this.endOffset = 0; }
  get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
  get commonAncestorContainer() {
    if (!this.startContainer || !this.endContainer) return null;
    if (this.startContainer === this.endContainer) return this.startContainer;
    // Walk up from start until it contains end.
    let n = this.startContainer;
    while (n) { if (n.contains && n.contains(this.endContainer)) return n; n = n.parentNode; }
    return document;
  }
  setStart(n, o) { this.startContainer = n; this.startOffset = Math.max(0, Math.min(o | 0, nodeLength(n))); if (!this.endContainer) { this.endContainer = n; this.endOffset = this.startOffset; } }
  setEnd(n, o) { this.endContainer = n; this.endOffset = Math.max(0, Math.min(o | 0, nodeLength(n))); if (!this.startContainer) { this.startContainer = n; this.startOffset = this.endOffset; } }
  setStartBefore(n) { const p = n.parentNode; this.setStart(p, [...(p.childNodes || [])].indexOf(n)); }
  setStartAfter(n) { const p = n.parentNode; this.setStart(p, [...(p.childNodes || [])].indexOf(n) + 1); }
  setEndBefore(n) { const p = n.parentNode; this.setEnd(p, [...(p.childNodes || [])].indexOf(n)); }
  setEndAfter(n) { const p = n.parentNode; this.setEnd(p, [...(p.childNodes || [])].indexOf(n) + 1); }
  selectNode(n) { this.setStartBefore(n); this.setEndAfter(n); }
  selectNodeContents(n) {
    this.startContainer = n; this.startOffset = 0;
    this.endContainer = n; this.endOffset = nodeLength(n);
  }
  collapse(toStart = false) {
    if (toStart) { this.endContainer = this.startContainer; this.endOffset = this.startOffset; }
    else { this.startContainer = this.endContainer; this.startOffset = this.endOffset; }
  }
  cloneRange() { const r = new Range(); r.startContainer = this.startContainer; r.startOffset = this.startOffset; r.endContainer = this.endContainer; r.endOffset = this.endOffset; return r; }
  toString() {
    if (!this.startContainer) return '';
    if (this.startContainer === this.endContainer && this.startContainer.nodeType === 3) {
      return (this.startContainer.data || '').slice(this.startOffset, this.endOffset);
    }
    // Best-effort: text of the common ancestor (covers selectAllChildren + simple ranges).
    const root = this.commonAncestorContainer;
    return textIn(root);
  }
}

const docSelectionRanges = [];
class Selection {
  get rangeCount() { return docSelectionRanges.length; }
  get anchorNode() { return docSelectionRanges.length ? docSelectionRanges[0].startContainer : null; }
  get focusNode() { return docSelectionRanges.length ? docSelectionRanges[0].endContainer : null; }
  get anchorOffset() { return docSelectionRanges.length ? docSelectionRanges[0].startOffset : 0; }
  get focusOffset() { return docSelectionRanges.length ? docSelectionRanges[0].endOffset : 0; }
  get isCollapsed() { return !docSelectionRanges.length || docSelectionRanges[0].collapsed; }
  getRangeAt(i) {
    if (i < 0 || i >= docSelectionRanges.length) throw new DOMException('Invalid range index', 'IndexSizeError');
    return docSelectionRanges[i];
  }
  addRange(r) { if (r instanceof Range) { docSelectionRanges.length = 0; docSelectionRanges.push(r.cloneRange()); } }
  removeAllRanges() { docSelectionRanges.length = 0; }
  removeRange(r) { const i = docSelectionRanges.indexOf(r); if (i >= 0) docSelectionRanges.splice(i, 1); }
  collapse(n, o = 0) { docSelectionRanges.length = 0; if (n) { const r = new Range(); r.selectNodeContents(n); r.collapse(true); try { r.setStart(n, o); r.collapse(true); } catch (_) {} docSelectionRanges.push(r); } }
  selectAllChildren(n) { const r = new Range(); r.selectNodeContents(n); docSelectionRanges.length = 0; docSelectionRanges.push(r); }
  deleteFromDocument() { this.toString(); this.removeAllRanges(); }
  toString() { return docSelectionRanges.map(r => { try { return r.toString(); } catch (_) { return ''; } }).join(''); }
}
const docSelection = new Selection();

// ----- Shadow DOM (lightweight) + custom elements registry -----------------------------
const shadowRoots = new WeakMap();
const customRegistry = new Map();
const customPending = new Map();

class ShadowRoot extends DocumentFragment {
  constructor(host, mode) {
    super();
    Object.defineProperty(this, 'host', { value: host });
    this.mode = mode === 'closed' ? 'closed' : 'open';
  }
  get activeElement() { return null; }
}

function upgradeCustom(el, fireConnected) {
  if (customRegistry.size === 0 || !el || el.nodeType !== 1) return;
  const check = node => {
    const name = (node.localName || '').toLowerCase();
    const ctor = customRegistry.get(name);
    if (ctor && Object.getPrototypeOf(node) !== ctor.prototype) Object.setPrototypeOf(node, ctor.prototype);
    if (fireConnected && typeof node.connectedCallback === 'function' && node.isConnected) {
      try { node.connectedCallback(); } catch (e) { reportError(e); }
    }
  };
  check(el);
  try { for (const d of el.querySelectorAll('*')) check(d); } catch (_) {}
}
function fireDisconnected(el) {
  if (customRegistry.size === 0 || !el || el.nodeType !== 1) return;
  if (typeof el.disconnectedCallback === 'function') {
    try { el.disconnectedCallback(); } catch (e) { reportError(e); }
  }
  try {
    for (const d of el.querySelectorAll('*')) {
      if (typeof d.disconnectedCallback === 'function') {
        try { d.disconnectedCallback(); } catch (e) { reportError(e); }
      }
    }
  } catch (_) {}
}
const origAppendChild = Node.prototype.appendChild;
Node.prototype.appendChild = function (c) {
  if (customRegistry.size === 0) return origAppendChild.call(this, c);
  const inserted = c && c.nodeType === 11 ? [...c.childNodes] : [c];
  const r = origAppendChild.call(this, c);
  const connected = this.isConnected;
  for (const n of inserted) upgradeCustom(n, connected);
  return r;
};
const origInsertBefore = Node.prototype.insertBefore;
Node.prototype.insertBefore = function (c, ref) {
  if (customRegistry.size === 0) return origInsertBefore.call(this, c, ref);
  const inserted = c && c.nodeType === 11 ? [...c.childNodes] : [c];
  const r = origInsertBefore.call(this, c, ref);
  const connected = this.isConnected;
  for (const n of inserted) upgradeCustom(n, connected);
  return r;
};
const origRemoveChild = Node.prototype.removeChild;
Node.prototype.removeChild = function (c) {
  if (customRegistry.size === 0) return origRemoveChild.call(this, c);
  const wasConnected = !!(c && c.isConnected);
  const r = origRemoveChild.call(this, c);
  if (wasConnected) fireDisconnected(c);
  return r;
};
const origReplaceChild = Node.prototype.replaceChild;
Node.prototype.replaceChild = function (n, o) {
  if (customRegistry.size === 0) return origReplaceChild.call(this, n, o);
  const wasConnected = !!(o && o.isConnected);
  const inserted = n && n.nodeType === 11 ? [...n.childNodes] : [n];
  const r = origReplaceChild.call(this, n, o);
  if (wasConnected && o !== n) fireDisconnected(o);
  const connected = this.isConnected;
  for (const node of inserted) upgradeCustom(node, connected);
  return r;
};

const customElementsImpl = {
  define(name, ctor, opts) {
    name = String(name).toLowerCase();
    if (!/^[a-z][a-z0-9._-]*-[a-z0-9._-]+$/.test(name)) throw new DOMException(`'${name}' is not a valid custom element name`, 'SyntaxError');
    if (customRegistry.has(name)) throw new DOMException(`'${name}' has already been defined`, 'NotSupportedError');
    customRegistry.set(name, ctor);
    const pend = customPending.get(name);
    if (pend) { customPending.delete(name); for (const res of pend) try { res(ctor); } catch (_) {} }
  },
  get(name) { return customRegistry.get(String(name).toLowerCase()); },
  whenDefined(name) {
    name = String(name).toLowerCase();
    if (customRegistry.has(name)) return Promise.resolve(customRegistry.get(name));
    return new Promise(res => {
      if (!customPending.has(name)) customPending.set(name, []);
      customPending.get(name).push(res);
    });
  },
  upgrade(root) {
    try {
      const all = root.querySelectorAll ? [...root.querySelectorAll('*')] : [];
      if (root.nodeType === 1) all.unshift(root);
      for (const el of all) upgradeCustom(el);
    } catch (_) {}
  },
};

// ----- style / classList / dataset ------------------------------------------------------------

function splitDecls(text) {
  const out = []; let depth = 0, quote = null, cur = '';
  for (const ch of text) {
    if (quote) { cur += ch; if (ch === quote) quote = null; continue; }
    if (ch === '"' || ch === "'") { quote = ch; cur += ch; continue; }
    if (ch === '(') depth++; else if (ch === ')') depth--;
    if (ch === ';' && depth === 0) { out.push(cur); cur = ''; } else cur += ch;
  }
  if (cur.trim()) out.push(cur);
  return out;
}
function parseDecls(text) {
  const m = new Map();
  for (const part of splitDecls(text)) {
    const i = part.indexOf(':'); if (i < 0) continue;
    let name = part.slice(0, i).trim(); let value = part.slice(i + 1).trim(); let important = false;
    if (/!important\s*$/i.test(value)) { important = true; value = value.replace(/!important\s*$/i, '').trim(); }
    if (!name || !value) continue;
    if (!name.startsWith('--')) name = name.toLowerCase();
    m.set(name, [value, important]);
  }
  return m;
}
const serializeDecls = m => [...m].map(([k, [v, imp]]) => `${k}: ${v}${imp ? ' !important' : ''};`).join(' ');

class CSSStyleDeclaration {
  constructor(el) {
    Object.defineProperty(this, '_el', { value: el });
    this._cachedText = null;
    this._cachedMap = null;
  }
  _map() {
    const raw = this._el.getAttribute('style') || '';
    if (this._cachedText === raw && this._cachedMap) return this._cachedMap;
    this._cachedText = raw;
    this._cachedMap = parseDecls(raw);
    return this._cachedMap;
  }
  _norm(n) { const s = String(n); return s.startsWith('--') ? s : s.toLowerCase(); }
  _write(m) {
    const t = serializeDecls(m);
    this._cachedText = t;
    this._cachedMap = m;
    if (t) this._el.setAttribute('style', t); else this._el.removeAttribute('style');
  }
  getPropertyValue(n) { const e = this._map().get(this._norm(n)); return e ? e[0] : ''; }
  getPropertyPriority(n) { const e = this._map().get(this._norm(n)); return e && e[1] ? 'important' : ''; }
  setProperty(n, v, prio) {
    const m = new Map(this._map()); const name = this._norm(n);
    if (v === null || v === undefined || v === '') m.delete(name);
    else m.set(name, [String(v), String(prio || '').toLowerCase() === 'important']);
    this._write(m);
  }
  removeProperty(n) {
    const name = this._norm(n);
    const cur = this._map();
    const e = cur.get(name);
    if (!e) return '';
    const m = new Map(cur);
    m.delete(name);
    this._write(m);
    return e[0];
  }
  get cssText() { return serializeDecls(this._map()); }
  set cssText(v) {
    this._cachedText = null;
    this._cachedMap = null;
    if (String(v).trim()) this._el.setAttribute('style', String(v)); else this._el.removeAttribute('style');
  }
  get length() { return this._map().size; }
  item(i) { return [...this._map().keys()][i] || ''; }
}
const styleProxies = new WeakMap();
function styleOf(el) {
  let p = styleProxies.get(el);
  if (!p) {
    const decl = new CSSStyleDeclaration(el);
    p = new Proxy(decl, {
      get(t, k) { if (typeof k === 'symbol' || k in t) return Reflect.get(t, k, t); return t.getPropertyValue(k === 'cssFloat' ? 'float' : kebab(k)); },
      set(t, k, v) { if (k in t) { t[k] = v; return true; } t.setProperty(k === 'cssFloat' ? 'float' : kebab(String(k)), v == null ? '' : String(v)); return true; },
    });
    styleProxies.set(el, p);
  }
  return p;
}

function validateToken(t) {
  const s = String(t);
  if (s === '') throw new DOMException("The token provided must not be empty.", 'SyntaxError');
  if (/\s/.test(s)) throw new DOMException(`The token provided ('${s}') contains HTML space characters, which are not valid in tokens.`, 'InvalidCharacterError');
  return s;
}
class DOMTokenList {
  constructor(el, attr) { Object.defineProperty(this, '_el', { value: el }); Object.defineProperty(this, '_attr', { value: attr }); }
  _tokens() { return (this._el.getAttribute(this._attr) || '').split(/\s+/).filter(Boolean); }
  _set(t) { this._el.setAttribute(this._attr, t.join(' ')); }
  get length() { return this._tokens().length; }
  get value() { return this._el.getAttribute(this._attr) || ''; }
  set value(v) { this._el.setAttribute(this._attr, v); }
  item(i) { return this._tokens()[i] ?? null; }
  contains(t) { return this._tokens().includes(String(t)); }
  add(...ts) {
    const cur = this._tokens(); let changed = false;
    for (const raw of ts) { const t = validateToken(raw); if (!cur.includes(t)) { cur.push(t); changed = true; } }
    if (changed) this._set(cur);
  }
  remove(...ts) {
    const drop = new Set(ts.map(validateToken));
    const cur = this._tokens();
    const next = cur.filter(t => !drop.has(t));
    if (next.length !== cur.length) this._set(next);
  }
  toggle(t, force) {
    t = validateToken(t);
    const cur = this._tokens();
    const idx = cur.indexOf(t);
    const has = idx >= 0;
    const want = force === undefined ? !has : !!force;
    if (want && !has) { cur.push(t); this._set(cur); }
    else if (!want && has) { cur.splice(idx, 1); this._set(cur); }
    return want;
  }
  replace(a, b) {
    a = validateToken(a); b = validateToken(b);
    const cur = this._tokens(); const i = cur.indexOf(a); if (i < 0) return false;
    cur[i] = b; this._set([...new Set(cur)]); return true;
  }
  forEach(fn, thisArg) { this._tokens().forEach((t, i) => fn.call(thisArg, t, i, this)); }
  [Symbol.iterator]() { return this._tokens()[Symbol.iterator](); }
  entries() { return this._tokens().entries(); }
  keys() { return this._tokens().keys(); }
  values() { return this._tokens().values(); }
  toString() { return this.value; }
}
const classListCache = new WeakMap();
const datasetCache = new WeakMap();

function datasetOf(el) {
  let ds = datasetCache.get(el);
  if (!ds) {
    ds = new Proxy({}, {
      get(_, k) { if (typeof k === 'symbol') return undefined; const v = el.getAttribute('data-' + kebab(k)); return v === null ? undefined : v; },
      set(_, k, v) { el.setAttribute('data-' + kebab(String(k)), String(v)); return true; },
      deleteProperty(_, k) { el.removeAttribute('data-' + kebab(String(k))); return true; },
      has(_, k) { return typeof k === 'string' && el.hasAttribute('data-' + kebab(k)); },
      ownKeys() { return el.getAttributeNames().filter(n => n.startsWith('data-')).map(n => camel(n.slice(5))); },
      getOwnPropertyDescriptor(_, k) { const v = el.getAttribute('data-' + kebab(String(k))); return v === null ? undefined : { value: v, enumerable: true, configurable: true, writable: true }; },
    });
    datasetCache.set(el, ds);
  }
  return ds;
}

class DOMRect {
  constructor(x = 0, y = 0, width = 0, height = 0) { this.x = x; this.y = y; this.width = width; this.height = height; }
  get left() { return Math.min(this.x, this.x + this.width); } get right() { return Math.max(this.x, this.x + this.width); }
  get top() { return Math.min(this.y, this.y + this.height); } get bottom() { return Math.max(this.y, this.y + this.height); }
  toJSON() { const { x, y, width, height, top, right, bottom, left } = this; return { x, y, width, height, top, right, bottom, left }; }
  static fromRect(r = {}) { return new DOMRect(r.x, r.y, r.width, r.height); }
}

// ----- Element --------------------------------------------------------------------------------

const attrsObject = el => {
  const flat = N('attrs', el[ID]); const out = [];
  for (let i = 0; i < flat.length; i += 2) out.push({ name: flat[i], value: flat[i + 1], localName: flat[i], nodeName: flat[i], nodeValue: flat[i + 1], ownerElement: el });
  return out;
};

class Element extends Node {
  get nodeType() { return 1; }
  get tagName() { return this._upperTag !== undefined ? this._upperTag : (this._upperTag = (this.localName || '').toUpperCase()); }
  get localName() { return this._tag !== undefined ? this._tag : (this._tag = N('tag', this[ID])); }
  get namespaceURI() { return 'http://www.w3.org/1999/xhtml'; }
  get id() { return this.getAttribute('id') || ''; }
  set id(v) { this.setAttribute('id', v); }
  get className() { return this.getAttribute('class') || ''; }
  set className(v) { this.setAttribute('class', v); }
  get classList() {
    let cl = classListCache.get(this);
    if (!cl) { cl = new DOMTokenList(this, 'class'); classListCache.set(this, cl); }
    return cl;
  }
  set classList(v) { this.setAttribute('class', String(v)); }
  get attributes() { return attrsObject(this); }
  get style() { return styleOf(this); }
  set style(v) { this.setAttribute('style', String(v)); }
  get dataset() { return datasetOf(this); }
  getAttribute(n) { return N('get_attr', this[ID], String(n)); }
  setAttribute(n, v) {
    n = String(n); v = String(v);
    N('set_attr', this[ID], n, v);
    if (n.toLowerCase() === 'src' && this.localName === 'img') scheduleImageEvents(this);
  }
  removeAttribute(n) { N('remove_attr', this[ID], String(n)); }
  hasAttribute(n) { return N('get_attr', this[ID], String(n)) !== null; }
  toggleAttribute(n, force) { const has = this.hasAttribute(n); const want = force === undefined ? !has : !!force; if (want && !has) this.setAttribute(n, ''); else if (!want && has) this.removeAttribute(n); return want; }
  getAttributeNames() { const f = N('attrs', this[ID]); const out = []; for (let i = 0; i < f.length; i += 2) out.push(f[i]); return out; }
  hasAttributes() { return N('attrs', this[ID]).length > 0; }
  querySelector(s) { return wrap(mut('query', this[ID], String(s))); }
  matches(s) { return mut('matches', this[ID], String(s)); }
  webkitMatchesSelector(s) { return this.matches(s); }
  closest(s) { return wrap(mut('closest', this[ID], String(s))); }
  getElementsByTagName(t) { return HTMLCollection.from(wrapAll(N('by_tag', this[ID], String(t)))); }
  getElementsByClassName(c) { return HTMLCollection.from(wrapAll(N('by_class', this[ID], String(c)))); }
  get innerHTML() { return N('inner_html', this[ID]); }
  set innerHTML(v) { N('set_inner_html', this[ID], v == null ? '' : String(v)); }
  get outerHTML() { return N('outer_html', this[ID]); }
  set outerHTML(v) { const p = this.parentNode; if (!p) return; const f = wrap(N('parse_fragment', String(v))); p.replaceChild(f, this); }
  get innerText() { return this.textContent; }
  set innerText(v) { this.textContent = v; }
  insertAdjacentHTML(pos, html) { this.insertAdjacentElement_(pos, wrap(N('parse_fragment', String(html)))); }
  insertAdjacentElement(pos, el) { return this.insertAdjacentElement_(pos, el); }
  insertAdjacentText(pos, t) { this.insertAdjacentElement_(pos, document.createTextNode(String(t))); }
  insertAdjacentElement_(pos, node) {
    switch (String(pos).toLowerCase()) {
      case 'beforebegin': this.parentNode && this.parentNode.insertBefore(node, this); break;
      case 'afterbegin': this.insertBefore(node, this.firstChild); break;
      case 'beforeend': this.appendChild(node); break;
      case 'afterend': this.parentNode && this.parentNode.insertBefore(node, this.nextSibling); break;
      default: throw new DOMException('Invalid position', 'SyntaxError');
    }
    return node;
  }
  get nextElementSibling() { let n = this.nextSibling; while (n && n.nodeType !== 1) n = n.nextSibling; return n; }
  get previousElementSibling() { let n = this.previousSibling; while (n && n.nodeType !== 1) n = n.previousSibling; return n; }
  // geometry
  getBoundingClientRect() { const r = N('rect', this[ID]); return r ? new DOMRect(r[0], r[1], r[2], r[3]) : new DOMRect(); }
  getClientRects() { const r = this.getBoundingClientRect(); return r.width || r.height ? [r] : []; }
  get offsetWidth() { const s = N('layout_size', this[ID]); return s ? Math.round(s[0]) : 0; }
  get offsetHeight() { const s = N('layout_size', this[ID]); return s ? Math.round(s[1]) : 0; }
  get offsetLeft() { const r = N('rect', this[ID]); const p = this.offsetParent; const pr = p && p !== document.body ? N('rect', p[ID]) : null; return r ? Math.round(r[0] - (pr ? pr[0] : 0)) : 0; }
  get offsetTop() { const r = N('rect', this[ID]); const p = this.offsetParent; const pr = p && p !== document.body ? N('rect', p[ID]) : null; return r ? Math.round(r[1] - (pr ? pr[1] : 0)) : 0; }
  get offsetParent() { let p = this.parentElement; while (p) { if (p === document.body || N('computed', p[ID], 'position') !== 'static') return p; p = p.parentElement; } return null; }
  get clientWidth() { const m = N('scroll_metrics', this[ID]); return m ? Math.round(m[2]) : 0; }
  get clientHeight() { const m = N('scroll_metrics', this[ID]); return m ? Math.round(m[3]) : 0; }
  get clientLeft() { return parseFloat(N('computed', this[ID], 'border-left-width')) || 0; }
  get clientTop() { return parseFloat(N('computed', this[ID], 'border-top-width')) || 0; }
  get scrollWidth() { const m = N('scroll_metrics', this[ID]); return m ? Math.round(m[0]) : 0; }
  get scrollHeight() { const m = N('scroll_metrics', this[ID]); return m ? Math.round(m[1]) : 0; }
  get scrollTop() { return N('get_scroll', this[ID])[1]; }
  set scrollTop(v) { N('set_scroll', this[ID], undefined, +v || 0); }
  get scrollLeft() { return N('get_scroll', this[ID])[0]; }
  set scrollLeft(v) { N('set_scroll', this[ID], +v || 0, undefined); }
  scrollTo(x, y) { let b = 'auto'; if (x && typeof x === 'object') { b = x.behavior || 'auto'; y = x.top; x = x.left; } N('set_scroll', this[ID], x, y, b); }
  scroll(x, y) { this.scrollTo(x, y); }
  scrollBy(x, y) { let b = 'auto'; if (x && typeof x === 'object') { b = x.behavior || 'auto'; y = x.top; x = x.left; } const [cx, cy] = N('get_scroll', this[ID], true); N('set_scroll', this[ID], cx + (x || 0), cy + (y || 0), b); }
  scrollIntoView(opts) {
    const b = opts && typeof opts === 'object' ? (opts.behavior || 'auto') : 'auto';
    const blockMode = opts && typeof opts === 'object' ? (opts.block || 'start') : (opts === false ? 'end' : 'start');
    let p = this.parentElement; const r = this.getBoundingClientRect();
    while (p) {
      const m = N('scroll_metrics', p[ID]);
      const isRoot = p === document.documentElement;
      if (m && (isRoot || (m[1] > m[3] + 0.5 && /auto|scroll/.test(N('computed', p[ID], 'overflow-y'))))) {
        const pr = isRoot ? { top: 0, bottom: window.innerHeight, height: window.innerHeight } : p.getBoundingClientRect();
        const cur = N('get_scroll', p[ID], true)[1];
        // `scroll-margin` on the target and `scroll-padding` on the scroller (e.g. under a sticky header).
        const len = (v, basis) => { v = String(v || ''); return v.endsWith('%') ? parseFloat(v) / 100 * basis : (parseFloat(v) || 0); };
        const mt = len(N('computed', this[ID], 'scroll-margin-top')), mb = len(N('computed', this[ID], 'scroll-margin-bottom'));
        const pt = len(N('computed', p[ID], 'scroll-padding-top'), pr.height), pb = len(N('computed', p[ID], 'scroll-padding-bottom'), pr.height);
        const top = r.top - mt, bottom = r.bottom + mb, vtop = pr.top + pt, vbottom = pr.bottom - pb;
        let y = cur;
        if (blockMode === 'center') y = cur + (top + bottom) / 2 - (vtop + vbottom) / 2;
        else if (blockMode === 'end') y = cur + (bottom - vbottom);
        else if (blockMode === 'nearest') { if (top < vtop) y = cur - (vtop - top); else if (bottom > vbottom) y = cur + (bottom - vbottom); }
        else y = cur + (top - vtop);
        N('set_scroll', p[ID], undefined, y, b);
        break;
      }
      p = p.parentElement;
    }
  }
  // focus
  get tabIndex() { const t = this.getAttribute('tabindex'); return t === null ? (N('is_focusable', this[ID]) ? 0 : -1) : parseInt(t, 10) || 0; }
  set tabIndex(v) { this.setAttribute('tabindex', String(v)); }
  focus() { setFocus(this); }
  blur() { if (N('focused') === this[ID]) setFocus(null); }
  click() { if (this.disabled) return; dispatchClick(this, {}); }
  get hidden() { return this.hasAttribute('hidden'); }
  set hidden(v) { this.toggleAttribute('hidden', !!v); }
  get title() { return this.getAttribute('title') || ''; }
  set title(v) { this.setAttribute('title', v); }
  get lang() { return this.getAttribute('lang') || ''; }
  set lang(v) { this.setAttribute('lang', v); }
  get dir() { return this.getAttribute('dir') || ''; }
  set dir(v) { this.setAttribute('dir', v); }
  get draggable() { return this.getAttribute('draggable') === 'true'; }
  set draggable(v) { this.setAttribute('draggable', v ? 'true' : 'false'); }
  get contentEditable() {
    const v = this.getAttribute('contenteditable');
    if (v === null) return 'inherit';
    const l = String(v).toLowerCase();
    if (l === '' || l === 'true' || l === 'plaintext-only') return l === '' ? 'true' : l;
    return 'false';
  }
  set contentEditable(v) { this.setAttribute('contenteditable', String(v)); }
  get isContentEditable() {
    let el = this;
    while (el && el.getAttribute) {
      const ce = el.getAttribute('contenteditable');
      if (ce !== null) {
        const l = String(ce).toLowerCase();
        if (l === '' || l === 'true' || l === 'plaintext-only') return true;
        if (l === 'false') return false;
      }
      el = el.parentElement;
    }
    try { return designModeValue === 'on'; } catch (_) { return false; }
  }
  setPointerCapture() {} releasePointerCapture() {} hasPointerCapture() { return false; }
  attachShadow(init) {
    if (shadowRoots.has(this)) throw new DOMException('Shadow root already attached', 'NotSupportedError');
    const mode = init && init.mode === 'closed' ? 'closed' : 'open';
    const root = new ShadowRoot(this, mode);
    shadowRoots.set(this, root);
    if (mode === 'open') this._openRoot = root;
    else this._closedRoot = root;
    return root;
  }
  get shadowRoot() { return this._openRoot || null; }
  animate(keyframes, options) {
    const effect = new KeyframeEffect(this, keyframes, options);
    const anim = new Animation(effect, document.timeline);
    anim.id = (options && typeof options === 'object' && options.id != null) ? String(options.id) : '';
    anim.play();
    return anim;
  }
  getAnimations() {
    const set = elementAnimations.get(this);
    return set ? [...set] : [];
  }
  get ownerSVGElement() { return null; }
}
parentNodeMixin(Element.prototype);
childNodeMixin(Element.prototype);

class HTMLElement extends Element {}
const TAGS = {
  div: 'Div', span: 'Span', p: 'Paragraph', h1: 'Heading', h2: 'Heading', h3: 'Heading', h4: 'Heading', h5: 'Heading', h6: 'Heading', ul: 'UList', ol: 'OList', li: 'LI',
  section: '', article: '', aside: '', header: '', footer: '', main: '', nav: '', pre: 'Pre', hr: 'HR', br: 'BR', table: 'Table', tr: 'TableRow', td: 'TableCell', th: 'TableCell',
  video: 'Video', audio: 'Audio', iframe: 'IFrame', details: 'Details', dialog: 'Dialog', head: 'Head', body: 'Body', html: 'Html', title: 'Title', meta: 'Meta', template: 'Template',
};
const tagClasses = new Map();
for (const [tag, name] of Object.entries(TAGS)) {
  if (!name) continue;
  const cname = `HTML${name}Element`;
  if (!global[cname]) { const C = { [cname]: class extends HTMLElement {} }[cname]; global[cname] = C; }
  tagClasses.set(tag, global[cname]);
}

function reflectStr(P, prop, attr = prop.toLowerCase(), def = '') {
  Object.defineProperty(P, prop, { get() { const v = this.getAttribute(attr); return v === null ? def : v; }, set(v) { this.setAttribute(attr, String(v)); }, configurable: true, enumerable: true });
}
function reflectBool(P, prop, attr = prop.toLowerCase()) {
  Object.defineProperty(P, prop, { get() { return this.hasAttribute(attr); }, set(v) { this.toggleAttribute(attr, !!v); }, configurable: true, enumerable: true });
}
function reflectNum(P, prop, attr = prop.toLowerCase(), def = 0) {
  Object.defineProperty(P, prop, { get() { const v = parseFloat(this.getAttribute(attr)); return Number.isNaN(v) ? def : v; }, set(v) { this.setAttribute(attr, String(v)); }, configurable: true, enumerable: true });
}

for (const [P, prop] of [['colSpan', 'colspan'], ['rowSpan', 'rowspan']]) {
  Object.defineProperty(global.HTMLTableCellElement.prototype, P, { get() { const v = parseInt(this.getAttribute(prop), 10); return Number.isNaN(v) || v < (P === 'colSpan' ? 1 : 0) ? 1 : v; }, set(v) { this.setAttribute(prop, String(v)); }, configurable: true, enumerable: true });
}

function formOf(el) { return el.closest('form'); }

// ----- constraint validation ---------------------------------------------------------------
// Minimal spec-faithful validation shared by input/textarea/select/button + form.
// Custom messages stored per-wrapper (identity is stable via wrapperCache).
const customValidityMsg = new WeakMap();
function validityStateFor(el) {
  const custom = customValidityMsg.get(el) || '';
  if (custom) return { valid: false, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: true };
  const tag = (el.localName || '').toLowerCase();
  const disabled = el.disabled === true;
  if (disabled) return { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
  const required = el.hasAttribute && el.hasAttribute('required');
  if (tag === 'input') {
    const type = (el.type || 'text').toLowerCase();
    if (['hidden', 'button', 'reset', 'submit', 'image'].includes(type)) return { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
    if (type === 'checkbox') {
      const missing = !!required && !el.checked;
      return { valid: !missing, valueMissing: missing, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
    }
    if (type === 'radio') {
      if (required) {
        const name = el.getAttribute('name');
        const form = formOf(el);
        const scope = form || (el.getRootNode ? el.getRootNode() : document);
        let group = [];
        try { group = [...scope.querySelectorAll(`input[type=radio][name="${(name || '').replace(/"/g, '\\"')}"]`)]; } catch (_) { group = [el]; }
        const anyChecked = group.some(r => r.checked);
        const missing = !anyChecked;
        return { valid: !missing, valueMissing: missing, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
      }
      return { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
    }
    const value = el.value || '';
    if (required && value === '' && type !== 'checkbox' && type !== 'radio') return { valid: false, valueMissing: true, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
    if (value === '') return { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
    let typeMismatch = false, badInput = false;
    if (type === 'email') {
      const multiple = el.hasAttribute('multiple');
      const parts = multiple ? value.split(',').map(s => s.trim()).filter(s => s) : [value.trim()];
      typeMismatch = parts.length === 0 || parts.some(p => !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(p));
    } else if (type === 'url') {
      try { const u = new URL(value); if (u.protocol !== 'http:' && u.protocol !== 'https:' && u.protocol !== 'ftp:') typeMismatch = true; } catch (_) { typeMismatch = true; }
    } else if (type === 'number' || type === 'range') {
      const n = Number(value);
      if (!Number.isFinite(n)) { typeMismatch = true; badInput = true; }
    }
    let patternMismatch = false;
    const pattern = el.getAttribute('pattern');
    if (pattern !== null && ['text', 'search', 'url', 'tel', 'email', 'password'].includes(type)) {
      try { if (!new RegExp(`^(?:${pattern})$`, 'u').test(value)) patternMismatch = true; } catch (_) { /* invalid pattern never matches per spec */ patternMismatch = true; }
    }
    const maxLen = parseInt(el.getAttribute('maxlength') || '', 10);
    const minLen = parseInt(el.getAttribute('minlength') || '', 10);
    const tooLong = Number.isFinite(maxLen) && maxLen >= 0 && [...value].length > maxLen;
    const tooShort = Number.isFinite(minLen) && minLen > 0 && [...value].length < minLen;
    let under = false, over = false, stepMismatch = false;
    const min = el.getAttribute('min'), max = el.getAttribute('max');
    if ((type === 'number' || type === 'range') && !badInput) {
      const n = Number(value);
      if (min !== null && min !== '' && Number.isFinite(Number(min)) && n < Number(min)) under = true;
      if (max !== null && max !== '' && Number.isFinite(Number(max)) && n > Number(max)) over = true;
      const step = el.getAttribute('step');
      if (step !== null && step !== '' && step.toLowerCase() !== 'any') {
        const s = Number(step);
        const base = (min !== null && min !== '' && Number.isFinite(Number(min))) ? Number(min) : 0;
        if (Number.isFinite(s) && s > 0) {
          const diff = (n - base) / s;
          if (Math.abs(diff - Math.round(diff)) > 1e-9) stepMismatch = true;
        }
      }
    }
    const valid = !(typeMismatch || patternMismatch || tooLong || tooShort || under || over || stepMismatch || badInput);
    return { valid, valueMissing: false, typeMismatch, patternMismatch, tooLong, tooShort, rangeUnderflow: under, rangeOverflow: over, stepMismatch, badInput, customError: false };
  }
  if (tag === 'textarea') {
    const value = el.value || '';
    if (required && value === '') return { valid: false, valueMissing: true, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
    const maxLen = parseInt(el.getAttribute('maxlength') || '', 10);
    const minLen = parseInt(el.getAttribute('minlength') || '', 10);
    const tooLong = Number.isFinite(maxLen) && maxLen >= 0 && [...value].length > maxLen;
    const tooShort = Number.isFinite(minLen) && minLen > 0 && value !== '' && [...value].length < minLen;
    const valid = !(tooLong || tooShort);
    return { valid, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong, tooShort, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
  }
  if (tag === 'select') {
    if (required) {
      const v = el.value || '';
      // A placeholder label option (empty value) fails required.
      const missing = v === '';
      return { valid: !missing, valueMissing: missing, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
    }
    return { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
  }
  return { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false };
}
// The message a browser shows for the first failing constraint, in its own wording.
function validationMessageFor(el) {
  const custom = customValidityMsg.get(el);
  if (custom) return custom;
  const v = validityStateFor(el);
  if (v.valid) return '';
  const len = [...(el.value || '')].length;
  const attr = n => el.getAttribute(n);
  if (v.valueMissing) return el.localName === 'select' ? 'Please select an item in the list.' : 'Please fill out this field.';
  if (v.typeMismatch) {
    const t = (el.type || '').toLowerCase();
    if (t === 'email') return 'Please enter an email address.';
    if (t === 'url') return 'Please enter a URL.';
    return 'Please enter a valid value.';
  }
  if (v.badInput) return 'Please enter a number.';
  if (v.patternMismatch) return `Please match the requested format${attr('pattern') ? `: ${attr('pattern')}` : ''}.`;
  if (v.tooLong) {
    const max = attr('maxlength');
    return `Please shorten this text to ${max} characters or less (you are currently using ${len} characters).`;
  }
  if (v.tooShort) {
    const min = attr('minlength');
    return `Please lengthen this text to ${min} characters or more (you are currently using ${len} characters).`;
  }
  if (v.rangeUnderflow) return `Value must be greater than or equal to ${attr('min')}.`;
  if (v.rangeOverflow) return `Value must be less than or equal to ${attr('max')}.`;
  if (v.stepMismatch) return 'Please enter a valid value.';
  return 'Please enter a valid value.';
}

// Show the engine-painted bubble and hide it again on the first `input` or `blur`, as browsers do.
function showValidationBubble(el) {
  const message = validationMessageFor(el);
  if (!message) return;
  try { N('show_validation', el[ID], message); } catch (_) { return; }
  const hide = () => {
    try { N('dismiss_validation', el[ID]); } catch (_) {}
    el.removeEventListener('input', hide);
    el.removeEventListener('blur', hide);
  };
  el.addEventListener('input', hide);
  el.addEventListener('blur', hide);
}

function checkValidityOf(el) {
  const v = validityStateFor(el);
  if (v.valid) return true;
  try { el.dispatchEvent(new Event('invalid', { cancelable: true, bubbles: false })); } catch (_) {}
  return false;
}
function reportValidityOf(el) {
  const ok = checkValidityOf(el);
  if (!ok) {
    try { if (el.focus) el.focus(); } catch (_) {}
    showValidationBubble(el);
  }
  return ok;
}

// Picker UIs. File inputs use the real OS dialog; select/date render an in-engine popup
// (there is no OS-level list/calendar widget in the native runtime).
function fileNameOf(p) { return String(p).replace(/\\/g, '/').split('/').pop() || 'file'; }
let pickerSeq = 0;
function dismissOnOutside(popup, onClose) {
  setTimeout(() => {
    const close = e => {
      if (!popup.contains(e.target)) {
        popup.remove();
        document.removeEventListener('pointerdown', close, true);
        if (onClose) onClose();
      }
    };
    document.addEventListener('pointerdown', close, true);
  }, 0);
}
function openFilePicker(input) {
  const accept = input.getAttribute('accept') || '';
  const exts = accept.split(',').map(s => s.trim().replace(/^\./, '')).filter(s => s && !s.includes('/'));
  const opts = { title: 'Choose a file', multiple: input.hasAttribute('multiple'), properties: ['openFile'] };
  if (exts.length) opts.filters = [{ name: 'Accepted files', extensions: exts }];
  nativeDialog(false, opts).then(paths => {
    if (!paths || !paths.length) return;
    const files = paths.map(p => new File([], fileNameOf(p), { path: p }));
    input.files = files;
    if (files[0]) input.value = files[0].path;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new Event('change', { bubbles: true }));
  }).catch(() => {});
}
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
function openDatePicker(input) {
  const r = input.getBoundingClientRect();
  let year, month;
  if (/^\d{4}-\d{2}-\d{2}$/.test(input.value)) {
    const d = new Date(input.value + 'T00:00:00'); year = d.getFullYear(); month = d.getMonth();
  } else { const d = new Date(); year = d.getFullYear(); month = d.getMonth(); }
  const popup = document.createElement('div');
  popup.setAttribute('role', 'dialog');
  popup.setAttribute('aria-modal', 'true');
  popup.setAttribute('aria-label', 'Choose a date');
  Object.assign(popup.style, { position: 'fixed', left: r.left + 'px', top: r.bottom + 'px', zIndex: '10000',
    background: '#fff', border: '1px solid #888', padding: '6px', boxShadow: '0 2px 8px #0004', font: '12px sans-serif', color: '#000' });
  const title = document.createElement('div');
  title.setAttribute('aria-live', 'polite');
  title.setAttribute('aria-atomic', 'true');
  const grid = document.createElement('div');
  grid.setAttribute('role', 'group');
  Object.assign(grid.style, { display: 'grid', gridTemplateColumns: 'repeat(7, 24px)', gap: '2px' });
  let days = [];
  let focusedDay = null;
  const close = (refocus) => {
    popup.remove();
    document.removeEventListener('keydown', onKey, true);
    if (refocus) { try { input.focus(); } catch (_) {} }
  };
  const render = () => {
    title.textContent = MONTHS[month] + ' ' + year;
    const keep = focusedDay;
    grid.textContent = '';
    days = [];
    const nav = (label, text, step) => {
      const b = document.createElement('button'); b.textContent = text;
      b.setAttribute('aria-label', label);
      b.onclick = () => { month += step; if (month < 0) { month = 11; year--; } if (month > 11) { month = 0; year++; } render(); };
      grid.appendChild(b);
    };
    nav('Previous month', '<', -1);
    nav('Next month', '>', 1);
    grid.appendChild(document.createElement('span'));
    const first = new Date(year, month, 1).getDay();
    for (let i = 0; i < first; i++) grid.appendChild(document.createElement('span'));
    const count = new Date(year, month + 1, 0).getDate();
    const want = /^\d{4}-\d{2}-\d{2}$/.test(input.value) ? input.value : null;
    for (let d = 1; d <= count; d++) {
      const b = document.createElement('button'); b.textContent = String(d);
      const iso = `${year}-${String(month + 1).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
      b.setAttribute('aria-label', `${d} ${MONTHS[month]} ${year}`);
      if (iso === want) b.setAttribute('aria-current', 'date');
      b.onclick = () => {
        input.value = iso;
        input.dispatchEvent(new Event('input', { bubbles: true }));
        input.dispatchEvent(new Event('change', { bubbles: true }));
        close(true);
      };
      grid.appendChild(b);
      days.push(b);
    }
    const idx = keep !== null && keep < days.length ? keep : (want ? Number(want.slice(8)) - 1 : 0);
    focusedDay = Math.max(0, Math.min(idx, days.length - 1));
    if (days[focusedDay]) { try { days[focusedDay].focus(); } catch (_) {} }
  };
  const moveTo = (i) => {
    if (!days.length) return;
    focusedDay = Math.max(0, Math.min(i, days.length - 1));
    try { days[focusedDay].focus(); } catch (_) {}
  };
  const onKey = (e) => {
    const k = e.key;
    if (k === 'Escape') { e.preventDefault(); close(true); return; }
    let step = 0;
    if (k === 'ArrowRight') step = 1;
    else if (k === 'ArrowLeft') step = -1;
    else if (k === 'ArrowDown') step = 7;
    else if (k === 'ArrowUp') step = -7;
    else if (k === 'Home') step = -(focusedDay || 0);
    else if (k === 'End') step = days.length - 1 - (focusedDay || 0);
    if (step) { e.preventDefault(); moveTo(focusedDay + step); }
  };
  popup.appendChild(title); popup.appendChild(grid);
  // In the document before the first render: the render focuses a day, and focus needs a
  // connected element.
  document.body.appendChild(popup);
  render();
  popup.addEventListener('keydown', onKey, true);
  dismissOnOutside(popup, () => close(false));
}
function openSelectPicker(select) {
  const r = select.getBoundingClientRect();
  const opts = [...select.options];
  if (!opts.length) return;
  const popupId = 'rendrix-listbox-' + (++pickerSeq);
  const popup = document.createElement('div');
  popup.id = popupId;
  popup.setAttribute('role', 'listbox');
  const label = select.getAttribute('aria-label') || select.getAttribute('name');
  if (label) popup.setAttribute('aria-label', label);
  Object.assign(popup.style, { position: 'fixed', left: r.left + 'px', top: r.bottom + 'px', minWidth: Math.max(r.width, 60) + 'px',
    zIndex: '10000', background: '#fff', border: '1px solid #888', boxShadow: '0 2px 8px #0004', font: '13px sans-serif', color: '#000' });
  let active = Math.max(select.selectedIndex, 0);
  const items = opts.map((o, i) => {
    const item = document.createElement('div');
    item.id = popupId + '-' + i;
    item.setAttribute('role', 'option');
    item.textContent = o.textContent;
    item.onclick = () => commit(i);
    popup.appendChild(item);
    return item;
  });
  const paint = () => {
    items.forEach((item, i) => {
      const on = i === active;
      item.setAttribute('aria-selected', i === select.selectedIndex ? 'true' : 'false');
      Object.assign(item.style, { padding: '3px 8px', cursor: 'pointer', background: on ? '#06f' : 'transparent', color: on ? '#fff' : '#000' });
    });
    const current = items[active];
    if (current) select.setAttribute('aria-activedescendant', current.id);
  };
  const close = () => {
    popup.remove();
    select.setAttribute('aria-expanded', 'false');
    select.removeAttribute('aria-activedescendant');
    select.removeAttribute('aria-controls');
    select.removeEventListener('keydown', onKey, true);
  };
  const commit = (i) => {
    select.selectedIndex = i;
    select.dispatchEvent(new Event('input', { bubbles: true }));
    select.dispatchEvent(new Event('change', { bubbles: true }));
    close();
    try { select.focus(); } catch (_) {}
  };
  const onKey = (e) => {
    const k = e.key;
    if (k === 'Escape') { e.preventDefault(); close(); return; }
    if (k === 'Tab') { close(); return; }
    let next = active;
    if (k === 'ArrowDown') next = Math.min(active + 1, items.length - 1);
    else if (k === 'ArrowUp') next = Math.max(active - 1, 0);
    else if (k === 'Home') next = 0;
    else if (k === 'End') next = items.length - 1;
    else if (k === 'Enter' || k === ' ') { e.preventDefault(); commit(active); return; }
    else return;
    e.preventDefault();
    active = next;
    paint();
  };
  document.body.appendChild(popup);
  select.setAttribute('aria-expanded', 'true');
  select.setAttribute('aria-controls', popupId);
  select.addEventListener('keydown', onKey, true);
  paint();
  try { select.focus(); } catch (_) {}
  dismissOnOutside(popup, close);
}

class HTMLInputElement extends HTMLElement {
  get value() { return N('value', this[ID]); }
  set value(v) { N('set_value', this[ID], v == null ? '' : String(v)); }
  get checked() { return N('checked', this[ID]); }
  set checked(v) { N('set_checked', this[ID], !!v); }
  get defaultValue() { return this.getAttribute('value') || ''; }
  set defaultValue(v) { this.setAttribute('value', v); }
  get defaultChecked() { return this.hasAttribute('checked'); }
  get type() { return (this.getAttribute('type') || 'text').toLowerCase(); }
  set type(v) { this.setAttribute('type', v); }
  get valueAsNumber() { const n = parseFloat(this.value); return Number.isNaN(n) ? NaN : n; }
  set valueAsNumber(v) { this.value = String(v); }
  get valueAsDate() {
    const v = this.value;
    if (!v) return null;
    const d = new Date(v.length === 10 ? v + 'T00:00:00' : v);
    return Number.isNaN(d.getTime()) ? null : d;
  }
  set valueAsDate(d) {
    if (d === null || d === undefined) { this.value = ''; return; }
    const t = (this.type || '').toLowerCase();
    const dt = d instanceof Date ? d : new Date(d);
    if (Number.isNaN(dt.getTime())) { this.value = ''; return; }
    const pad = n => String(n).padStart(2, '0');
    if (t === 'date') this.value = `${dt.getFullYear()}-${pad(dt.getMonth() + 1)}-${pad(dt.getDate())}`;
    else if (t === 'month') this.value = `${dt.getFullYear()}-${pad(dt.getMonth() + 1)}`;
    else if (t === 'time') this.value = `${pad(dt.getHours())}:${pad(dt.getMinutes())}`;
    else this.value = dt.toISOString();
  }
  stepUp(n = 1) { this._stepBy(+n || 0); }
  stepDown(n = 1) { this._stepBy(-(+n || 0)); }
  _stepBy(delta) {
    const t = (this.type || '').toLowerCase();
    if (!['number', 'range'].includes(t)) return;
    const cur = Number(this.value);
    const base = Number.isFinite(cur) ? cur : 0;
    const stepAttr = this.getAttribute('step');
    let step = 1;
    if (stepAttr !== null && stepAttr !== '' && stepAttr.toLowerCase() !== 'any') {
      const s = Number(stepAttr);
      if (Number.isFinite(s) && s > 0) step = s;
    }
    const next = base + step * delta;
    const min = this.getAttribute('min'), max = this.getAttribute('max');
    let v = next;
    if (min !== null && min !== '' && Number.isFinite(Number(min))) v = Math.max(v, Number(min));
    if (max !== null && max !== '' && Number.isFinite(Number(max))) v = Math.min(v, Number(max));
    // Like browsers, stepping from script fires no `input` or `change`.
    this.value = String(v);
  }
  showPicker() {
    const t = (this.type || '').toLowerCase();
    if (t === 'checkbox' || t === 'radio') { this.click(); return; }
    try { this.focus(); } catch (_) {}
    if (t === 'file') { openFilePicker(this); return; }
    if (t === 'date') { openDatePicker(this); return; }
    // Other input types have no picker; focusing is the honest fallback.
  }
  get selectionStart() { const s = N('selection', this[ID]); return s ? s[0] : null; }
  set selectionStart(v) { const s = N('selection', this[ID]); N('set_selection', this[ID], +v, s[1]); }
  get selectionEnd() { const s = N('selection', this[ID]); return s ? s[1] : null; }
  set selectionEnd(v) { const s = N('selection', this[ID]); N('set_selection', this[ID], s[0], +v); }
  get selectionDirection() { return 'none'; }
  setSelectionRange(a, b) { N('set_selection', this[ID], a, b); }
  select() { N('set_selection', this[ID], 0, this.value.length); }
  setRangeText(t, s, e) { const v = this.value; s = s ?? this.selectionStart; e = e ?? this.selectionEnd; this.value = v.slice(0, s) + t + v.slice(e); }
  get form() { return formOf(this); }
  get files() { return this._files || []; }
  set files(v) { this._files = v; }
  get labels() { return NodeList.from([]); }
  get validity() { return validityStateFor(this); }
  get validationMessage() { return validationMessageFor(this); }
  get willValidate() { const t = (this.type || '').toLowerCase(); return !this.disabled && !['hidden', 'button', 'reset', 'submit', 'image'].includes(t); }
  checkValidity() { return checkValidityOf(this); }
  reportValidity() { return reportValidityOf(this); }
  setCustomValidity(m) { customValidityMsg.set(this, String(m || '')); }
  get indeterminate() { return false; } set indeterminate(v) {}
}
for (const p of ['name', 'placeholder', 'autocomplete', 'min', 'max', 'step', 'pattern', 'accept', 'alt', 'src']) reflectStr(HTMLInputElement.prototype, p);
for (const p of ['disabled', 'required', 'readOnly', 'multiple', 'autofocus']) reflectBool(HTMLInputElement.prototype, p);
reflectNum(HTMLInputElement.prototype, 'maxLength', 'maxlength', -1); reflectNum(HTMLInputElement.prototype, 'size', 'size', 20);

class HTMLTextAreaElement extends HTMLElement {
  get value() { return N('value', this[ID]); }
  set value(v) { N('set_value', this[ID], v == null ? '' : String(v)); }
  get defaultValue() { return this.textContent; }
  get type() { return 'textarea'; }
  get textLength() { return this.value.length; }
  get selectionStart() { return N('selection', this[ID])[0]; }
  set selectionStart(v) { N('set_selection', this[ID], +v, N('selection', this[ID])[1]); }
  get selectionEnd() { return N('selection', this[ID])[1]; }
  set selectionEnd(v) { N('set_selection', this[ID], N('selection', this[ID])[0], +v); }
  setSelectionRange(a, b) { N('set_selection', this[ID], a, b); }
  select() { N('set_selection', this[ID], 0, this.value.length); }
  get form() { return formOf(this); }
  get validity() { return validityStateFor(this); }
  get validationMessage() { return validationMessageFor(this); }
  get willValidate() { return !this.disabled; }
  checkValidity() { return checkValidityOf(this); }
  reportValidity() { return reportValidityOf(this); }
  setCustomValidity(m) { customValidityMsg.set(this, String(m || '')); }
}
for (const p of ['name', 'placeholder', 'wrap']) reflectStr(HTMLTextAreaElement.prototype, p);
for (const p of ['disabled', 'required', 'readOnly', 'autofocus']) reflectBool(HTMLTextAreaElement.prototype, p);
reflectNum(HTMLTextAreaElement.prototype, 'rows', 'rows', 2); reflectNum(HTMLTextAreaElement.prototype, 'cols', 'cols', 20); reflectNum(HTMLTextAreaElement.prototype, 'maxLength', 'maxlength', -1);

class HTMLOptionElement extends HTMLElement {
  get value() { const v = this.getAttribute('value'); return v === null ? this.textContent.trim() : v; }
  set value(v) { this.setAttribute('value', v); }
  get text() { return this.textContent.trim(); }
  get label() { return this.getAttribute('label') || this.text; }
  get selected() { return this.hasAttribute('selected'); }
  set selected(v) {
    const sel = this.closest('select');
    if (v && sel && !sel.multiple) for (const o of sel.options) o.toggleAttribute('selected', o === this);
    else this.toggleAttribute('selected', !!v);
  }
  get index() { const s = this.closest('select'); return s ? s.options.indexOf(this) : 0; }
}
reflectBool(HTMLOptionElement.prototype, 'disabled');

class HTMLSelectElement extends HTMLElement {
  get options() { return HTMLCollection.from(this.querySelectorAll('option')); }
  get value() { const o = this.options[this.selectedIndex]; return o ? o.value : ''; }
  set value(v) { const opts = this.options; const i = opts.findIndex(o => o.value === String(v)); opts.forEach((o, k) => o.toggleAttribute('selected', k === i)); }
  get selectedIndex() {
    const opts = this.options;
    const i = opts.findIndex(o => o.hasAttribute('selected'));
    if (this.multiple) return i;
    return opts.length ? Math.max(i, 0) : -1;
  }
  set selectedIndex(i) { this.options.forEach((o, k) => o.toggleAttribute('selected', k === i)); }
  get selectedOptions() {
    const opts = this.options;
    if (this.multiple) return HTMLCollection.from(opts.filter(o => o.hasAttribute('selected')));
    const idx = this.selectedIndex;
    return HTMLCollection.from(idx >= 0 && opts[idx] ? [opts[idx]] : []);
  }
  get length() { return this.options.length; }
  get type() { return this.multiple ? 'select-multiple' : 'select-one'; }
  get form() { return formOf(this); }
  add(o, before) { this.insertBefore(o, before || null); }
  showPicker() {
    // Render an in-engine popup list anchored to the select. Arrows/Home/End move the active
    // option, Enter/Space commits, Escape closes; the keys are handled by the popup's listener
    // on the focused control (the default select handling is cancelled while it is open).
    try { this.focus(); } catch (_) {}
    openSelectPicker(this);
  }
  get validity() { return validityStateFor(this); }
  get validationMessage() { return validationMessageFor(this); }
  get willValidate() { return !this.disabled; }
  checkValidity() { return checkValidityOf(this); }
  reportValidity() { return reportValidityOf(this); }
  setCustomValidity(m) { customValidityMsg.set(this, String(m || '')); }
}
for (const p of ['name']) reflectStr(HTMLSelectElement.prototype, p);
for (const p of ['disabled', 'required', 'multiple']) reflectBool(HTMLSelectElement.prototype, p);

class HTMLButtonElement extends HTMLElement {
  get type() { const t = (this.getAttribute('type') || 'submit').toLowerCase(); return ['button', 'reset', 'submit'].includes(t) ? t : 'submit'; }
  set type(v) { this.setAttribute('type', v); }
  get form() { return formOf(this); }
  get value() { return this.getAttribute('value') || ''; }
  set value(v) { this.setAttribute('value', v); }
  get validity() { return { valid: true, valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: false }; }
  get validationMessage() { return ''; }
  get willValidate() { return false; }
  checkValidity() { return true; }
  reportValidity() { return true; }
  setCustomValidity() {}
}
reflectStr(HTMLButtonElement.prototype, 'name'); reflectBool(HTMLButtonElement.prototype, 'disabled'); reflectBool(HTMLButtonElement.prototype, 'autofocus');

class HTMLFormElement extends HTMLElement {
  get elements() { return HTMLCollection.from(this.querySelectorAll('input, select, textarea, button')); }
  get length() { return this.elements.length; }
  submit() { /* no navigation in Rendrix */ }
  requestSubmit(submitter) {
    if (!this.hasAttribute('novalidate') && !this.reportValidity()) return;
    const ev = new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: submitter || null });
    this.dispatchEvent(ev);
  }
  reset() {
    const ev = new Event('reset', { bubbles: true, cancelable: true });
    if (!this.dispatchEvent(ev)) return;
    for (const c of this.elements) {
      if (c.localName === 'input') { if (c.type === 'checkbox' || c.type === 'radio') c.checked = c.defaultChecked; else c.value = c.defaultValue; }
      else if (c.localName === 'textarea') c.value = c.defaultValue;
    }
  }
  checkValidity() {
    if (this.hasAttribute('novalidate')) return true;
    let ok = true;
    for (const c of this.elements) {
      if (c.checkValidity && !c.checkValidity()) ok = false;
    }
    return ok;
  }
  reportValidity() {
    const ok = this.checkValidity();
    if (!ok) {
      for (const c of this.elements) {
        if (c.validity && !c.validity.valid) {
          try { c.focus(); } catch (_) {}
          showValidationBubble(c);
          break;
        }
      }
    }
    return ok;
  }
}
reflectStr(HTMLFormElement.prototype, 'action'); reflectStr(HTMLFormElement.prototype, 'method', 'method', 'get'); reflectStr(HTMLFormElement.prototype, 'name');

class HTMLAnchorElement extends HTMLElement {
  get href() { const h = this.getAttribute('href'); if (h === null) return ''; try { return new URL(h, location.href).href; } catch (_) { return h; } }
  set href(v) { this.setAttribute('href', v); }
  get pathname() { try { return new URL(this.href).pathname; } catch (_) { return ''; } }
  get search() { try { return new URL(this.href).search; } catch (_) { return ''; } }
  get hash() { try { return new URL(this.href).hash; } catch (_) { return ''; } }
  get origin() { try { return new URL(this.href).origin; } catch (_) { return ''; } }
  toString() { return this.href; }
}
for (const p of ['target', 'rel', 'download']) reflectStr(HTMLAnchorElement.prototype, p);

class HTMLLabelElement extends HTMLElement {
  get control() { const f = this.getAttribute('for'); return f ? document.getElementById(f) : this.querySelector('input, select, textarea, button'); }
  get htmlFor() { return this.getAttribute('for') || ''; }
  set htmlFor(v) { this.setAttribute('for', v); }
  get form() { return formOf(this); }
}

class HTMLImageElement extends HTMLElement {
  get src() { const s = this.getAttribute('src'); if (s === null) return ''; try { return new URL(s, location.href).href; } catch (_) { return s; } }
  set src(v) { this.setAttribute('src', v); }
  get currentSrc() { return this.src; }
  get naturalWidth() { const i = N('image_info', this.getAttribute('src') || ''); return i ? i[0] : 0; }
  get naturalHeight() { const i = N('image_info', this.getAttribute('src') || ''); return i ? i[1] : 0; }
  get complete() { if (!this.hasAttribute('src')) return true; const i = N('image_info', this.getAttribute('src')); return i !== null && i[2]; }
  get width() { return this.hasAttribute('width') ? parseFloat(this.getAttribute('width')) : (this.offsetWidth || this.naturalWidth); }
  set width(v) { this.setAttribute('width', String(v)); }
  get height() { return this.hasAttribute('height') ? parseFloat(this.getAttribute('height')) : (this.offsetHeight || this.naturalHeight); }
  set height(v) { this.setAttribute('height', String(v)); }
  decode() {
    return new Promise((ok, fail) => whenDecoded(this, (good) => good ? ok() : fail(new DOMException('Image failed to decode', 'EncodingError'))));
  }
}
reflectStr(HTMLImageElement.prototype, 'alt'); reflectStr(HTMLImageElement.prototype, 'loading'); reflectStr(HTMLImageElement.prototype, 'decoding');
// Large pictures may be decoded on another thread. Report once that is over either way.
function whenDecoded(img, done) {
  if (!img.hasAttribute('src')) return done(true);
  const src = img.getAttribute('src'), i = N('image_info', src);
  if (i && !i[2]) setTimeout(() => { if (img.getAttribute('src') === src) whenDecoded(img, done); else done(false); }, 4);
  else done(i !== null);
}
function scheduleImageEvents(img) {
  setTimeout(() => {
    const src = img.getAttribute('src');
    if (!src) return;
    // A changed `src` schedules its own event.
    whenDecoded(img, (good) => { if (img.getAttribute('src') === src) img.dispatchEvent(new Event(good ? 'load' : 'error')); });
  }, 0);
}

// Set by gpu-boot.js where `navigator.gpu` exists.
let gpuLoader = null;
// Make what a canvas shows readable: apply queued draws, or fetch what WebGPU drew.
function settleCanvas(src) {
  canvasFlush();
  if ((src._canvas || src)._ctxGPU) mut('gpu_canvas_snapshot', src[ID]);
}

// ----- Canvas 2D command stream -----------------------------------------------------------------
// Drawing appends numbers to one buffer, and strings to a side table, that native code replays in
// order (`canvas_batch`; opcodes in canvas_ops.rs). It is handed over at the end of every task
// and before anything that reads or resizes a canvas.
const cmdWords = new Float64Array(131072), cmdBytes = new Uint8Array(cmdWords.buffer);
let cmdLen = 0, cmdCanvas = -1, cmdStrings = [];
function canvasFlush() {
  if (!cmdLen) return;
  const n = cmdLen, s = cmdStrings;
  cmdLen = 0; cmdCanvas = -1; cmdStrings = [];
  N('canvas_batch', cmdBytes.subarray(0, n * 8), s);
}
// Start a command with `n` arguments. Arguments are coerced before this is called: a `valueOf`
// that draws would otherwise land in the middle of the command.
function canvasCmd(ctx, op, n) {
  if (cmdLen + n + 3 > cmdWords.length) canvasFlush();
  if (cmdCanvas !== ctx._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = ctx._id; }
  cmdWords[cmdLen++] = op;
}
function pathCmd(path, op, n) {
  if (cmdLen + n + 3 > cmdWords.length) canvasFlush();
  cmdWords[cmdLen++] = op + 100; cmdWords[cmdLen++] = path._pid;
}
function put2(a, b) { cmdWords[cmdLen] = a; cmdWords[cmdLen + 1] = b; cmdLen += 2; }
function put4(a, b, c, d) { cmdWords[cmdLen] = a; cmdWords[cmdLen + 1] = b; cmdWords[cmdLen + 2] = c; cmdWords[cmdLen + 3] = d; cmdLen += 4; }
const putString = s => { cmdWords[cmdLen++] = cmdStrings.push(s) - 1; };
// Memo of a pure native lookup, bounded so generated values cannot grow it forever.
function memo(op) {
  const seen = new Map();
  return key => {
    let v = seen.get(key);
    if (v === undefined) {
      if (seen.size >= 512) seen.clear();
      seen.set(key, v = N(op, key));
    }
    return v;
  };
}
const colorCache = new Map();
function canvasColor(key) {
  let v = colorCache.get(key);
  if (v === undefined) {
    if (colorCache.size >= 512) colorCache.clear();
    colorCache.set(key, v = N('canvas_color', key));
  }
  return v;
}
const canvasFontOk = memo('canvas_font_ok'), canvasFilterOk = memo('canvas_filter_ok'), compositeName = memo('canvas_composite_name');

class CanvasPattern {
  constructor(src, repeat) {
    this._src = src;
    this._repeat = repeat;
    this._xf = [1, 0, 0, 1, 0, 0];
  }
  setTransform(m) {
    if (!m || typeof m !== 'object') { this._xf = [1, 0, 0, 1, 0, 0]; return; }
    const a = m.a !== undefined ? +m.a : (m.m11 !== undefined ? +m.m11 : 1);
    const b = m.b !== undefined ? +m.b : (m.m12 !== undefined ? +m.m12 : 0);
    const c = m.c !== undefined ? +m.c : (m.m21 !== undefined ? +m.m21 : 0);
    const d = m.d !== undefined ? +m.d : (m.m22 !== undefined ? +m.m22 : 1);
    const e = m.e !== undefined ? +m.e : (m.m41 !== undefined ? +m.m41 : 0);
    const f = m.f !== undefined ? +m.f : (m.m42 !== undefined ? +m.m42 : 0);
    if ([a, b, c, d, e, f].every(Number.isFinite)) this._xf = [a, b, c, d, e, f];
  }
}

class CanvasGradient {
  constructor(shape) { this._shape = shape; this._stops = []; this._json = null; this._bad = false; }
  addColorStop(offset, color) {
    offset = +offset;
    if (!Number.isFinite(offset) || offset < 0 || offset > 1) throw new DOMException('The provided float value is non-finite', 'SyntaxError');
    color = String(color);
    if (!canvasColor(color)) this._bad = true;
    this._stops.push([offset, color]); this._json = null;
  }
  _text() { return this._json || (this._json = JSON.stringify({ ...this._shape, stops: this._stops })); }
}
// Path construction, identical on contexts (the current path) and Path2D.
function pathMethods(proto, cmd) {
  const negative = what => { throw new DOMException(what + ' must be non-negative', 'IndexSizeError'); };
  const methods = {
    moveTo(x, y) { x = +x; y = +y; cmd(this, 5, 2); cmdWords[cmdLen] = x; cmdWords[cmdLen + 1] = y; cmdLen += 2; },
    lineTo(x, y) { x = +x; y = +y; cmd(this, 6, 2); cmdWords[cmdLen] = x; cmdWords[cmdLen + 1] = y; cmdLen += 2; },
    rect(x, y, w, h) { x = +x; y = +y; w = +w; h = +h; cmd(this, 7, 4); cmdWords[cmdLen] = x; cmdWords[cmdLen + 1] = y; cmdWords[cmdLen + 2] = w; cmdWords[cmdLen + 3] = h; cmdLen += 4; },
    arc(x, y, r, a0, a1, ccw) {
      x = +x; y = +y; r = +r; a0 = +a0; a1 = +a1;
      if (r < 0) negative('arc radius');
      cmd(this, 8, 6);
      cmdWords[cmdLen] = x; cmdWords[cmdLen + 1] = y; cmdWords[cmdLen + 2] = r;
      cmdWords[cmdLen + 3] = a0; cmdWords[cmdLen + 4] = a1; cmdWords[cmdLen + 5] = ccw ? 1 : 0;
      cmdLen += 6;
    },
    ellipse(x, y, rx, ry, rot, a0, a1, ccw) {
      x = +x; y = +y; rx = +rx; ry = +ry; rot = +rot; a0 = +a0; a1 = +a1;
      if (rx < 0 || ry < 0) negative('ellipse radii');
      cmd(this, 9, 8); put4(x, y, rx, ry); put4(rot, a0, a1, ccw ? 1 : 0);
    },
    quadraticCurveTo(cx, cy, x, y) { cx = +cx; cy = +cy; x = +x; y = +y; cmd(this, 10, 4); put4(cx, cy, x, y); },
    bezierCurveTo(ax, ay, bx, by, x, y) { ax = +ax; ay = +ay; bx = +bx; by = +by; x = +x; y = +y; cmd(this, 11, 6); put4(ax, ay, bx, by); put2(x, y); },
    closePath() { cmd(this, 4, 0); },
    roundRect(x, y, w, h, radii = 0) {
      x = +x; y = +y; w = +w; h = +h;
      const list = (Array.isArray(radii) ? radii : [radii]).map(r => typeof r === 'object' && r ? [+(r.x || 0), +(r.y || 0)] : [+r, +r]);
      if (list.length < 1 || list.length > 4) throw new RangeError('roundRect: between one and four radii are required');
      if (list.some(r => r[0] < 0 || r[1] < 0)) throw new RangeError('roundRect: radii must be non-negative');
      if (![x, y, w, h, ...list.flat()].every(Number.isFinite)) return;
      const [a, b = a, c = a, d = b] = list;
      const W = Math.abs(w), H = Math.abs(h), over = (n, d) => (d > 0 ? n / d : Infinity);
      const k = Math.min(1, over(W, a[0] + b[0]), over(W, d[0] + c[0]), over(H, a[1] + d[1]), over(H, b[1] + c[1]));
      // Negative sizes mirror the shape around its origin.
      const px = v => x + (w < 0 ? -v : v), py = v => y + (h < 0 ? -v : v), K = 0.5522847498307936;
      const corner = (r, cx, cy, sx, sy, first) => {
        const rx = r[0] * k, ry = r[1] * k;
        const p = [px(cx + sx * rx), py(cy)], q = [px(cx), py(cy + sy * ry)];
        const p1 = [px(cx + sx * rx * (1 - K)), py(cy)], q1 = [px(cx), py(cy + sy * ry * (1 - K))];
        const [s, s1, e1, e] = first ? [q, q1, p1, p] : [p, p1, q1, q];
        this.lineTo(s[0], s[1]);
        if (rx && ry) this.bezierCurveTo(s1[0], s1[1], e1[0], e1[1], e[0], e[1]);
        else this.lineTo(px(cx), py(cy));
      };
      this.moveTo(px(a[0] * k), py(0));
      corner(b, W, 0, -1, 1, false);
      corner(c, W, H, -1, -1, true);
      corner(d, 0, H, 1, -1, false);
      corner(a, 0, 0, 1, 1, true);
      this.closePath();
      this.moveTo(x, y);
    },
  };
  for (const name of Object.keys(methods)) Object.defineProperty(proto, name, { value: methods[name], writable: true, configurable: true });
}
const pathFinalizer = typeof FinalizationRegistry === 'function'
  ? new FinalizationRegistry(pid => pathCmd({ _pid: pid }, 3, 0))
  : { register() {} };
class Path2D {
  constructor(path) {
    if (path === undefined) this._pid = N('canvas_path_create');
    else if (path instanceof Path2D) { canvasFlush(); this._pid = mut('canvas_path_clone', path._pid); }
    else throw new DOMException('Path2D string parsing is not supported', 'NotSupportedError');
    pathFinalizer.register(this, this._pid);
  }
}
pathMethods(Path2D.prototype, pathCmd);
const CAPS = ['butt', 'round', 'square'], JOINS = ['miter', 'round', 'bevel'];
const evenOdd = (path, rule) => (path instanceof Path2D ? rule : path) === 'evenodd' ? 1 : 0;
class CanvasRenderingContext2D {
  constructor(canvas, options) {
    Object.defineProperty(this, '_id', { value: canvas[ID] });
    this._resetCache();
    N('canvas_ensure', this._id, !!(options && options.willReadFrequently));
  }
  _resetCache() {
    this._fill = '#000000'; this._stroke = '#000000';
    this._lineWidth = 1; this._lineCap = 'butt'; this._lineJoin = 'miter'; this._alpha = 1;
    this._font = '10px sans-serif'; this._align = 'start'; this._baseline = 'alphabetic';
    this._shadowColor = 'rgba(0, 0, 0, 0)'; this._shadowBlur = 0; this._shadowX = 0; this._shadowY = 0;
    this._composite = 'source-over';
    this._filter = 'none';
    this._stack = [];
  }
  get canvas() { return wrap(this._id); }
  _num(op, v) { canvasCmd(this, op, 1); cmdWords[cmdLen++] = v; }
  _str(op, v) { canvasCmd(this, op, 1); putString(v); }
  // ----- state -----
  save() {
    canvasCmd(this, 1, 0);
    this._stack.push([this._fill, this._stroke, this._lineWidth, this._lineCap, this._lineJoin, this._alpha, this._composite,
      this._font, this._align, this._baseline, this._shadowColor, this._shadowBlur, this._shadowX, this._shadowY, this._filter]);
  }
  restore() {
    canvasCmd(this, 2, 0);
    const s = this._stack.pop();
    if (s) [this._fill, this._stroke, this._lineWidth, this._lineCap, this._lineJoin, this._alpha, this._composite,
      this._font, this._align, this._baseline, this._shadowColor, this._shadowBlur, this._shadowX, this._shadowY, this._filter] = s;
  }
  // ----- transform (canvas matrix convention: x' = a*x + c*y + e) -----
  _matrix(op, a, b, c, d, e, f) { canvasCmd(this, op, 6); put4(a, b, c, d); put2(e, f); }
  translate(x, y) { this._matrix(12, 1, 0, 0, 1, +x, +y); }
  scale(x, y) { this._matrix(12, +x, 0, 0, +(y === undefined ? x : y), 0, 0); }
  rotate(a) { const c = Math.cos(a), s = Math.sin(a); this._matrix(12, c, s, -s, c, 0, 0); }
  transform(a, b, c, d, e, f) { this._matrix(12, +a, +b, +c, +d, +e, +f); }
  setTransform(a, b, c, d, e, f) {
    if (a === undefined) this._matrix(13, 1, 0, 0, 1, 0, 0);
    else if (typeof a === 'object' && a) this._matrix(13, +a.a, +a.b, +a.c, +a.d, +a.e, +a.f);
    else this._matrix(13, +a, +b, +c, +d, +e, +f);
  }
  resetTransform() { this._matrix(13, 1, 0, 0, 1, 0, 0); }
  // ----- styles (invalid values are ignored, per spec) -----
  _paint(v, op) {
    if (typeof v === 'string') {
      const c = canvasColor(v);
      if (!c) return false;
      canvasCmd(this, op, 4);
      cmdWords[cmdLen] = c[0]; cmdWords[cmdLen + 1] = c[1]; cmdWords[cmdLen + 2] = c[2]; cmdWords[cmdLen + 3] = c[3];
      cmdLen += 4;
      return true;
    }
    if (v instanceof CanvasPattern) {
      const src = v._src;
      const isCanvas = src instanceof HTMLCanvasElement || src instanceof ImageBitmap;
      if (isCanvas && (src._canvas || src)._ctxGPU) settleCanvas(src);
      canvasCmd(this, 38, 10);
      cmdWords[cmdLen++] = op === 15 ? 1 : 0;
      cmdWords[cmdLen++] = isCanvas ? 1 : 0;
      if (isCanvas) cmdWords[cmdLen++] = src[ID];
      else putString(src.getAttribute('src') || '');
      cmdWords[cmdLen++] = v._repeat;
      put4(v._xf[0], v._xf[1], v._xf[2], v._xf[3]);
      put2(v._xf[4], v._xf[5]);
      return true;
    }
    if (v instanceof CanvasGradient) {
      if (v._stops.length) {
        if (v._bad) return false;
        this._str(op + 2, v._text());
        return true;
      }
      v = '#000000';
    } else {
      v = String(v);
    }
    const c = canvasColor(v);
    if (!c) return false;
    canvasCmd(this, op, 4);
    cmdWords[cmdLen] = c[0]; cmdWords[cmdLen + 1] = c[1]; cmdWords[cmdLen + 2] = c[2]; cmdWords[cmdLen + 3] = c[3];
    cmdLen += 4;
    return true;
  }
  get fillStyle() { return this._fill; }
  set fillStyle(v) {
    if (typeof v === 'string') {
      if (v === this._fill) return;
      let c = colorCache.get(v);
      if (c === undefined) c = canvasColor(v);
      if (!c) return;
      if (cmdLen + 7 > 131072) canvasFlush();
      if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
      cmdWords[cmdLen] = 14; cmdWords[cmdLen + 1] = c[0]; cmdWords[cmdLen + 2] = c[1]; cmdWords[cmdLen + 3] = c[2]; cmdWords[cmdLen + 4] = c[3];
      cmdLen += 5;
      this._fill = v;
      return;
    }
    if (this._paint(v, 14)) this._fill = v;
  }
  get strokeStyle() { return this._stroke; }
  set strokeStyle(v) {
    if (typeof v === 'string') {
      if (v === this._stroke) return;
      let c = colorCache.get(v);
      if (c === undefined) c = canvasColor(v);
      if (!c) return;
      if (cmdLen + 7 > 131072) canvasFlush();
      if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
      cmdWords[cmdLen] = 15; cmdWords[cmdLen + 1] = c[0]; cmdWords[cmdLen + 2] = c[1]; cmdWords[cmdLen + 3] = c[2]; cmdWords[cmdLen + 4] = c[3];
      cmdLen += 5;
      this._stroke = v;
      return;
    }
    if (this._paint(v, 15)) this._stroke = v;
  }
  get lineWidth() { return this._lineWidth; }
  set lineWidth(v) { v = +v; if (Number.isFinite(v) && v > 0) { this._num(18, v); this._lineWidth = v; } }
  get lineCap() { return this._lineCap; }
  set lineCap(v) { const i = CAPS.indexOf(v); if (i >= 0) { this._num(19, i); this._lineCap = v; } }
  get lineJoin() { return this._lineJoin; }
  set lineJoin(v) { const i = JOINS.indexOf(v); if (i >= 0) { this._num(20, i); this._lineJoin = v; } }
  get globalAlpha() { return this._alpha; }
  set globalAlpha(v) { v = +v; if (Number.isFinite(v) && v >= 0 && v <= 1) { this._num(21, v); this._alpha = v; } }
  // Shadows: box-blur approximation; drawImage casts no shadow (documented). Invalid values ignored.
  get shadowColor() { return this._shadowColor; }
  set shadowColor(v) { v = String(v); const c = canvasColor(v); if (c) { canvasCmd(this, 23, 4); put4(c[0], c[1], c[2], c[3]); this._shadowColor = v; } }
  get shadowBlur() { return this._shadowBlur; }
  set shadowBlur(v) { v = +v; if (Number.isFinite(v) && v >= 0) { this._num(24, v); this._shadowBlur = v; } }
  get shadowOffsetX() { return this._shadowX; }
  set shadowOffsetX(v) { v = +v; if (Number.isFinite(v)) { canvasCmd(this, 25, 2); put2(v, this._shadowY); this._shadowX = v; } }
  get shadowOffsetY() { return this._shadowY; }
  set shadowOffsetY(v) { v = +v; if (Number.isFinite(v)) { canvasCmd(this, 25, 2); put2(this._shadowX, v); this._shadowY = v; } }
  // Non-separable modes (hue/saturation/color/luminosity) fall back to source-over.
  get globalCompositeOperation() { return this._composite; }
  set globalCompositeOperation(v) { v = compositeName(String(v)); this._str(22, v); this._composite = v; }
  get filter() { return this._filter; }
  set filter(v) {
    v = String(v).trim();
    if (canvasFilterOk(v)) { this._str(39, v); this._filter = v; }
  }
  // ----- text (shaped through the shared TextSystem; invalid values are ignored) -----
  get font() { return this._font; }
  set font(v) { v = String(v); if (canvasFontOk(v)) { this._str(26, v); this._font = v; } }
  get textAlign() { return this._align; }
  set textAlign(v) { if (['start', 'end', 'left', 'right', 'center'].includes(v)) { this._str(27, v); this._align = v; } }
  get textBaseline() { return this._baseline; }
  set textBaseline(v) { if (['alphabetic', 'top', 'hanging', 'middle', 'ideographic', 'bottom'].includes(v)) { this._str(28, v); this._baseline = v; } }
  _text(text, x, y, maxWidth, stroke) {
    text = String(text); x = +x; y = +y; maxWidth = maxWidth === undefined ? NaN : +maxWidth;
    if (!Number.isFinite(x) || !Number.isFinite(y)) return;
    canvasCmd(this, 35, 5); putString(text); put4(x, y, maxWidth, stroke);
  }
  fillText(text, x, y, maxWidth) { this._text(text, x, y, maxWidth, 0); }
  strokeText(text, x, y, maxWidth) { this._text(text, x, y, maxWidth, 1); }
  measureText(text) {
    canvasFlush();
    const m = JSON.parse(N('canvas_measure_text', this._id, String(text)));
    return {
      width: m.w, actualBoundingBoxLeft: 0, actualBoundingBoxRight: m.w,
      actualBoundingBoxAscent: m.a, actualBoundingBoxDescent: m.d,
      fontBoundingBoxAscent: m.a, fontBoundingBoxDescent: m.d,
      emHeightAscent: m.a, emHeightDescent: m.d, alphabeticBaseline: m.a,
    };
  }
  // ----- paths (each of fill/stroke/clip takes an optional Path2D + fillRule) -----
  beginPath() {
    if (cmdLen + 3 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen++] = 3;
  }
  fill(path, rule) {
    if (cmdLen + 5 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen] = 29;
    if (path === undefined) { cmdWords[cmdLen + 1] = 0; cmdWords[cmdLen + 2] = 0; cmdLen += 3; return; }
    cmdWords[cmdLen + 1] = path instanceof Path2D ? path._pid : 0; cmdWords[cmdLen + 2] = evenOdd(path, rule); cmdLen += 3;
  }
  stroke(path) {
    if (cmdLen + 4 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen] = 30;
    cmdWords[cmdLen + 1] = path === undefined ? 0 : (path instanceof Path2D ? path._pid : 0);
    cmdLen += 2;
  }
  clip(path, rule) { canvasCmd(this, 31, 2); put2(path instanceof Path2D ? path._pid : 0, evenOdd(path, rule)); }
  fillRect(x, y, w, h) {
    x = +x; y = +y; w = +w; h = +h;
    if (cmdLen + 7 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen] = 32; cmdWords[cmdLen + 1] = x; cmdWords[cmdLen + 2] = y; cmdWords[cmdLen + 3] = w; cmdWords[cmdLen + 4] = h;
    cmdLen += 5;
  }
  strokeRect(x, y, w, h) { x = +x; y = +y; w = +w; h = +h; canvasCmd(this, 33, 4); put4(x, y, w, h); }
  clearRect(x, y, w, h) { x = +x; y = +y; w = +w; h = +h; canvasCmd(this, 34, 4); put4(x, y, w, h); }
  createLinearGradient(x0, y0, x1, y1) { return new CanvasGradient({ type: 'linear', x0: +x0, y0: +y0, x1: +x1, y1: +y1 }); }
  createRadialGradient(x0, y0, r0, x1, y1, r1) {
    [x0, y0, r0, x1, y1, r1] = [+x0, +y0, +r0, +x1, +y1, +r1];
    if (r0 < 0 || r1 < 0) throw new DOMException('The radius is negative', 'IndexSizeError');
    if (![x0, y0, r0, x1, y1, r1].every(Number.isFinite)) throw new DOMException('The provided float value is non-finite', 'SyntaxError');
    return new CanvasGradient({ type: 'radial', x0, y0, r0, x1, y1, r1 });
  }
  createConicGradient(startAngle, x, y) {
    const [start, cx, cy] = [+startAngle, +x, +y];
    if (![start, cx, cy].every(Number.isFinite)) throw new DOMException('The provided float value is non-finite', 'SyntaxError');
    return new CanvasGradient({ type: 'conic', x: cx, y: cy, start });
  }
  createPattern(src, repetition) {
    const rep = repetition === undefined || repetition === null || repetition === '' ? 'repeat' : String(repetition);
    const code = rep === 'repeat' ? 0 : rep === 'repeat-x' ? 1 : rep === 'repeat-y' ? 2 : rep === 'no-repeat' ? 3 : -1;
    if (code < 0) throw new DOMException(`createPattern: invalid repetition '${rep}'`, 'SyntaxError');
    if (src instanceof HTMLCanvasElement || src instanceof ImageBitmap) {
      if (src.width === 0 || src.height === 0) return null;
      return new CanvasPattern(src, code);
    }
    if (src instanceof HTMLImageElement) {
      return new CanvasPattern(src, code);
    }
    throw new TypeError('createPattern: argument is not an image or canvas');
  }
  // ----- images -----
  drawImage(src, ...a) {
    let url = null, sx, sy, sw, sh, dx, dy, dw, dh;
    if (src instanceof HTMLCanvasElement || src instanceof ImageBitmap) { sw = src.width; sh = src.height; if ((src._canvas || src)._ctxGPU) settleCanvas(src); }
    else if (src instanceof HTMLImageElement) {
      url = src.getAttribute('src') || '';
      const info = N('image_info', url);
      if (!info) return; // not loaded yet: paints nothing
      sw = info[0]; sh = info[1];
    } else throw new TypeError("drawImage: argument is not an image or canvas");
    if (a.length === 2) [dx, dy] = a, [dw, dh] = [sw, sh], [sx, sy] = [0, 0];
    else if (a.length === 4) [dx, dy, dw, dh] = a, [sx, sy] = [0, 0];
    else if (a.length === 8) [sx, sy, sw, sh, dx, dy, dw, dh] = a;
    else throw new TypeError(`drawImage: ${a.length + 1} arguments`);
    [sx, sy, sw, sh, dx, dy, dw, dh] = [+sx, +sy, +sw, +sh, +dx, +dy, +dw, +dh];
    if (sw <= 0 || sh <= 0 || dw === 0 || dh === 0 || !Number.isFinite(sx + sy + sw + sh + dx + dy + dw + dh)) return;
    if (url === null) { canvasCmd(this, 36, 9); cmdWords[cmdLen++] = src[ID]; }
    else { canvasCmd(this, 37, 9); putString(url); }
    put4(sx, sy, sw, sh); put4(dx, dy, dw, dh);
  }
  // ----- pixels -----
  getImageData(sx, sy, sw, sh) {
    [sx, sy, sw, sh] = [Math.floor(sx), Math.floor(sy), Math.floor(sw), Math.floor(sh)];
    if (!sw || !sh) throw new DOMException('getImageData dimensions must be non-zero', 'IndexSizeError');
    if (sw < 0) { sx += sw; sw = -sw; }
    if (sh < 0) { sy += sh; sh = -sh; }
    canvasFlush();
    return new ImageData(new Uint8ClampedArray(mut('canvas_get_data', this._id, sx, sy, sw, sh)), sw, sh);
  }
  putImageData(data, dx, dy, x, y, w, h) {
    if (!(data instanceof ImageData)) throw new TypeError('putImageData: argument is not ImageData');
    let d = data.data, W = data.width, H = data.height;
    dx = Math.floor(dx); dy = Math.floor(dy);
    if (x !== undefined) {
      // Only the dirty rectangle is written.
      let x0 = Math.floor(x), y0 = Math.floor(y), x1 = x0 + Math.floor(w), y1 = y0 + Math.floor(h);
      [x0, x1] = [Math.max(0, Math.min(x0, x1)), Math.min(W, Math.max(x0, x1))];
      [y0, y1] = [Math.max(0, Math.min(y0, y1)), Math.min(H, Math.max(y0, y1))];
      if (!(x1 > x0 && y1 > y0)) return;
      const cut = new Uint8Array((x1 - x0) * (y1 - y0) * 4);
      for (let r = y0; r < y1; r++) cut.set(d.subarray((r * W + x0) * 4, (r * W + x1) * 4), (r - y0) * (x1 - x0) * 4);
      d = cut; W = x1 - x0; H = y1 - y0; dx += x0; dy += y0;
    }
    canvasFlush();
    mut('canvas_put_data', this._id, new Uint8Array(d.buffer, d.byteOffset, d.byteLength), W, H, dx, dy);
  }
  createImageData(a, b) {
    if (a instanceof ImageData) return new ImageData(a.width, a.height);
    const w = Math.abs(Math.floor(a)), h = Math.abs(Math.floor(b));
    if (w === 0 || h === 0) throw new DOMException('createImageData dimensions must be non-zero', 'IndexSizeError');
    return new ImageData(w, h);
  }
}
pathMethods(CanvasRenderingContext2D.prototype, canvasCmd);
// Hot-path overrides on CanvasRenderingContext2D.prototype to avoid the `canvasCmd` closure call
// inside tight Canvas 2D draw loops (QuickJS is interpreted, so per-call overhead dominates).
Object.defineProperties(CanvasRenderingContext2D.prototype, {
  moveTo: { value(x, y) {
    x = +x; y = +y;
    if (cmdLen + 5 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen] = 5; cmdWords[cmdLen + 1] = x; cmdWords[cmdLen + 2] = y; cmdLen += 3;
  }, writable: true, configurable: true },
  lineTo: { value(x, y) {
    x = +x; y = +y;
    if (cmdLen + 5 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen] = 6; cmdWords[cmdLen + 1] = x; cmdWords[cmdLen + 2] = y; cmdLen += 3;
  }, writable: true, configurable: true },
  rect: { value(x, y, w, h) {
    x = +x; y = +y; w = +w; h = +h;
    if (cmdLen + 7 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen] = 7; cmdWords[cmdLen + 1] = x; cmdWords[cmdLen + 2] = y; cmdWords[cmdLen + 3] = w; cmdWords[cmdLen + 4] = h; cmdLen += 5;
  }, writable: true, configurable: true },
  arc: { value(x, y, r, a0, a1, ccw) {
    x = +x; y = +y; r = +r; a0 = +a0; a1 = +a1;
    if (r < 0) throw new DOMException('arc radius must be non-negative', 'IndexSizeError');
    if (cmdLen + 9 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen] = 8; cmdWords[cmdLen + 1] = x; cmdWords[cmdLen + 2] = y; cmdWords[cmdLen + 3] = r;
    cmdWords[cmdLen + 4] = a0; cmdWords[cmdLen + 5] = a1; cmdWords[cmdLen + 6] = ccw ? 1 : 0; cmdLen += 7;
  }, writable: true, configurable: true },
  closePath: { value() {
    if (cmdLen + 3 > 131072) canvasFlush();
    if (cmdCanvas !== this._id) { cmdWords[cmdLen++] = 0; cmdWords[cmdLen++] = cmdCanvas = this._id; }
    cmdWords[cmdLen++] = 4;
  }, writable: true, configurable: true },
});
class ImageData {
  constructor(a, b, c) {
    if (typeof a === 'number') {
      this.width = a; this.height = b;
      this.data = new Uint8ClampedArray(a * b * 4);
    } else {
      this.data = a instanceof Uint8ClampedArray ? a : new Uint8ClampedArray(a);
      this.width = b; this.height = c === undefined ? this.data.length / 4 / b : c;
    }
  }
}
global.CanvasRenderingContext2D = CanvasRenderingContext2D;
global.CanvasGradient = CanvasGradient;
global.CanvasPattern = CanvasPattern;
global.Path2D = Path2D;
global.ImageData = ImageData;

class HTMLCanvasElement extends HTMLElement {
  getContext(kind, options) {
    kind = String(kind === undefined ? '' : kind);
    canvasFlush();
    if (this._ctxGPU && kind !== 'webgpu') return null;
    if (kind === '2d') {
      if (!this._ctx2d) this._ctx2d = new CanvasRenderingContext2D(this, options);
      else N('canvas_ensure', this[ID]);
      return this._ctx2d;
    }
    // Minimal WebGL subset over the shared scene store (see the 3D section above).
    if (kind === 'webgl' || kind === 'experimental-webgl') {
      if (!this._ctxGL) this._ctxGL = new WebGLRenderingContext(this);
      else N('canvas_ensure', this[ID]);
      return this._ctxGL;
    }
    if (kind === 'webgl2') {
      if (!this._ctxGL2) this._ctxGL2 = new WebGL2RenderingContext(this);
      else N('canvas_ensure', this[ID]);
      return this._ctxGL2;
    }
    if (kind === 'webgpu' && gpuLoader) {
      if (this._ctx2d || this._ctxGL || this._ctxGL2) return null;
      return this._ctxGPU || (this._ctxGPU = new (gpuLoader().classes.GPUCanvasContext)(this));
    }
    // 'bitmaprenderer': not implemented — null for feature detection.
    return null;
  }
  toDataURL(type) {
    if (type !== undefined && String(type) !== 'image/png') { /* only image/png; still returns PNG */ }
    if (this.width === 0 || this.height === 0) return 'data:,';
    settleCanvas(this);
    return N('canvas_data_url', this[ID]);
  }
  toBlob(callback, type) {
    if (typeof callback !== 'function') throw new TypeError('Failed to execute \'toBlob\' on \'HTMLCanvasElement\': parameter 1 is not of type \'Function\'.');
    if (this.width === 0 || this.height === 0) { callback(null); return; }
    settleCanvas(this);
    const url = N('canvas_data_url', this[ID]);
    if (url === 'data:,') { callback(null); return; }
    const bytes = b64ToBytes(url.slice(url.indexOf(',') + 1));
    // PNG is the only encoding the raster backend exposes; other requested types fall back to it.
    callback(new Blob([bytes], { type: 'image/png' }));
  }
  get width() { return parseInt(this.getAttribute('width') || '300', 10); } set width(v) { this.setAttribute('width', String(v)); }
  get height() { return parseInt(this.getAttribute('height') || '150', 10); } set height(v) { this.setAttribute('height', String(v)); }
  // Assigning a dimension, even its current value, clears the bitmap and resets the context.
  _sized(n) {
    n = String(n).toLowerCase();
    if (n !== 'width' && n !== 'height') return;
    if (this._ctx2d || this._ctxGL || this._ctxGL2) N('canvas_resize', this[ID]);
    if (this._ctx2d) this._ctx2d._resetCache();
    if (this._ctxGPU) this._ctxGPU._resized();
  }
  setAttribute(n, v) { canvasFlush(); super.setAttribute(n, v); this._sized(n); }
  removeAttribute(n) { canvasFlush(); super.removeAttribute(n); this._sized(n); }
}
// OffscreenCanvas is backed by a detached native canvas sharing the Canvas 2D rasterizer.
// It never enters the display list, so it can be drawn into and read back but not painted
// directly; `transferToImageBitmap()` yields a source usable by `drawImage`.
class ImageBitmap {
  constructor(canvas) { this[ID] = canvas[ID]; this.width = canvas.width; this.height = canvas.height; this._canvas = canvas; }
  close() { /* the backing canvas is owned by the OffscreenCanvas that produced it */ }
}
class OffscreenCanvas {
  constructor(w = 300, h = 150) {
    const el = document.createElement('canvas');
    el.width = w; el.height = h;
    this._el = el;
    this._ctx = null;
  }
  get width() { return this._el.width; }
  set width(v) { this._el.width = v; }
  get height() { return this._el.height; }
  set height(v) { this._el.height = v; }
  getContext(kind, options) {
    if (kind === '2d') {
      if (!this._ctx) this._ctx = this._el.getContext('2d', options);
      return this._ctx;
    }
    if (kind === 'webgpu') return this._el.getContext('webgpu');
    return null;
  }
  convertToBlob(opts) {
    const type = opts && opts.type;
    return new Promise(resolve => this._el.toBlob(resolve, type));
  }
  transferToImageBitmap() { return new ImageBitmap(this._el); }
}
class HTMLStyleElement extends HTMLElement { get sheet() { return null; } }
class HTMLLinkElement extends HTMLElement {}
reflectStr(HTMLLinkElement.prototype, 'href'); reflectStr(HTMLLinkElement.prototype, 'rel');
class HTMLScriptElement extends HTMLElement {}
reflectStr(HTMLScriptElement.prototype, 'src'); reflectStr(HTMLScriptElement.prototype, 'type');

// ----- 3D scenes (v1 subset) ------------------------------------------------------------------
// Primary API: `RendrixScene` (desc-based handles on `<canvas>`; the desc schema is shared
// with the future GPU scene backend, so scripts never change). Aliases over the same
// native store (`scene3d_upsert`/`scene3d_remove`/`scene3d_get`):
//   - `Rendrix3D.createBoxScene({...})` builds a one-box desc,
//   - `canvas.getContext('webgl'|'webgl2')` returns a minimal WebGL-subset context
//     (clearColor/clear/enable/viewport, buffer upload for triangle soup, drawArrays).
// `<rendrix-scene>` is a declarative host: scenes attach, round-trip and remove exactly
// like on canvas, but compositing requires `<canvas>` in v1 (paint.rs only composites
// `canvas` tags), so `rendrix-scene` hosts are API-valid and forward-compatible, not
// yet visible. Unsupported GL calls warn and no-op (or return null) — never crash.

const SCENE_HOST_TAGS = ['canvas', 'rendrix-scene'];
function resolveSceneHost(t) {
  const el = typeof t === 'string' ? document.getElementById(t) : t;
  if (!el || !(el instanceof Element)) throw new TypeError('RendrixScene: canvas or element id expected');
  if (!SCENE_HOST_TAGS.includes(el.localName)) throw new TypeError('RendrixScene requires a <canvas> or <rendrix-scene> element');
  return el;
}
function isGpuSceneHost(el) {
  return el.localName === 'rendrix-scene' || (el.localName === 'canvas' && el.hasAttribute('data-3d'));
}
function num3(v, d) {
  return Array.isArray(v) && v.length >= 3 && v.slice(0, 3).every(x => Number.isFinite(+x))
    ? [+v[0], +v[1], +v[2]] : d.slice();
}
function scale3(v) {
  if (Number.isFinite(+v) && +v !== 0) return [+v, +v, +v];
  if (Array.isArray(v) && v.length >= 3 && v.slice(0, 3).every(x => Number.isFinite(+x))) return [+v[0], +v[1], +v[2]];
  return [1, 1, 1];
}
function normalizeMaterial(mat) {
  const m = mat && typeof mat === 'object' ? mat : {};
  const out = {
    color: m.color === undefined ? [1, 1, 1, 1] : m.color,
    metal: Number.isFinite(+(m.metal ?? m.metallic)) ? +(m.metal ?? m.metallic) : 0,
    rough: Number.isFinite(+(m.rough ?? m.roughness)) ? +(m.rough ?? m.roughness) : 0.8,
  };
  if (m.emissive !== undefined) {
    out.emissive = Array.isArray(m.emissive) || typeof m.emissive === 'string'
      ? m.emissive
      : (Number.isFinite(+m.emissive) ? Math.max(0, +m.emissive) : 0);
  } else {
    out.emissive = 0;
  }
  if (Number.isFinite(+m.emissiveIntensity)) out.emissiveIntensity = +m.emissiveIntensity;
  if (m.cull === 'back' || m.cull === 'front' || m.cull === 'none') out.cull = m.cull;
  if (typeof m.doubleSided === 'boolean') out.doubleSided = m.doubleSided;
  const texId = m.textureId ?? m.map ?? m.baseColorTextureId;
  if (Number.isFinite(+texId) && +texId > 0) out.textureId = +texId;
  const normId = m.normalTextureId ?? m.normalMap;
  if (Number.isFinite(+normId) && +normId > 0) out.normalTextureId = +normId;
  if (Number.isFinite(+m.normalScale)) out.normalScale = +m.normalScale;
  const mrId = m.metallicRoughnessTextureId ?? m.metallicRoughnessMap ?? m.roughnessMap;
  if (Number.isFinite(+mrId) && +mrId > 0) out.metallicRoughnessTextureId = +mrId;
  const aoId = m.aoTextureId ?? m.aoMap;
  if (Number.isFinite(+aoId) && +aoId > 0) out.aoTextureId = +aoId;
  if (Number.isFinite(+m.aoIntensity)) out.aoIntensity = +m.aoIntensity;
  const emId = m.emissiveTextureId ?? m.emissiveMap;
  if (Number.isFinite(+emId) && +emId > 0) out.emissiveTextureId = +emId;
  if (Number.isFinite(+m.clearcoat)) out.clearcoat = +m.clearcoat;
  if (Number.isFinite(+m.clearcoatRoughness)) out.clearcoatRoughness = +m.clearcoatRoughness;
  if (typeof m.alphaMode === 'string') out.alphaMode = m.alphaMode;
  if (Number.isFinite(+m.alphaCutoff)) out.alphaCutoff = +m.alphaCutoff;
  if (m.uvScale !== undefined) out.uvScale = m.uvScale;
  if (Array.isArray(m.uvOffset) && m.uvOffset.length >= 2) out.uvOffset = [+m.uvOffset[0], +m.uvOffset[1]];
  if (typeof m.castShadow === 'boolean') out.castShadow = m.castShadow;
  if (typeof m.receiveShadow === 'boolean') out.receiveShadow = m.receiveShadow;
  if (typeof m.unlit === 'boolean') out.unlit = m.unlit;
  if (Number.isFinite(+m.transmission)) out.transmission = +m.transmission;
  if (Number.isFinite(+m.ior)) out.ior = +m.ior;
  if (Number.isFinite(+m.thickness)) out.thickness = +m.thickness;
  if (m.attenuationColor !== undefined) out.attenuationColor = m.attenuationColor;
  if (Number.isFinite(+m.shaderId) && +m.shaderId > 0) out.shaderId = +m.shaderId;
  if (Array.isArray(m.shaderUniforms)) out.shaderUniforms = m.shaderUniforms;
  return out;
}
function normalizeTransform(xf) {
  const t = xf && typeof xf === 'object' ? xf : {};
  if (Array.isArray(t.matrix) && t.matrix.length === 16) return { matrix: t.matrix.map(Number) };
  return {
    pos: num3(t.pos ?? t.position, [0, 0, 0]),
    rotEulerDeg: num3(t.rotEulerDeg !== undefined ? t.rotEulerDeg : t.rot, [0, 0, 0]),
    scale: scale3(t.scale),
  };
}
function normalizeMesh(m, i) {
  if (!m || typeof m !== 'object') throw new TypeError(`RendrixScene: mesh ${i} must be an object`);
  const geo = m.geo && typeof m.geo === 'object' ? { ...m.geo } : {};
  if (typeof geo.kind !== 'string' || !geo.kind) throw new DOMException(`RendrixScene: mesh ${i} needs geo.kind`, 'NotSupportedError');
  const mesh = {
    geo,
    material: normalizeMaterial(m.material),
    transform: normalizeTransform(m.transform),
  };
  if (typeof m.name === 'string') mesh.name = m.name;
  if (typeof m.visible === 'boolean') mesh.visible = m.visible;
  if (Number.isInteger(m.parent) && m.parent >= 0) mesh.parent = m.parent;
  if (Number.isInteger(m.skin) && m.skin >= 0) mesh.skin = m.skin;
  if (Array.isArray(m.morphWeights)) mesh.morphWeights = m.morphWeights.map(Number);
  if (Array.isArray(m.instances) && m.instances.length) {
    mesh.instances = m.instances.map((it, j) => {
      if (!it || typeof it !== 'object') throw new TypeError(`RendrixScene: mesh ${i} instance ${j} must be an object`);
      return normalizeTransform(it);
    });
  }
  return mesh;
}
function defaultSceneCamera() { return { fovY: 45, near: 0.1, far: 200, position: [0, 0, 5], lookAt: [0, 0, 0] }; }
function normalizeDesc(desc) {
  if (!desc || typeof desc !== 'object') throw new TypeError('RendrixScene: scene description must be an object');
  const cam = desc.camera && typeof desc.camera === 'object' ? desc.camera : {};
  const d = defaultSceneCamera();
  const out = {
    camera: {
      fovY: Number.isFinite(+cam.fovY) ? +cam.fovY : d.fovY,
      near: Number.isFinite(+cam.near) && +cam.near > 0 ? +cam.near : d.near,
      far: Number.isFinite(+cam.far) ? +cam.far : d.far,
      position: num3(cam.position, d.position),
      lookAt: num3(cam.lookAt, d.lookAt),
    },
    meshes: Array.isArray(desc.meshes) ? desc.meshes.map(normalizeMesh) : [],
    lights: Array.isArray(desc.lights) && desc.lights.length ? desc.lights : [{ dir: [0.4, 0.8, 0.6] }],
    background: desc.background !== undefined ? desc.background : (desc.clearColor !== undefined ? desc.clearColor : [0, 0, 0, 0]),
  };
  if (Array.isArray(cam.up)) out.camera.up = num3(cam.up, [0, 1, 0]);
  if (desc.shadows !== undefined) out.shadows = desc.shadows;
  if (desc.environment !== undefined) out.environment = desc.environment;
  if (desc.fog !== undefined) out.fog = desc.fog;
  if (desc.post !== undefined) out.post = desc.post;
  if (Array.isArray(desc.skins)) out.skins = desc.skins;
  if (Array.isArray(desc.animations)) out.animations = desc.animations;
  return out;
}
class RendrixSceneHandle {
  constructor(el, desc) { Object.defineProperty(this, '_el', { value: el }); this._desc = desc; }
  get canvas() { return this._el; }
  get desc() { return JSON.parse(JSON.stringify(this._desc)); }
  update(desc) { this._desc = normalizeDesc(desc); mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc)); return this; }
  setCamera(cam) {
    const merged = { ...this._desc.camera, ...(cam || {}) };
    const full = normalizeDesc({ camera: merged, meshes: [], lights: this._desc.lights });
    this._desc.camera = full.camera;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_camera', this._el[ID], JSON.stringify(this._desc.camera));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setMeshTransform(index, transform) {
    const xf = normalizeTransform(transform);
    if (this._desc.meshes[index]) this._desc.meshes[index].transform = xf;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_transform', this._el[ID], +index, JSON.stringify(xf));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setInstances(index, instances) {
    const arr = Array.isArray(instances) ? instances.map(normalizeTransform) : [];
    if (this._desc.meshes[index]) this._desc.meshes[index].instances = arr;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_instances', this._el[ID], +index, JSON.stringify(arr));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setMeshMaterial(index, material) {
    const mat = normalizeMaterial(material);
    if (this._desc.meshes[index]) this._desc.meshes[index].material = mat;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_material', this._el[ID], +index, JSON.stringify(mat));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setMeshVisible(index, visible) {
    const v = !!visible;
    if (this._desc.meshes[index]) this._desc.meshes[index].visible = v;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_visible', this._el[ID], +index, v);
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setLight(index, light) {
    if (!this._desc.lights) this._desc.lights = [];
    this._desc.lights[index] = light;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_light', this._el[ID], +index, JSON.stringify(light));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setEnvironment(env) {
    this._desc.environment = env;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_environment', this._el[ID], JSON.stringify(env));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setPost(post) {
    this._desc.post = post;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_post', this._el[ID], JSON.stringify(post));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setFog(fog) {
    this._desc.fog = fog;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_fog', this._el[ID], JSON.stringify(fog));
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  addMesh(meshDesc) {
    const mesh = normalizeMesh(meshDesc, this._desc.meshes.length);
    this._desc.meshes.push(mesh);
    if (isGpuSceneHost(this._el)) {
      return N('scene3d_add_mesh', this._el[ID], JSON.stringify(mesh));
    }
    mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    return this._desc.meshes.length - 1;
  }
  _add(geo, opts = {}) {
    const mat = opts.material ? { ...opts.material } : {
      color: opts.color !== undefined ? opts.color : [1, 1, 1, 1],
      emissive: opts.emissive ?? 0,
      metal: opts.metal, rough: opts.rough, cull: opts.cull,
      textureId: opts.textureId, normalMap: opts.normalMap,
      metallicRoughnessMap: opts.metallicRoughnessMap, aoMap: opts.aoMap,
      emissiveMap: opts.emissiveMap, clearcoat: opts.clearcoat,
      clearcoatRoughness: opts.clearcoatRoughness, uvScale: opts.uvScale,
      transmission: opts.transmission, ior: opts.ior, thickness: opts.thickness,
      attenuationColor: opts.attenuationColor, shaderId: opts.shaderId,
      shaderUniforms: opts.shaderUniforms,
    };
    return this.addMesh({
      name: opts.name,
      geo,
      material: mat,
      parent: opts.parent,
      transform: { pos: opts.pos || opts.position || [0, 0, 0], rotEulerDeg: opts.rot || opts.rotEulerDeg || [0, 0, 0], scale: opts.scale === undefined ? 1 : opts.scale },
      instances: opts.instances,
      visible: opts.visible,
    });
  }
  addGroup(opts = {}) { return this._add({ kind: 'empty' }, opts); }
  addBox(opts) { return this._add({ kind: 'box', size: (opts && opts.size !== undefined) ? opts.size : 1 }, opts); }
  addPlane(opts) { return this._add({ kind: 'plane', size: (opts && opts.size !== undefined) ? opts.size : 1, segments: opts && opts.segments }, opts); }
  addSphere(opts) { return this._add({ kind: 'sphere', size: (opts && opts.size !== undefined) ? opts.size : 0.5, segments: opts && opts.segments, rings: opts && opts.rings }, opts); }
  addCylinder(opts) { return this._add({ kind: 'cylinder', radiusTop: opts && opts.radiusTop, radiusBottom: opts && opts.radiusBottom, radius: opts && opts.radius, height: opts && opts.height, segments: opts && opts.segments }, opts); }
  addCone(opts) { return this._add({ kind: 'cone', radius: opts && opts.radius, height: opts && opts.height, segments: opts && opts.segments }, opts); }
  addTorus(opts) { return this._add({ kind: 'torus', radius: opts && opts.radius, tube: opts && opts.tube, segments: opts && opts.segments, rings: opts && opts.rings }, opts); }
  addCapsule(opts) { return this._add({ kind: 'capsule', radius: opts && opts.radius, length: opts && opts.length, segments: opts && opts.segments }, opts); }
  addIcosphere(opts) { return this._add({ kind: 'icosphere', subdivisions: opts && opts.subdivisions }, opts); }
  setMeshParent(index, parent) {
    const p = (parent === null || parent === undefined || parent < 0) ? -1 : +parent;
    if (this._desc.meshes[index]) {
      if (p < 0) delete this._desc.meshes[index].parent;
      else this._desc.meshes[index].parent = p;
    }
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_parent', this._el[ID], +index, p);
    } else {
      mut('scene3d_upsert', this._el[ID], JSON.stringify(this._desc));
    }
    return this;
  }
  setMorphWeights(index, weights) {
    const arr = Array.isArray(weights) ? weights.map(Number) : [];
    if (this._desc.meshes[index]) this._desc.meshes[index].morphWeights = arr;
    if (isGpuSceneHost(this._el)) {
      mut('scene3d_set_morph_weights', this._el[ID], +index, JSON.stringify(arr));
    }
    return this;
  }
  playAnimation(clip, opts = {}) {
    const looping = opts.loop !== undefined ? !!opts.loop : (opts.looping !== undefined ? !!opts.looping : true);
    const speed = Number.isFinite(+opts.speed) ? +opts.speed : 1.0;
    return N('scene3d_play_animation', this._el[ID], String(clip), looping, speed);
  }
  stopAnimation(clipIndex) {
    const idx = (clipIndex === null || clipIndex === undefined) ? -1 : +clipIndex;
    mut('scene3d_stop_animation', this._el[ID], idx);
    return this;
  }
  stepAnimations(dt) {
    return !!N('scene3d_step_animations', this._el[ID], +dt || 0);
  }
  getAnimations() {
    return JSON.parse(N('scene3d_list_animations', this._el[ID]));
  }
  setTime(seconds) {
    mut('scene3d_set_time', this._el[ID], +seconds || 0);
    return this;
  }
  addGltf(src, transform) {
    const raw = N('scene3d_append_gltf', this._el[ID], String(src), JSON.stringify(transform || {}));
    return JSON.parse(raw);
  }
  raycast(origin, dir) {
    const o = num3(origin, [0, 0, 0]);
    const d = num3(dir, [0, 0, -1]);
    return JSON.parse(N('scene3d_raycast', this._el[ID], o[0], o[1], o[2], d[0], d[1], d[2]));
  }
  raycastScreen(x, y, isClientCoords = false) {
    let nx = +x, ny = +y;
    const rect = this._el.getBoundingClientRect ? this._el.getBoundingClientRect() : { left: 0, top: 0, width: this._el.width || 1, height: this._el.height || 1 };
    const w = Math.max(1, rect.width || this._el.width || 1);
    const h = Math.max(1, rect.height || this._el.height || 1);
    if (isClientCoords) {
      nx = (x - rect.left) / w;
      ny = (y - rect.top) / h;
    }
    return JSON.parse(N('scene3d_raycast_screen', this._el[ID], nx, ny, w, h));
  }
  remove() { N('scene3d_remove', this._el[ID]); }
}
function rgbaToB64(data) {
  if (typeof data === 'string') return data;
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  let s = '';
  for (let i = 0; i < bytes.length; i += 8192) {
    s += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192));
  }
  return btoa(s);
}
const RendrixScene = {
  /** Stage an RGBA texture (Uint8Array, ImageData.data, or base64 string) for material texture slots. */
  setTexture(id, data, width, height) {
    mut('scene3d_texture', +id, rgbaToB64(data), +width, +height);
  },
  /** Copy a 2D `<canvas>` directly into a 3D PBR texture slot in native memory. */
  setTextureFromCanvas(id, canvas) {
    const el = typeof canvas === 'string' ? document.getElementById(canvas) : canvas;
    if (!el || !(el instanceof Element) || el.localName !== 'canvas') throw new TypeError('RendrixScene.setTextureFromCanvas requires a <canvas>');
    mut('scene3d_texture_from_canvas', +id, el[ID]);
  },
  deleteTexture(id) {
    mut('scene3d_texture_remove', +id);
  },
  /** Load a Radiance `.hdr` (RGBE) or equirectangular HDRI panorama (bundled asset path, data: URL, or bytes) into a PMREM cubemap slot. */
  setHdri(id, srcOrBytes) {
    const payload = typeof srcOrBytes === 'string' ? srcOrBytes : rgbaToB64(srcOrBytes);
    mut('scene3d_set_hdri', +id, payload);
  },
  deleteHdri(id) {
    mut('scene3d_remove_hdri', +id);
  },
  /** Register a custom WGSL 3D fragment shader (`fn fs_custom(in: VSOut, front_facing: bool) -> vec4<f32>`). */
  registerShader(id, wgsl) {
    mut('scene3d_register_shader', +id, String(wgsl));
  },
  deleteShader(id) {
    mut('scene3d_remove_shader', +id);
  },
  createScene(target, desc = {}) {
    const el = resolveSceneHost(target);
    const full = normalizeDesc(desc);
    mut('scene3d_upsert', el[ID], JSON.stringify(full));
    return new RendrixSceneHandle(el, full);
  },
  getScene(target) {
    const el = typeof target === 'string' ? document.getElementById(target) : target;
    if (!el || !(el instanceof Element) || !SCENE_HOST_TAGS.includes(el.localName)) return null;
    const raw = N('scene3d_get', el[ID]);
    return raw === null ? null : JSON.parse(raw);
  },
  loadGltf(target, src, desc = {}) {
    const el = resolveSceneHost(target);
    const merged = N('scene3d_gltf', el[ID], String(src), JSON.stringify(desc || {}));
    return new RendrixSceneHandle(el, JSON.parse(merged));
  },
};
const Rendrix3D = {
  createBoxScene({ color = [0.3, 0.6, 1, 1], fovY = 40, camPos = [0, 0, 6], size = 2, angle = [25, 30, 0] } = {}) {
    return {
      camera: { fovY, near: 0.1, far: 100, position: camPos.slice(), lookAt: [0, 0, 0] },
      meshes: [{ geo: { kind: 'box', size }, material: { color: color.slice ? color.slice() : color }, transform: { pos: [0, 0, 0], rotEulerDeg: angle.slice(), scale: 1 } }],
      lights: [{ dir: [0.4, 0.8, 0.6] }],
      background: [0, 0, 0, 0],
    };
  },
  /** Smooth damped OrbitControls (drag to orbit, wheel to zoom, shift/right-drag to pan). */
  createOrbitController(scene, canvas, opts = {}) {
    const cam = scene.desc.camera || defaultSceneCamera();
    const target = num3(opts.target || cam.lookAt, [0, 0, 0]);
    const dx0 = cam.position[0] - target[0], dy0 = cam.position[1] - target[1], dz0 = cam.position[2] - target[2];
    const r0 = Math.max(0.1, Math.hypot(dx0, dy0, dz0));
    let yaw = opts.yaw !== undefined ? opts.yaw : Math.atan2(dx0, dz0);
    let pitch = opts.pitch !== undefined ? opts.pitch : Math.asin(Math.max(-0.99, Math.min(0.99, dy0 / r0)));
    let dist = opts.distance !== undefined ? opts.distance : r0;
    let tYaw = yaw, tPitch = pitch, tDist = dist;
    const tTarget = target.slice();
    const minDist = opts.minDistance ?? 1.2, maxDist = opts.maxDistance ?? 60;
    const minPitch = opts.minPitch ?? -1.45, maxPitch = opts.maxPitch ?? 1.45;
    const damping = opts.damping ?? 0.12;
    const rotateSpeed = opts.rotateSpeed ?? 0.007;
    const zoomSpeed = opts.zoomSpeed ?? 0.0015;
    const panSpeed = opts.panSpeed ?? 0.0025;
    let autoRotate = opts.autoRotateSpeed ?? 0;
    let dragMode = 0; // 1 = orbit, 2 = pan
    let lastX = 0, lastY = 0;

    const onDown = (e) => {
      dragMode = (e.button === 2 || e.shiftKey) ? 2 : 1;
      lastX = e.clientX || 0; lastY = e.clientY || 0;
    };
    const onUp = () => { dragMode = 0; };
    const onMove = (e) => {
      if (!dragMode) return;
      const mx = Number.isFinite(e.movementX) && (e.movementX !== 0 || e.movementY !== 0) ? e.movementX : ((e.clientX || 0) - lastX);
      const my = Number.isFinite(e.movementY) && (e.movementX !== 0 || e.movementY !== 0) ? e.movementY : ((e.clientY || 0) - lastY);
      lastX = e.clientX || 0; lastY = e.clientY || 0;
      if (dragMode === 1) {
        tYaw -= mx * rotateSpeed;
        tPitch = Math.max(minPitch, Math.min(maxPitch, tPitch + my * rotateSpeed));
      } else {
        const s = tDist * panSpeed;
        const rx = Math.cos(yaw), rz = -Math.sin(yaw);
        tTarget[0] -= rx * mx * s; tTarget[2] -= rz * mx * s;
        tTarget[1] += my * s;
      }
    };
    const onWheel = (e) => {
      tDist = Math.max(minDist, Math.min(maxDist, tDist * Math.exp((e.deltaY || 0) * zoomSpeed)));
    };
    canvas.addEventListener('pointerdown', onDown);
    addEventListener('pointerup', onUp);
    addEventListener('pointermove', onMove);
    canvas.addEventListener('wheel', onWheel);

    const apply = () => {
      const cp = Math.cos(pitch);
      scene.setCamera({
        position: [target[0] + Math.sin(yaw) * cp * dist, target[1] + Math.sin(pitch) * dist, target[2] + Math.cos(yaw) * cp * dist],
        lookAt: target.slice(),
      });
    };
    apply();
    return {
      get autoRotateSpeed() { return autoRotate; },
      set autoRotateSpeed(v) { autoRotate = +v || 0; },
      get isDragging() { return dragMode !== 0; },
      setTarget(t) { tTarget[0] = t[0]; tTarget[1] = t[1]; tTarget[2] = t[2]; },
      setAngles(newYaw, newPitch, newDist) {
        if (newYaw !== undefined) tYaw = newYaw;
        if (newPitch !== undefined) tPitch = Math.max(minPitch, Math.min(maxPitch, newPitch));
        if (newDist !== undefined) tDist = Math.max(minDist, Math.min(maxDist, newDist));
      },
      update(dt = 1 / 60) {
        if (!dragMode && autoRotate) tYaw += autoRotate * dt;
        const k = 1 - Math.pow(1 - damping, Math.min(dt * 60, 4));
        yaw += (tYaw - yaw) * k;
        pitch += (tPitch - pitch) * k;
        dist += (tDist - dist) * k;
        target[0] += (tTarget[0] - target[0]) * k;
        target[1] += (tTarget[1] - target[1]) * k;
        target[2] += (tTarget[2] - target[2]) * k;
        apply();
      },
      dispose() {
        canvas.removeEventListener('pointerdown', onDown);
        removeEventListener('pointerup', onUp);
        removeEventListener('pointermove', onMove);
        canvas.removeEventListener('wheel', onWheel);
      },
    };
  },
  /** Deterministic procedural PBR texture generator returning RGBA Uint8Arrays (albedo + normal + metallicRoughness). */
  createProceduralTexture(kind, opts = {}) {
    const size = Math.max(8, Math.min(1024, opts.size || 256));
    const albedo = new Uint8Array(size * size * 4);
    const height = new Float32Array(size * size);
    const mr = new Uint8Array(size * size * 4);
    const hash = (x, y) => {
      let n = (Math.imul(x, 374761393) + Math.imul(y, 668265263)) ^ 0x5bf03635;
      n = Math.imul(n ^ (n >>> 13), 1274126177);
      return ((n ^ (n >>> 16)) >>> 0) / 4294967295;
    };
    const cA = opts.colorA || [220, 224, 232];
    const cB = opts.colorB || [44, 52, 68];
    const cells = opts.cells || 8;
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        const i = (y * size + x) * 4;
        const u = x / size, v = y / size;
        let r = cA[0], g = cA[1], b = cA[2], h = 0.5, rough = 0.5, metal = 0.0;
        if (kind === 'checker') {
          const cx = Math.floor(u * cells), cy = Math.floor(v * cells);
          const pick = (cx + cy) % 2 === 0;
          [r, g, b] = pick ? cA : cB;
          h = pick ? 0.58 : 0.42;
          rough = pick ? 0.35 : 0.65;
        } else if (kind === 'tiles' || kind === 'grid') {
          const fx = (u * cells) % 1, fy = (v * cells) % 1;
          const border = opts.groutWidth ?? 0.045;
          const isGrout = fx < border || fy < border || fx > 1 - border || fy > 1 - border;
          const bevel = Math.min(Math.min(fx, 1 - fx), Math.min(fy, 1 - fy));
          const cx = Math.floor(u * cells), cy = Math.floor(v * cells);
          const jitter = (hash(cx, cy) - 0.5) * 14;
          const grain = (hash(x, y) - 0.5) * 8;
          if (isGrout) {
            [r, g, b] = cB;
            h = 0.12;
            rough = 0.92;
          } else {
            r = Math.max(0, Math.min(255, cA[0] + jitter + grain));
            g = Math.max(0, Math.min(255, cA[1] + jitter + grain));
            b = Math.max(0, Math.min(255, cA[2] + jitter + grain));
            h = 0.5 + 0.45 * Math.min(1, (bevel - border) / 0.08);
            rough = 0.32 + hash(cx + 11, cy + 7) * 0.18;
          }
        } else if (kind === 'brick') {
          const rows = cells, cols = Math.max(2, cells >> 1);
          const row = Math.floor(v * rows);
          const shift = (row % 2) * 0.5;
          const fx = (u * cols + shift) % 1, fy = (v * rows) % 1;
          const isMortar = fx < 0.05 || fy < 0.09;
          const n = (hash(Math.floor(u * cols + shift), row) - 0.5) * 26 + (hash(x, y) - 0.5) * 14;
          if (isMortar) {
            [r, g, b] = cB; h = 0.1; rough = 0.95;
          } else {
            r = Math.max(0, Math.min(255, cA[0] + n));
            g = Math.max(0, Math.min(255, cA[1] + n * 0.6));
            b = Math.max(0, Math.min(255, cA[2] + n * 0.4));
            h = 0.72 + (hash(x >> 1, y >> 1) - 0.5) * 0.16;
            rough = 0.78;
          }
        } else if (kind === 'brushedMetal') {
          const band = Math.sin(v * Math.PI * 36) * 0.5 + 0.5;
          const fine = hash(x >> 4, y >> 1) * 0.5 + hash(x >> 3, y) * 0.5;
          const v0 = 0.88 + (band * 0.4 + fine * 0.6) * 0.12;
          r = Math.min(255, cA[0] * v0); g = Math.min(255, cA[1] * v0); b = Math.min(255, cA[2] * v0);
          h = 0.46 + (band * 0.5 + fine * 0.5) * 0.08;
          rough = 0.16 + (1 - fine) * 0.12;
          metal = 1.0;
        } else {
          // Smooth value-noise / organic stone
          const gx = Math.floor(x / 4), gy = Math.floor(y / 4);
          const n = hash(gx, gy) * 0.6 + hash(x, y) * 0.4;
          r = cB[0] + (cA[0] - cB[0]) * n; g = cB[1] + (cA[1] - cB[1]) * n; b = cB[2] + (cA[2] - cB[2]) * n;
          h = n; rough = 0.5 + (1 - n) * 0.35;
        }
        albedo[i] = r; albedo[i + 1] = g; albedo[i + 2] = b; albedo[i + 3] = 255;
        height[y * size + x] = h;
        mr[i] = 255; mr[i + 1] = Math.round(rough * 255); mr[i + 2] = Math.round(metal * 255); mr[i + 3] = 255;
      }
    }
    // Sobel tangent-space normal map from height field.
    const normal = new Uint8Array(size * size * 4);
    const strength = opts.bumpStrength ?? 3.5;
    const hAt = (x, y) => height[((y + size) % size) * size + ((x + size) % size)];
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        const dx = (hAt(x + 1, y - 1) + 2 * hAt(x + 1, y) + hAt(x + 1, y + 1)) - (hAt(x - 1, y - 1) + 2 * hAt(x - 1, y) + hAt(x - 1, y + 1));
        const dy = (hAt(x - 1, y + 1) + 2 * hAt(x, y + 1) + hAt(x + 1, y + 1)) - (hAt(x - 1, y - 1) + 2 * hAt(x, y - 1) + hAt(x + 1, y - 1));
        let nx = -dx * strength, ny = -dy * strength, nz = 1.0;
        const inv = 1 / Math.hypot(nx, ny, nz);
        const i = (y * size + x) * 4;
        normal[i] = Math.round((nx * inv * 0.5 + 0.5) * 255);
        normal[i + 1] = Math.round((ny * inv * 0.5 + 0.5) * 255);
        normal[i + 2] = Math.round((nz * inv * 0.5 + 0.5) * 255);
        normal[i + 3] = 255;
      }
    }
    return { albedo, normal, metallicRoughness: mr, width: size, height: size };
  },
  /** Built-in GPU-instanced 3D particle system (single instanced draw call). */
  createParticleSystem(scene, opts = {}) {
    const maxCount = Math.max(1, Math.min(4096, opts.maxCount ?? 120));
    const origin = num3(opts.origin ?? opts.pos, [0, 0, 0]);
    const velocity = num3(opts.velocity, [0, 1.4, 0]);
    const gravity = num3(opts.gravity, [0, -0.6, 0]);
    const spread = Number.isFinite(+opts.spread) ? +opts.spread : 0.7;
    const rate = Number.isFinite(+opts.rate) ? +opts.rate : 24;
    const lifeMin = Number.isFinite(+opts.lifeMin) ? +opts.lifeMin : 1.0;
    const lifeMax = Number.isFinite(+opts.lifeMax) ? +opts.lifeMax : 2.4;
    const size = Number.isFinite(+opts.size) ? +opts.size : 0.055;
    const endScale = Number.isFinite(+opts.endScale) ? +opts.endScale : 0.0;
    const spin = Number.isFinite(+opts.spin) ? +opts.spin : 90;
    const spawnRadius = Number.isFinite(+opts.spawnRadius) ? +opts.spawnRadius : 0.35;
    const geo = opts.geo || { kind: 'icosphere', subdivisions: 0 };
    const mat = opts.material || {
      color: opts.color ?? [1.0, 0.85, 0.5, 1.0],
      emissive: opts.emissive ?? [1.0, 0.72, 0.35],
      emissiveIntensity: opts.emissiveIntensity ?? 3.2,
      rough: 0.25,
      metal: 0.0,
      castShadow: false,
      receiveShadow: false,
      unlit: opts.unlit ?? true,
    };
    let seed = (opts.seed ?? 1337) >>> 0;
    const rnd = () => {
      seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
      return seed / 4294967296;
    };
    const meshIndex = scene.addMesh({
      name: opts.name || 'particles',
      geo,
      material: mat,
      transform: { pos: [0, 0, 0], scale: 1 },
      instances: [{ pos: [0, -9999, 0], scale: 0.0001 }],
    });
    const particles = [];
    let emitAcc = 0;
    const spawnOne = () => {
      if (particles.length >= maxCount) return;
      const a = rnd() * Math.PI * 2;
      const r = Math.sqrt(rnd()) * spawnRadius;
      const life = lifeMin + rnd() * Math.max(0.01, lifeMax - lifeMin);
      particles.push({
        x: origin[0] + Math.cos(a) * r,
        y: origin[1] + (rnd() - 0.5) * spawnRadius * 0.3,
        z: origin[2] + Math.sin(a) * r,
        vx: velocity[0] + (rnd() - 0.5) * 2 * spread,
        vy: velocity[1] + (rnd() - 0.5) * spread,
        vz: velocity[2] + (rnd() - 0.5) * 2 * spread,
        age: 0,
        life,
        rot: rnd() * 360,
        s: size * (0.65 + rnd() * 0.7),
      });
    };
    const pushInstances = () => {
      if (particles.length === 0) {
        scene.setInstances(meshIndex, [{ pos: [0, -9999, 0], scale: 0.0001 }]);
        return;
      }
      const list = new Array(particles.length);
      for (let i = 0; i < particles.length; i++) {
        const p = particles[i];
        const t = Math.min(1, p.age / p.life);
        const fade = t < 0.15 ? (t / 0.15) : (1 - (t - 0.15) / 0.85);
        const sc = Math.max(0.0005, p.s * (endScale + (1 - endScale) * fade));
        list[i] = { pos: [p.x, p.y, p.z], rotEulerDeg: [p.rot, p.rot * 0.7, 0], scale: sc };
      }
      scene.setInstances(meshIndex, list);
    };
    // Optional prewarm so first rendered frame already looks alive.
    const prewarm = Number.isFinite(+opts.prewarm) ? +opts.prewarm : 0;
    const step = (dt) => {
      const clamped = Math.max(0, Math.min(0.1, +dt || 0));
      emitAcc += clamped * rate;
      while (emitAcc >= 1) {
        spawnOne();
        emitAcc -= 1;
      }
      for (let i = particles.length - 1; i >= 0; i--) {
        const p = particles[i];
        p.age += clamped;
        if (p.age >= p.life) {
          particles.splice(i, 1);
          continue;
        }
        p.vx += gravity[0] * clamped;
        p.vy += gravity[1] * clamped;
        p.vz += gravity[2] * clamped;
        p.x += p.vx * clamped;
        p.y += p.vy * clamped;
        p.z += p.vz * clamped;
        p.rot += spin * clamped;
      }
      pushInstances();
    };
    if (prewarm > 0) {
      const steps = Math.min(120, Math.ceil(prewarm / 0.05));
      for (let i = 0; i < steps; i++) step(prewarm / steps);
    }
    return {
      meshIndex,
      get count() { return particles.length; },
      setOrigin(pos) { origin[0] = pos[0]; origin[1] = pos[1]; origin[2] = pos[2]; },
      burst(n = 16) {
        for (let i = 0; i < n; i++) spawnOne();
        pushInstances();
      },
      update(dt = 1 / 60) { step(dt); },
      clear() { particles.length = 0; pushInstances(); },
      dispose() { particles.length = 0; scene.setMeshVisible(meshIndex, false); },
    };
  },
};
class WebGLLikeContext {
  constructor(el) {
    Object.defineProperty(this, '_cid', { value: el[ID] });
    this._clear = [0, 0, 0, 0];
    this._color = [1, 1, 1, 1];
    this._frames = [];
    this._camera = defaultSceneCamera();
    this._buffer = null;
    this._depthTest = false;
    this._viewport = null;
    N('canvas_ensure', this._cid);
    // Empty + transparent: the flush skips rendering, so a bare getContext probe can
    // never wipe 2D content — the scene entry only engages the lifecycle.
    mut('scene3d_upsert', this._cid, JSON.stringify({ camera: this._camera, meshes: [], lights: [{ dir: [0.4, 0.8, 0.6] }], background: this._clear }));
  }
  get canvas() { return wrap(this._cid); }
  get drawingBufferWidth() { const c = this.canvas; return c ? c.width : 0; }
  get drawingBufferHeight() { const c = this.canvas; return c ? c.height : 0; }
  _push() { mut('scene3d_upsert', this._cid, JSON.stringify({ camera: this._camera, meshes: this._frames, lights: [{ dir: [0.4, 0.8, 0.6] }], background: this._clear })); }
  clearColor(r, g, b, a) { this._clear = [+r || 0, +g || 0, +b || 0, a === undefined ? 1 : +a]; }
  clear(mask) {
    mask = +mask || 0;
    const known = WebGLLikeContext.COLOR_BUFFER_BIT | WebGLLikeContext.DEPTH_BUFFER_BIT;
    if (mask & ~known) console.warn(`[webgl] clear: unsupported mask bits 0x${(mask & ~known).toString(16)} ignored`);
    if (mask & WebGLLikeContext.COLOR_BUFFER_BIT) { this._frames = []; this._push(); }
  }
  enable(cap) {
    if (cap === WebGLLikeContext.DEPTH_TEST) this._depthTest = true;
    else console.warn(`[webgl] enable: capability ${cap} is not supported (ignored)`);
  }
  disable(cap) {
    if (cap === WebGLLikeContext.DEPTH_TEST) this._depthTest = false;
    else console.warn(`[webgl] disable: capability ${cap} is not supported (ignored)`);
  }
  viewport(x, y, w, h) { this._viewport = [+x || 0, +y || 0, +w || 0, +h || 0]; }
  createBuffer() { return { _buf: null }; }
  bindBuffer(target, buf) {
    if (target !== WebGLLikeContext.ARRAY_BUFFER) { console.warn(`[webgl] bindBuffer: target ${target} is not supported (ignored)`); return; }
    this._bound = buf || null;
  }
  bufferData(target, data, usage) {
    if (target !== WebGLLikeContext.ARRAY_BUFFER) { console.warn(`[webgl] bufferData: target ${target} is not supported (ignored)`); return; }
    let arr = null;
    if (ArrayBuffer.isView(data)) arr = Float32Array.from(data, Number);
    else if (data instanceof ArrayBuffer) arr = new Float32Array(data);
    else if (Array.isArray(data)) arr = new Float32Array(data.map(Number));
    else { console.warn('[webgl] bufferData: data must be an ArrayBufferView, ArrayBuffer or array (ignored)'); return; }
    this._buffer = arr;
  }
  createShader() { return { _shader: true }; }
  shaderSource() {} compileShader() {}
  getShaderParameter() { return true; }
  createProgram() { return { _prog: true }; }
  attachShader() {} linkProgram() {} useProgram() {}
  getProgramParameter() { return true; }
  getAttribLocation() { return { _attrib: 0 }; }
  getUniformLocation() { return { _uniform: 0 }; }
  vertexAttribPointer() {} enableVertexAttribArray() {} disableVertexAttribArray() {}
  vertexAttrib1f() {} vertexAttrib2f() {} vertexAttrib3f() {} vertexAttrib4f() {}
  uniform1f() {} uniform1i() {} uniform2f() {} uniform3f() {}
  uniform4f(loc, r, g, b, a) { this._color = [+r || 0, +g || 0, +b || 0, a === undefined ? 1 : +a]; }
  uniform4fv(loc, v) { const a = Array.from(v || []); this.uniform4f(loc, a[0], a[1], a[2], a[3]); }
  drawArrays(mode, first, count) {
    if (mode !== WebGLLikeContext.TRIANGLES) { console.warn(`[webgl] drawArrays: mode ${mode} is not supported (only TRIANGLES)`); return; }
    first = Math.max(0, Math.floor(+first) || 0); count = Math.max(0, Math.floor(+count) || 0);
    const src = this._buffer;
    if (!src || (first + count) * 3 > src.length || count % 3 !== 0) { console.warn('[webgl] drawArrays: no buffer data for the requested range (call bufferData first)'); return; }
    this._frames.push({
      geo: { kind: 'tris', verts: Array.from(src.slice(first * 3, (first + count) * 3)) },
      material: { color: this._color.slice() },
      transform: { pos: [0, 0, 0], rotEulerDeg: [0, 0, 0], scale: 1 },
    });
    this._push();
  }
  drawElements() { console.warn('[webgl] drawElements is not supported in Rendrix (use drawArrays)'); }
  getParameter(p) {
    const C = WebGLLikeContext;
    if (p === C.VERSION) return 'WebGL 1.0 (Rendrix software rasterizer)';
    if (p === C.RENDERER) return 'Rendrix';
    if (p === C.VENDOR) return 'Rendrix';
    if (p === C.COLOR_CLEAR_VALUE) return this._clear.slice();
    if (p === C.VIEWPORT) return this._viewport || [0, 0, this.drawingBufferWidth, this.drawingBufferHeight];
    if (p === C.DEPTH_TEST) return this._depthTest;
    console.warn(`[webgl] getParameter: parameter ${p} is not supported (null)`);
    return null;
  }
  getError() { return WebGLLikeContext.NO_ERROR; }
  isContextLost() { return false; }
  getContextAttributes() { return { alpha: true, depth: false, stencil: false, antialias: false, premultipliedAlpha: true, preserveDrawingBuffer: false }; }
  getExtension() { return null; }
  getSupportedExtensions() { return []; }
  flush() {} finish() {}
}
WebGLLikeContext.DEPTH_TEST = 0x0B71; WebGLLikeContext.COLOR_BUFFER_BIT = 0x4000; WebGLLikeContext.DEPTH_BUFFER_BIT = 0x0100;
WebGLLikeContext.TRIANGLES = 0x0004; WebGLLikeContext.ARRAY_BUFFER = 0x8892; WebGLLikeContext.ELEMENT_ARRAY_BUFFER = 0x8893;
WebGLLikeContext.STATIC_DRAW = 0x88E4; WebGLLikeContext.DYNAMIC_DRAW = 0x88E8; WebGLLikeContext.STREAM_DRAW = 0x88E0;
WebGLLikeContext.FLOAT = 0x1406; WebGLLikeContext.VERTEX_SHADER = 0x8B31; WebGLLikeContext.FRAGMENT_SHADER = 0x8B30;
WebGLLikeContext.COMPILE_STATUS = 0x8B81; WebGLLikeContext.LINK_STATUS = 0x8B82;
WebGLLikeContext.NO_ERROR = 0; WebGLLikeContext.VERSION = 0x1F02; WebGLLikeContext.VENDOR = 0x1F00; WebGLLikeContext.RENDERER = 0x1F01;
WebGLLikeContext.VIEWPORT = 0x0BA2; WebGLLikeContext.COLOR_CLEAR_VALUE = 0x0C22;
for (const name of ['createTexture', 'bindTexture', 'texImage2D', 'texSubImage2D', 'texParameteri', 'generateMipmap',
    'createFramebuffer', 'bindFramebuffer', 'framebufferTexture2D', 'checkFramebufferStatus',
    'createRenderbuffer', 'bindRenderbuffer', 'renderbufferStorage',
    'blendFunc', 'depthFunc', 'depthMask', 'clearDepth', 'cullFace', 'frontFace', 'scissor', 'polygonOffset']) {
  WebGLLikeContext.prototype[name] = function () { console.warn(`[webgl] ${name} is not supported in Rendrix (ignored)`); return null; };
}
// Browser-faithful access: constants work on the context object too (`gl.TRIANGLES`).
for (const k of Object.getOwnPropertyNames(WebGLLikeContext)) {
  if (typeof WebGLLikeContext[k] === 'number') WebGLLikeContext.prototype[k] = WebGLLikeContext[k];
}
class WebGL2RenderingContext extends WebGLLikeContext {}
// Alias kept for feature-detection code that names the 1.0 type.
class WebGLRenderingContext extends WebGLLikeContext {}
class RendrixSceneElement extends HTMLElement {
  getContext(kind) {
    kind = String(kind === undefined ? '' : kind);
    if (kind === 'webgl' || kind === 'experimental-webgl' || kind === 'webgl2') {
      if (!this._ctx3d) this._ctx3d = new WebGLLikeContext(this);
      return this._ctx3d;
    }
    return null;
  }
  get width() { return parseInt(this.getAttribute('width') || '300', 10); } set width(v) { this.setAttribute('width', String(v)); }
  get height() { return parseInt(this.getAttribute('height') || '150', 10); } set height(v) { this.setAttribute('height', String(v)); }
}

const SPECIAL = { input: HTMLInputElement, textarea: HTMLTextAreaElement, select: HTMLSelectElement, option: HTMLOptionElement, button: HTMLButtonElement, form: HTMLFormElement,
  a: HTMLAnchorElement, label: HTMLLabelElement, img: HTMLImageElement, canvas: HTMLCanvasElement, 'rendrix-scene': RendrixSceneElement, style: HTMLStyleElement, link: HTMLLinkElement, script: HTMLScriptElement };
function elementClass(tag) { return SPECIAL[tag] || tagClasses.get(tag) || HTMLElement; }

// ----- Document -------------------------------------------------------------------------------

let readyState = 'loading';
class Document extends Node {
  get documentElement() { return wrap(N('document_element')); }
  get head() { return wrap(N('head')); }
  get body() { return wrap(N('body')); }
  set body(v) { const old = this.body; if (old) old.replaceWith(v); }
  get title() { const t = this.querySelector('title'); return t ? t.textContent.trim() : ''; }
  set title(v) { let t = this.querySelector('title'); if (!t) { t = this.createElement('title'); this.head.appendChild(t); } t.textContent = String(v); N('window_title', String(v)); }
  get readyState() { return readyState; }
  get timeline() { return documentTimeline; }
  getAnimations() { return [...allAnimations]; }
  get URL() { return location.href; }
  get documentURI() { return location.href; }
  get location() { return location; }
  get defaultView() { return global; }
  get characterSet() { return 'UTF-8'; }
  get contentType() { return 'text/html'; }
  get compatMode() { return 'CSS1Compat'; }
  get visibilityState() { return 'visible'; }
  get hidden() { return false; }
  get activeElement() { const f = N('focused'); return f === null ? this.body : wrap(f); }
  get fonts() { return { ready: Promise.resolve(), load: () => Promise.resolve([]), check: () => true, add() {}, delete() {} }; }
  get styleSheets() { return []; }
  get adoptedStyleSheets() { return []; }
  set adoptedStyleSheets(v) { for (const s of v || []) if (s && s._cssText) N('add_stylesheet', s._cssText); }
  get cookie() { return N('cookie_get'); }
  set cookie(v) { N('cookie_set', String(v)); }
  hasFocus() { return true; }
  get designMode() { return designModeValue; }
  set designMode(v) { designModeValue = String(v).toLowerCase() === 'on' ? 'on' : 'off'; }
  createElement(tag) {
    const el = wrap(N('create_element', String(tag)));
    try { upgradeCustom(el); } catch (_) {}
    return el;
  }
  createElementNS(ns, tag) { const el = wrap(N('create_element', String(tag))); try { upgradeCustom(el); } catch (_) {} return el; }
  createTextNode(t) { return wrap(N('create_text', String(t))); }
  createComment(t) { return wrap(N('create_comment', String(t))); }
  createDocumentFragment() { return wrap(N('create_fragment')); }
  createEvent(type) { return /mouse/i.test(type) ? new MouseEvent('') : /key/i.test(type) ? new KeyboardEvent('') : new Event(''); }
  createRange() { return new Range(); }
  importNode(n, deep) { return n.cloneNode(deep); }
  adoptNode(n) { return n; }
  getSelection() { return docSelection; }
  elementFromPoint(x, y) { return wrap(N('hit_test', +x, +y)); }
  elementsFromPoint(x, y) { const out = []; for (let e = this.elementFromPoint(x, y); e; e = e.parentElement) out.push(e); return out; }
  getElementsByTagName(t) { return HTMLCollection.from(wrapAll(N('by_tag', this[ID], String(t)))); }
  getElementsByClassName(c) { return HTMLCollection.from(wrapAll(N('by_class', this[ID], String(c)))); }
  execCommand(cmd, _ui, value) {
    cmd = String(cmd || '').toLowerCase();
    if (cmd === 'inserttext' && value !== undefined) {
      const ae = this.activeElement;
      try {
        if (ae && ae.isContentEditable) {
          // Append into the first text child or textContent (minimal editing).
          const fc = ae.firstChild;
          if (fc && fc.nodeType === 3) fc.data = (fc.data || '') + String(value);
          else ae.textContent = (ae.textContent || '') + String(value);
          return true;
        }
      } catch (_) {}
      return false;
    }
    if (cmd === 'delete' || cmd === 'forwarddelete') {
      try { docSelection.deleteFromDocument(); return true; } catch (_) { return false; }
    }
    if (cmd === 'selectall') {
      try { docSelection.selectAllChildren(this.activeElement || this.body); return true; } catch (_) { return false; }
    }
    return false;
  }
  _eventParent() { return windowTarget; }
  // View transitions: the engine holds the old frame while `update` runs, then crossfades it
  // out and moves elements with a `view-transition-name` from their old boxes to their new ones.
  startViewTransition(arg) {
    const update = typeof arg === 'function' ? arg : (arg && typeof arg.update === 'function' ? arg.update : null);
    const types = new Set((arg && typeof arg === 'object' && arg.types) || []);
    if (this._vt) this._vt.skipTransition();
    const id = N('vt_capture');
    let skipped = false, done = false;
    let resolveDone, rejectDone, resolveReady, rejectReady, resolveFinished;
    const updateCallbackDone = new Promise((r, j) => { resolveDone = r; rejectDone = j; });
    const ready = new Promise((r, j) => { resolveReady = r; rejectReady = j; });
    const finished = new Promise(r => { resolveFinished = r; });
    ready.catch(() => {});
    updateCallbackDone.catch(() => {});
    const finish = () => { if (done) return; done = true; N('vt_end', id); if (this._vt === vt) this._vt = null; resolveFinished(); };
    const vt = {
      updateCallbackDone, ready, finished, types,
      skipTransition() { if (skipped) return; skipped = true; rejectReady(new DOMException('Transition was skipped', 'AbortError')); finish(); },
    };
    this._vt = vt;
    Promise.resolve().then(() => update && update()).then(() => {
      resolveDone();
      if (skipped) return;
      const dur = N('vt_start', id);
      resolveReady();
      setTimeout(finish, dur * 1000 + 16);
    }, e => { rejectDone(e); rejectReady(e); finish(); });
    return vt;
  }
  get activeViewTransition() { return this._vt || null; }
  get nodeType() { return 9; }
  getElementById(id) { return wrap(N('by_id', String(id))); }
}
parentNodeMixin(Document.prototype);

const document = wrap(N('document_root'));

// ----- media elements (`<audio>`, `<video>`) -------------------------------------------------
// State, decoding and playback live in Rust (see `rendrix-js`'s media module); this class is the
// web platform's surface over it: the same properties, the same events, the same rejections.
// N('media_state', id) returns
// [currentTime, duration, readyState, paused, ended, volume, muted, loop, errorCode, networkState,
//  videoWidth, videoHeight].

const MEDIA_ERR_ABORTED = 1, MEDIA_ERR_NETWORK = 2, MEDIA_ERR_DECODE = 3, MEDIA_ERR_SRC_NOT_SUPPORTED = 4;
const HAVE_NOTHING = 0, HAVE_METADATA = 1, HAVE_CURRENT_DATA = 2, HAVE_FUTURE_DATA = 3, HAVE_ENOUGH_DATA = 4;
const NETWORK_EMPTY = 0, NETWORK_IDLE = 1, NETWORK_LOADING = 2, NETWORK_NO_SOURCE = 3;
// Containers/codecs the decoder crate is compiled with (MP3, AAC-in-MP4, FLAC, Ogg Vorbis, WAV).
const CAN_PLAY_TYPES = { 'audio/wav': 'probably', 'audio/wave': 'probably', 'audio/x-wav': 'probably', 'audio/mpeg': 'probably', 'audio/mp3': 'probably', 'audio/flac': 'probably', 'audio/x-flac': 'probably', 'audio/ogg': 'maybe', 'audio/vorbis': 'maybe', 'audio/mp4': 'maybe', 'audio/aac': 'maybe', 'audio/x-m4a': 'maybe' };

const idOfMedia = el => el[ID];
function mediaState(el) { return N('media_state', idOfMedia(el)); }

function mediaException(err) {
  const m = /^(\w*Error): ?([\s\S]*)$/.exec((err && err.message) || '');
  return m ? new DOMException(m[2], m[1]) : err;
}

class TimeRanges {
  constructor(ranges) { this._r = ranges || []; }
  get length() { return this._r.length; }
  start(i) { const r = this._r[i]; if (!r) throw new DOMException('The index is out of range.', 'IndexSizeError'); return r[0]; }
  end(i) { const r = this._r[i]; if (!r) throw new DOMException('The index is out of range.', 'IndexSizeError'); return r[1]; }
}

class MediaError {
  constructor(code, message) { this.code = code; this.message = message; }
}
MediaError.MEDIA_ERR_ABORTED = MEDIA_ERR_ABORTED;
MediaError.MEDIA_ERR_NETWORK = MEDIA_ERR_NETWORK;
MediaError.MEDIA_ERR_DECODE = MEDIA_ERR_DECODE;
MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED = MEDIA_ERR_SRC_NOT_SUPPORTED;

class HTMLMediaElement extends HTMLElement {
  get src() { const s = this.getAttribute('src'); if (s === null) return ''; try { return new URL(s, location.href).href; } catch (_) { return s; } }
  set src(v) { this.setAttribute('src', String(v)); }
  get currentSrc() { return this.src; }
  get currentTime() { return mediaState(this)[0]; }
  set currentTime(v) {
    const t = Number(v);
    if (!Number.isFinite(t)) throw new TypeError("Failed to set the 'currentTime' property: the provided double value is non-finite.");
    N('media_seek', this[ID], t < 0 ? 0 : t);
  }
  get duration() { return mediaState(this)[1]; }
  get readyState() { return mediaState(this)[2]; }
  get paused() { return mediaState(this)[3] === 1; }
  get ended() { return mediaState(this)[4] === 1; }
  get volume() { return mediaState(this)[5]; }
  set volume(v) {
    const n = Number(v);
    if (!Number.isFinite(n) || n < 0 || n > 1) throw new DOMException("Failed to set the 'volume' property: the volume provided is outside the range [0, 1].", 'IndexSizeError');
    N('media_set', this[ID], 'volume', n);
  }
  get muted() { return mediaState(this)[6] === 1; }
  set muted(v) { N('media_set', this[ID], 'muted', v ? 1 : 0); }
  get defaultMuted() { return this.hasAttribute('muted'); }
  set defaultMuted(v) { this.toggleAttribute('muted', !!v); }
  get loop() { return mediaState(this)[7] === 1; }
  set loop(v) { N('media_set', this[ID], 'loop', v ? 1 : 0); }
  get networkState() { return mediaState(this)[9]; }
  get error() {
    const s = mediaState(this);
    if (!s[8]) return null;
    return new MediaError(s[8], N('media_error_message', this[ID]) || '');
  }
  get videoWidth() { return mediaState(this)[10]; }
  get videoHeight() { return mediaState(this)[11]; }
  get preload() { return this.getAttribute('preload') || 'auto'; }
  set preload(v) { this.setAttribute('preload', String(v)); }
  get autoplay() { return this.hasAttribute('autoplay'); }
  set autoplay(v) { this.toggleAttribute('autoplay', !!v); }
  get controls() { return this.hasAttribute('controls'); }
  set controls(v) { this.toggleAttribute('controls', !!v); }
  get seeking() { return false; }
  getBuffered() { return new TimeRanges([]); }
  getSeekable() { const d = this.duration; return new TimeRanges(Number.isFinite(d) && d > 0 ? [[0, d]] : []); }
  getPlayed() { return new TimeRanges([]); }
  // A native app has no user-gesture rule, so play() never rejects with NotAllowedError. A
  // resource that cannot play rejects with NotSupportedError, as the spec says.
  play() {
    if (!this.getAttribute('src')) return Promise.reject(new DOMException("Failed to execute 'play' on 'HTMLMediaElement': the element has no supported sources.", 'NotSupportedError'));
    try { N('media_play', this[ID]); return Promise.resolve(); }
    catch (e) { return Promise.reject(mediaException(e)); }
  }
  pause() { try { N('media_pause', this[ID]); } catch (_) { /* pause never throws */ } }
  load() { N('media_load', this[ID], this.getAttribute('src') || ''); }
  canPlayType(type) {
    if (typeof type !== 'string' || !type) return '';
    return CAN_PLAY_TYPES[type.split(';')[0].trim().toLowerCase()] || '';
  }
  fastSeek(t) { this.currentTime = t; }
  addTextTrack() { throw new DOMException('Text tracks are not supported', 'NotSupportedError'); }
}
HTMLMediaElement.HAVE_NOTHING = HAVE_NOTHING; HTMLMediaElement.HAVE_METADATA = HAVE_METADATA;
HTMLMediaElement.HAVE_CURRENT_DATA = HAVE_CURRENT_DATA; HTMLMediaElement.HAVE_FUTURE_DATA = HAVE_FUTURE_DATA;
HTMLMediaElement.HAVE_ENOUGH_DATA = HAVE_ENOUGH_DATA;
HTMLMediaElement.NETWORK_EMPTY = NETWORK_EMPTY; HTMLMediaElement.NETWORK_IDLE = NETWORK_IDLE;
HTMLMediaElement.NETWORK_LOADING = NETWORK_LOADING; HTMLMediaElement.NETWORK_NO_SOURCE = NETWORK_NO_SOURCE;

class HTMLAudioElement extends HTMLMediaElement {}
class HTMLVideoElement extends HTMLMediaElement {
  get poster() { return this.getAttribute('poster') || ''; }
  set poster(v) { this.setAttribute('poster', String(v)); }
  get width() { return this.hasAttribute('width') ? parseFloat(this.getAttribute('width')) : this.offsetWidth; }
  set width(v) { this.setAttribute('width', String(v)); }
  get height() { return this.hasAttribute('height') ? parseFloat(this.getAttribute('height')) : this.offsetHeight; }
  set height(v) { this.setAttribute('height', String(v)); }
}

global.HTMLMediaElement = HTMLMediaElement;
global.HTMLAudioElement = HTMLAudioElement;
global.HTMLVideoElement = HTMLVideoElement;
global.MediaError = MediaError;
global.TimeRanges = TimeRanges;
SPECIAL.audio = HTMLAudioElement;
SPECIAL.video = HTMLVideoElement;
tagClasses.set('audio', HTMLAudioElement);
tagClasses.set('video', HTMLVideoElement);

// ----- Web Animations API (Element.animate / Animation / KeyframeEffect) ---------------------

const documentTimeline = { get currentTime() { return N('now'); } };
const elementAnimations = new WeakMap(); // Element -> Set<Animation>
const allAnimations = new Set();         // active (running/paused/filling) animations
const runningAnimations = new Set();     // animations needing rAF ticks
let animRafId = 0;

function scheduleAnimTick() {
  if (animRafId || runningAnimations.size === 0) return;
  animRafId = requestAnimationFrame(ts => {
    animRafId = 0;
    for (const anim of [...runningAnimations]) {
      anim._tick(ts);
    }
    if (runningAnimations.size > 0) scheduleAnimTick();
  });
}

function cubicBezier(x1, y1, x2, y2) {
  const cx = 3 * x1, bx = 3 * (x2 - x1) - cx, ax = 1 - cx - bx;
  const cy = 3 * y1, by = 3 * (y2 - y1) - cy, ay = 1 - cy - by;
  const sampleX = t => ((ax * t + bx) * t + cx) * t;
  const sampleY = t => ((ay * t + by) * t + cy) * t;
  const derivX = t => (3 * ax * t + 2 * bx) * t + cx;
  return x => {
    if (x <= 0) return 0;
    if (x >= 1) return 1;
    let t = x;
    for (let i = 0; i < 6; i++) {
      const err = sampleX(t) - x;
      if (Math.abs(err) < 1e-6) return sampleY(t);
      const d = derivX(t);
      if (Math.abs(d) < 1e-6) break;
      t -= err / d;
    }
    let lo = 0, hi = 1;
    t = x;
    for (let i = 0; i < 12; i++) {
      const cur = sampleX(t);
      if (Math.abs(cur - x) < 1e-6) break;
      if (cur < x) lo = t; else hi = t;
      t = (lo + hi) * 0.5;
    }
    return sampleY(t);
  };
}

const NAMED_EASINGS = {
  linear: t => t,
  ease: cubicBezier(0.25, 0.1, 0.25, 1.0),
  'ease-in': cubicBezier(0.42, 0.0, 1.0, 1.0),
  'ease-out': cubicBezier(0.0, 0.0, 0.58, 1.0),
  'ease-in-out': cubicBezier(0.42, 0.0, 0.58, 1.0),
  'step-start': t => (t > 0 ? 1 : 0),
  'step-end': t => (t >= 1 ? 1 : 0),
};

function parseEasing(str) {
  const s = String(str || 'linear').trim().toLowerCase();
  if (NAMED_EASINGS[s]) return NAMED_EASINGS[s];
  let m = /^cubic-bezier\(\s*([^,]+),\s*([^,]+),\s*([^,]+),\s*([^)]+)\)$/.exec(s);
  if (m) return cubicBezier(+m[1], +m[2], +m[3], +m[4]);
  m = /^steps\(\s*(\d+)(?:\s*,\s*([a-z-]+))?\s*\)$/.exec(s);
  if (m) {
    const n = Math.max(1, parseInt(m[1], 10));
    const mode = m[2] || 'end';
    const jumpStart = mode === 'start' || mode === 'jump-start' || mode === 'jump-both';
    const denom = mode === 'jump-none' ? Math.max(1, n - 1) : mode === 'jump-both' ? n + 1 : n;
    return t => {
      if (t >= 1) return 1;
      if (t <= 0) return jumpStart ? 1 / denom : 0;
      const step = Math.floor(t * n) + (jumpStart ? 1 : 0);
      return Math.min(1, Math.max(0, step / denom));
    };
  }
  return NAMED_EASINGS.linear;
}

const ANIM_NAMED_COLORS = {
  transparent: [0, 0, 0, 0], black: [0, 0, 0, 1], white: [255, 255, 255, 1],
  red: [255, 0, 0, 1], green: [0, 128, 0, 1], blue: [0, 0, 255, 1],
  yellow: [255, 255, 0, 1], cyan: [0, 255, 255, 1], magenta: [255, 0, 255, 1],
  gray: [128, 128, 128, 1], grey: [128, 128, 128, 1], orange: [255, 165, 0, 1],
};

function parseAnimColor(raw) {
  const s = String(raw).trim().toLowerCase();
  if (ANIM_NAMED_COLORS[s]) return ANIM_NAMED_COLORS[s];
  if (s[0] === '#') {
    const h = s.slice(1);
    if (h.length === 3 || h.length === 4) {
      return [parseInt(h[0] + h[0], 16), parseInt(h[1] + h[1], 16), parseInt(h[2] + h[2], 16), h.length === 4 ? parseInt(h[3] + h[3], 16) / 255 : 1];
    }
    if (h.length === 6 || h.length === 8) {
      return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16), h.length === 8 ? parseInt(h.slice(6, 8), 16) / 255 : 1];
    }
  }
  const m = /^rgba?\(\s*([0-9.]+%?)\s*[,\s]\s*([0-9.]+%?)\s*[,\s]\s*([0-9.]+%?)(?:\s*[,/]\s*([0-9.]+%?))?\s*\)$/.exec(s);
  if (m) {
    const ch = v => v.endsWith('%') ? parseFloat(v) * 2.55 : parseFloat(v);
    const al = v => v === undefined ? 1 : v.endsWith('%') ? parseFloat(v) / 100 : parseFloat(v);
    return [ch(m[1]), ch(m[2]), ch(m[3]), al(m[4])];
  }
  return null;
}

const DIM_RE = /^(-?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)([a-z%]*)$/i;
function parseDim(raw) {
  const m = DIM_RE.exec(String(raw).trim());
  return m ? [parseFloat(m[1]), m[2].toLowerCase()] : null;
}

function parseFnList(raw) {
  const s = String(raw).trim();
  if (!s || s === 'none') return [];
  const out = [];
  const re = /([a-zA-Z0-9_-]+)\(([^)]*)\)/g;
  let m;
  while ((m = re.exec(s)) !== null) {
    const name = m[1].toLowerCase();
    const args = m[2].split(/[\s,]+/).filter(Boolean).map(parseDim);
    if (args.some(a => !a)) return null;
    out.push({ name, args });
  }
  return out.length ? out : null;
}

function identityFn(fn, isFilter) {
  const n = fn.name;
  if (isFilter) {
    if (n === 'brightness' || n === 'contrast' || n === 'saturate' || n === 'opacity') return { name: n, args: [[1, fn.args[0][1]]] };
    return { name: n, args: fn.args.map(([, u]) => [0, u]) };
  }
  if (n.startsWith('scale')) return { name: n, args: fn.args.map(([, u]) => [1, u]) };
  return { name: n, args: fn.args.map(([, u]) => [0, u]) };
}

function lerpFnList(aStr, bStr, t, isFilter) {
  let fa = parseFnList(aStr), fb = parseFnList(bStr);
  if (!fa || !fb) return null;
  if (fa.length === 0 && fb.length === 0) return 'none';
  if (fa.length === 0) fa = fb.map(f => identityFn(f, isFilter));
  else if (fb.length === 0) fb = fa.map(f => identityFn(f, isFilter));
  if (fa.length !== fb.length) return null;
  const parts = [];
  for (let i = 0; i < fa.length; i++) {
    if (fa[i].name !== fb[i].name || fa[i].args.length !== fb[i].args.length) return null;
    const args = [];
    for (let j = 0; j < fa[i].args.length; j++) {
      const [av, au] = fa[i].args[j], [bv, bu] = fb[i].args[j];
      const u = au || bu;
      if (au && bu && au !== bu) return null;
      const v = av + (bv - av) * t;
      args.push((Math.abs(v) < 1e-6 ? 0 : +v.toFixed(4)) + u);
    }
    parts.push(`${fa[i].name}(${args.join(', ')})`);
  }
  return parts.join(' ');
}

function interpolateValue(prop, a, b, t) {
  if (a === b) return b;
  const p = prop.toLowerCase();
  if (p === 'transform') {
    const r = lerpFnList(a, b, t, false);
    if (r !== null) return r;
  } else if (p === 'filter' || p === 'backdrop-filter') {
    const r = lerpFnList(a, b, t, true);
    if (r !== null) return r;
  }
  const da = parseDim(a), db = parseDim(b);
  if (da && db && (da[1] === db[1] || da[0] === 0 || db[0] === 0)) {
    const u = da[1] || db[1];
    const v = da[0] + (db[0] - da[0]) * t;
    return (Math.abs(v) < 1e-6 ? 0 : +v.toFixed(4)) + u;
  }
  const ca = parseAnimColor(a), cb = parseAnimColor(b);
  if (ca && cb) {
    const r = Math.round(ca[0] + (cb[0] - ca[0]) * t);
    const g = Math.round(ca[1] + (cb[1] - ca[1]) * t);
    const bl = Math.round(ca[2] + (cb[2] - ca[2]) * t);
    const al = +(ca[3] + (cb[3] - ca[3]) * t).toFixed(4);
    return al >= 1 ? `rgb(${r}, ${g}, ${bl})` : `rgba(${r}, ${g}, ${bl}, ${al})`;
  }
  return t < 0.5 ? a : b;
}

function normalizeKeyframes(target, raw) {
  if (!raw) return [];
  let list = [];
  if (Array.isArray(raw)) {
    list = raw.map(k => ({ ...k }));
  } else if (typeof raw === 'object') {
    let len = 0;
    for (const [k, v] of Object.entries(raw)) {
      if (k === 'offset' || k === 'easing' || k === 'composite') continue;
      if (Array.isArray(v)) len = Math.max(len, v.length);
      else len = Math.max(len, 1);
    }
    for (let i = 0; i < len; i++) {
      const kf = {};
      for (const [k, v] of Object.entries(raw)) {
        if (Array.isArray(v)) { if (i < v.length) kf[k] = v[i]; }
        else if (k === 'easing' || k === 'composite' || i === len - 1) kf[k] = v;
      }
      list.push(kf);
    }
  }
  if (list.length === 0) return [];
  // Normalize property names to kebab-case and collect offsets.
  const frames = list.map(kf => {
    const props = {};
    let offset = kf.offset !== undefined && kf.offset !== null ? Number(kf.offset) : null;
    const easing = kf.easing ? parseEasing(kf.easing) : null;
    for (const [k, v] of Object.entries(kf)) {
      if (k === 'offset' || k === 'easing' || k === 'composite' || v === undefined || v === null) continue;
      const cssName = k.startsWith('--') ? k : (k === 'cssFloat' ? 'float' : kebab(k));
      props[cssName] = String(v);
    }
    return { offset, easing, props };
  });
  // Single keyframe: implicitly animate from current computed style at offset 0.
  if (frames.length === 1) {
    const base = { offset: 0, easing: null, props: {} };
    for (const p of Object.keys(frames[0].props)) {
      base.props[p] = target ? (N('computed', target[ID], p) || '') : '';
    }
    if (frames[0].offset === null) frames[0].offset = 1;
    frames.unshift(base);
  } else {
    if (frames[0].offset === null) frames[0].offset = 0;
    if (frames[frames.length - 1].offset === null) frames[frames.length - 1].offset = 1;
    let lastKnown = 0;
    for (let i = 1; i < frames.length; i++) {
      if (frames[i].offset !== null) {
        const span = i - lastKnown;
        if (span > 1) {
          const start = frames[lastKnown].offset, end = frames[i].offset;
          for (let j = 1; j < span; j++) frames[lastKnown + j].offset = start + (end - start) * (j / span);
        }
        lastKnown = i;
      }
    }
  }
  return frames;
}

function normalizeTiming(options) {
  const o = typeof options === 'number' ? { duration: options } : (options || {});
  const rawDur = o.duration === 'auto' || o.duration === undefined ? 0 : Number(o.duration);
  const duration = Number.isFinite(rawDur) && rawDur >= 0 ? rawDur : 0;
  const delay = Number(o.delay) || 0;
  const endDelay = Number(o.endDelay) || 0;
  const iterations = o.iterations === undefined ? 1 : Number(o.iterations);
  const iterationStart = Number(o.iterationStart) || 0;
  const direction = o.direction || 'normal';
  const fill = o.fill || 'none';
  const easing = String(o.easing || 'linear');
  return { duration, delay, endDelay, iterations: Number.isNaN(iterations) || iterations < 0 ? 1 : iterations, iterationStart, direction, fill, easing };
}

class KeyframeEffect {
  constructor(target, keyframes, options) {
    this.target = target || null;
    this._rawKeyframes = keyframes;
    this._timing = normalizeTiming(options);
    this._easingFn = parseEasing(this._timing.easing);
    this._frames = normalizeKeyframes(target, keyframes);
    this._props = [];
    const seen = new Set();
    for (const f of this._frames) for (const p of Object.keys(f.props)) if (!seen.has(p)) { seen.add(p); this._props.push(p); }
  }
  getKeyframes() { return this._frames.map(f => ({ offset: f.offset, ...f.props })); }
  getTiming() { return { ...this._timing }; }
  getComputedTiming() {
    const t = this._timing;
    const activeDuration = t.iterations === Infinity ? Infinity : t.duration * t.iterations;
    const endTime = Math.max(0, t.delay + activeDuration + t.endDelay);
    return { ...t, activeDuration, endTime };
  }
  _sample(localTime) {
    const t = this._timing;
    const activeDuration = t.iterations === Infinity ? Infinity : t.duration * t.iterations;
    if (localTime < t.delay) {
      if (t.fill !== 'backwards' && t.fill !== 'both') return null;
      return this._valuesAtProgress(this._directedProgress(0, 0));
    }
    const activeTime = localTime - t.delay;
    if (activeTime >= activeDuration) {
      if (t.fill !== 'forwards' && t.fill !== 'both') return null;
      const iter = t.iterations === 0 ? 0 : Math.ceil(t.iterations) - 1;
      const endFrac = t.iterations === 0 ? 0 : (t.iterations % 1 === 0 ? 1 : t.iterations % 1);
      return this._valuesAtProgress(this._directedProgress(endFrac, iter));
    }
    if (t.duration <= 0) return this._valuesAtProgress(this._directedProgress(1, 0));
    const overall = activeTime / t.duration + t.iterationStart;
    const iter = Math.floor(overall);
    const simple = overall - iter;
    return this._valuesAtProgress(this._directedProgress(simple, iter));
  }
  _directedProgress(p, iter) {
    const d = this._timing.direction;
    const rev = d === 'reverse' || (d === 'alternate' && iter % 2 === 1) || (d === 'alternate-reverse' && iter % 2 === 0);
    return this._easingFn(rev ? 1 - p : p);
  }
  _valuesAtProgress(progress) {
    const out = {};
    for (const prop of this._props) {
      let prev = null, next = null;
      for (const f of this._frames) {
        if (!(prop in f.props)) continue;
        if (f.offset <= progress) prev = f;
        if (f.offset >= progress && !next) next = f;
      }
      if (!prev && !next) continue;
      if (!prev) { out[prop] = next.props[prop]; continue; }
      if (!next || prev === next) { out[prop] = prev.props[prop]; continue; }
      const span = next.offset - prev.offset;
      const raw = span > 0 ? (progress - prev.offset) / span : 1;
      const eased = prev.easing ? prev.easing(raw) : raw;
      out[prop] = interpolateValue(prop, prev.props[prop], next.props[prop], eased);
    }
    return out;
  }
}

class Animation extends EventTarget {
  constructor(effect, timeline) {
    super();
    this.effect = effect || null;
    this.timeline = timeline || documentTimeline;
    this.id = '';
    this.playbackRate = 1;
    this.startTime = null;
    this._currentTime = 0;
    this._playState = 'idle';
    this._savedStyles = null;
    this._finishedPromise = null;
    this._resolveFinished = null;
    this._rejectFinished = null;
    this._settled = false;
    this._onfinish = null;
    this._oncancel = null;
    this.ready = Promise.resolve(this);
  }
  get playState() { return this._playState; }
  get currentTime() {
    if (this._playState === 'running' && this.startTime !== null) {
      return (N('now') - this.startTime) * this.playbackRate;
    }
    return this._currentTime;
  }
  set currentTime(v) {
    const t = Number(v);
    if (!Number.isFinite(t)) return;
    this._currentTime = t;
    if (this._playState === 'running') this.startTime = N('now') - t / (this.playbackRate || 1);
    this._applyAt(t);
  }
  get finished() {
    if (!this._finishedPromise) {
      if (this._playState === 'finished') this._finishedPromise = Promise.resolve(this);
      else this._finishedPromise = new Promise((res, rej) => { this._resolveFinished = res; this._rejectFinished = rej; });
    }
    return this._finishedPromise;
  }
  get onfinish() { return this._onfinish; }
  set onfinish(fn) {
    if (this._onfinish) this.removeEventListener('finish', this._onfinish);
    this._onfinish = typeof fn === 'function' ? fn : null;
    if (this._onfinish) this.addEventListener('finish', this._onfinish);
  }
  get oncancel() { return this._oncancel; }
  set oncancel(fn) {
    if (this._oncancel) this.removeEventListener('cancel', this._oncancel);
    this._oncancel = typeof fn === 'function' ? fn : null;
    if (this._oncancel) this.addEventListener('cancel', this._oncancel);
  }
  _register() {
    allAnimations.add(this);
    const el = this.effect && this.effect.target;
    if (el) {
      let s = elementAnimations.get(el);
      if (!s) { s = new Set(); elementAnimations.set(el, s); }
      s.add(this);
      if (!this._savedStyles) {
        this._savedStyles = {};
        for (const p of this.effect._props) this._savedStyles[p] = el.style.getPropertyValue(p);
      }
    }
  }
  _unregister() {
    runningAnimations.delete(this);
    allAnimations.delete(this);
    const el = this.effect && this.effect.target;
    if (el) { const s = elementAnimations.get(el); if (s) s.delete(this); }
  }
  _restoreStyles() {
    const el = this.effect && this.effect.target;
    if (!el || !this._savedStyles) return;
    for (const [p, v] of Object.entries(this._savedStyles)) {
      if (v) el.style.setProperty(p, v);
      else el.style.removeProperty(p);
    }
  }
  _applyAt(time) {
    if (!this.effect || !this.effect.target) return;
    const vals = this.effect._sample(time);
    if (!vals) { this._restoreStyles(); return; }
    const st = this.effect.target.style;
    for (const [p, v] of Object.entries(vals)) st.setProperty(p, v);
  }
  play() {
    if (!this.effect) return;
    const endTime = this.effect.getComputedTiming().endTime;
    if (this._playState === 'finished' || this._playState === 'idle') {
      if (this._playState === 'finished') {
        this._currentTime = this.playbackRate >= 0 ? 0 : (Number.isFinite(endTime) ? endTime : 0);
      }
      this._finishedPromise = null; this._resolveFinished = null; this._rejectFinished = null; this._settled = false;
    }
    this._register();
    this._playState = 'running';
    this.startTime = N('now') - this._currentTime / (this.playbackRate || 1);
    this._applyAt(this._currentTime);
    if (this._isComplete(this._currentTime)) {
      this._complete(this._currentTime);
      return;
    }
    runningAnimations.add(this);
    scheduleAnimTick();
  }
  pause() {
    if (this._playState === 'paused' || this._playState === 'idle') return;
    this._currentTime = this.currentTime;
    this.startTime = null;
    this._playState = 'paused';
    runningAnimations.delete(this);
  }
  reverse() {
    this.playbackRate = -this.playbackRate;
    this.play();
  }
  updatePlaybackRate(r) {
    const cur = this.currentTime;
    this.playbackRate = Number(r);
    this._currentTime = cur;
    if (this._playState === 'running') this.startTime = N('now') - cur / (this.playbackRate || 1);
  }
  commitStyles() {
    const el = this.effect && this.effect.target;
    if (!el || !this._savedStyles) return;
    for (const p of this.effect._props) this._savedStyles[p] = el.style.getPropertyValue(p);
  }
  persist() {}
  _isComplete(time) {
    const end = this.effect.getComputedTiming().endTime;
    if (this.playbackRate > 0) return Number.isFinite(end) && time >= end;
    if (this.playbackRate < 0) return time <= 0;
    return false;
  }
  _complete(time) {
    const end = this.effect.getComputedTiming().endTime;
    this._currentTime = this.playbackRate >= 0 ? end : 0;
    this._playState = 'finished';
    runningAnimations.delete(this);
    this._applyAt(this._currentTime);
    const fill = this.effect._timing.fill;
    if (fill !== 'forwards' && fill !== 'both') this._unregister();
    if (!this._settled) {
      this._settled = true;
      if (this._resolveFinished) this._resolveFinished(this);
      const ev = new Event('finish');
      ev.currentTime = this._currentTime;
      ev.timelineTime = N('now');
      this.dispatchEvent(ev);
    }
  }
  finish() {
    if (!this.effect) return;
    const end = this.effect.getComputedTiming().endTime;
    if (!Number.isFinite(end) && this.playbackRate > 0) throw new DOMException('Cannot finish an infinite animation', 'InvalidStateError');
    this._register();
    this._complete(this.playbackRate >= 0 ? end : 0);
  }
  cancel() {
    if (this._playState === 'idle') return;
    this._playState = 'idle';
    this.startTime = null;
    this._currentTime = 0;
    this._restoreStyles();
    this._unregister();
    if (!this._settled) {
      this._settled = true;
      if (this._rejectFinished) this._rejectFinished(new DOMException('The user aborted a request.', 'AbortError'));
      const ev = new Event('cancel');
      ev.currentTime = null;
      ev.timelineTime = N('now');
      this.dispatchEvent(ev);
    }
  }
  _tick(now) {
    if (this._playState !== 'running' || !this.effect) { runningAnimations.delete(this); return; }
    const t = (now - this.startTime) * this.playbackRate;
    this._currentTime = t;
    if (this._isComplete(t)) {
      this._complete(t);
    } else {
      this._applyAt(t);
    }
  }
}
