'use strict';
const url = native('url');
const { codedError } = require('internal/errors');
const inspect = Symbol.for('nodejs.util.inspect.custom');
const HREF = 0, PROTOCOL = 1, USERNAME = 2, PASSWORD = 3, HOST = 4, HOSTNAME = 5, PORT = 6, PATHNAME = 7, SEARCH = 8, HASH = 9, ORIGIN = 10;

class URLSearchParams {
  #list = [];
  #owner = null;
  constructor(init = undefined) {
    if (init === undefined || init === null) return;
    if (typeof init === 'object' || typeof init === 'function') {
      const iter = init[Symbol.iterator];
      if (typeof iter === 'function') {
        for (const pair of init) {
          const p = pair !== null && typeof pair === 'object' ? [...pair] : [];
          if (p.length !== 2) throw codedError(TypeError, 'ERR_INVALID_TUPLE', 'Each query pair must be an iterable [name, value] tuple');
          this.#list.push(String(p[0]), String(p[1]));
        }
      } else {
        for (const k of Reflect.ownKeys(init)) {
          if (typeof k === 'string' && Object.getOwnPropertyDescriptor(init, k).enumerable) this.#list.push(k, String(init[k]));
        }
      }
    } else {
      init = String(init);
      this.#list = url.parseQuery(init[0] === '?' ? init.slice(1) : init);
    }
  }
  // Used by URL to keep both sides in step.
  static bind(params, owner) { params.#owner = owner; }
  static reset(params, search) { params.#list = url.parseQuery(search.slice(1)); }
  #changed() { this.#owner?.(this.toString()); }
  get size() { return this.#list.length / 2; }
  append(k, v) { this.#list.push(String(k), String(v)); this.#changed(); }
  delete(k, v) {
    k = String(k);
    const out = [], l = this.#list;
    for (let i = 0; i < l.length; i += 2) {
      if (l[i] !== k || (v !== undefined && l[i + 1] !== String(v))) out.push(l[i], l[i + 1]);
    }
    this.#list = out;
    this.#changed();
  }
  get(k) {
    k = String(k);
    for (let i = 0; i < this.#list.length; i += 2) if (this.#list[i] === k) return this.#list[i + 1];
    return null;
  }
  getAll(k) {
    k = String(k);
    return this.#list.filter((_, i) => i % 2 === 1 && this.#list[i - 1] === k);
  }
  has(k, v) {
    k = String(k);
    for (let i = 0; i < this.#list.length; i += 2) {
      if (this.#list[i] === k && (v === undefined || this.#list[i + 1] === String(v))) return true;
    }
    return false;
  }
  set(k, v) {
    k = String(k); v = String(v);
    const out = [], l = this.#list;
    let done = false;
    for (let i = 0; i < l.length; i += 2) {
      if (l[i] !== k) out.push(l[i], l[i + 1]);
      else if (!done) { out.push(k, v); done = true; }
    }
    if (!done) out.push(k, v);
    this.#list = out;
    this.#changed();
  }
  sort() {
    this.#list = [...this].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)).flat();
    this.#changed();
  }
  forEach(f, self) { for (const [k, v] of this) f.call(self, v, k, this); }
  *entries() { for (let i = 0; i < this.#list.length; i += 2) yield [this.#list[i], this.#list[i + 1]]; }
  *keys() { for (let i = 0; i < this.#list.length; i += 2) yield this.#list[i]; }
  *values() { for (let i = 1; i < this.#list.length; i += 2) yield this.#list[i]; }
  toString() { return url.formatQuery(this.#list); }
  get [Symbol.toStringTag]() { return 'URLSearchParams'; }
  [inspect](depth, opts, inspectFn) {
    const s = [...this].map(([k, v]) => `${inspectFn(k, opts)} => ${inspectFn(v, opts)}`).join(', ');
    return s ? `URLSearchParams { ${s} }` : 'URLSearchParams {}';
  }
}
Object.defineProperty(URLSearchParams.prototype, Symbol.iterator, { value: URLSearchParams.prototype.entries, writable: true, configurable: true });
const { bind, reset } = URLSearchParams;
delete URLSearchParams.bind;
delete URLSearchParams.reset;

class URL {
  #p;
  #params = null;
  constructor(input, base) {
    input = `${input}`;
    this.#p = url.parse(input, base === undefined ? undefined : `${base}`);
    if (!this.#p) {
      const e = codedError(TypeError, 'ERR_INVALID_URL', 'Invalid URL');
      e.input = input;
      if (base !== undefined) e.base = `${base}`;
      throw e;
    }
  }
  static canParse(input, base) { return url.parse(`${input}`, base === undefined ? undefined : `${base}`) !== null; }
  static parse(input, base) { try { return new URL(input, base); } catch { return null; } }
  static createObjectURL(blob) { return require('internal/blob').createObjectURL(blob); }
  static revokeObjectURL(id) { require('internal/blob').revokeObjectURL(id); }
  #set(name, v) {
    const p = url.set(this.#p[HREF], name, `${v}`);
    if (p) this.#p = p;
    return p !== null;
  }
  get href() { return this.#p[HREF]; }
  set href(v) {
    if (!this.#set('href', v)) throw codedError(TypeError, 'ERR_INVALID_URL', 'Invalid URL');
    if (this.#params) reset(this.#params, this.#p[SEARCH]);
  }
  get origin() { return this.#p[ORIGIN]; }
  get protocol() { return this.#p[PROTOCOL]; }
  set protocol(v) { this.#set('protocol', v); }
  get username() { return this.#p[USERNAME]; }
  set username(v) { this.#set('username', v); }
  get password() { return this.#p[PASSWORD]; }
  set password(v) { this.#set('password', v); }
  get host() { return this.#p[HOST]; }
  set host(v) { this.#set('host', v); }
  get hostname() { return this.#p[HOSTNAME]; }
  set hostname(v) { this.#set('hostname', v); }
  get port() { return this.#p[PORT]; }
  set port(v) { this.#set('port', v); }
  get pathname() { return this.#p[PATHNAME]; }
  set pathname(v) { this.#set('pathname', v); }
  get search() { return this.#p[SEARCH]; }
  set search(v) {
    this.#set('search', v);
    if (this.#params) reset(this.#params, this.#p[SEARCH]);
  }
  get hash() { return this.#p[HASH]; }
  set hash(v) { this.#set('hash', v); }
  get searchParams() {
    if (!this.#params) {
      this.#params = new URLSearchParams(this.#p[SEARCH]);
      bind(this.#params, (q) => this.#set('search', q));
    }
    return this.#params;
  }
  toString() { return this.#p[HREF]; }
  toJSON() { return this.#p[HREF]; }
  get [Symbol.toStringTag]() { return 'URL'; }
  [inspect](depth, opts, inspectFn) {
    if (depth < 0) return '[URL]';
    const o = {};
    for (const k of ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'searchParams', 'hash']) o[k] = this[k];
    return `URL ${inspectFn(o, opts)}`;
  }
}
for (const k of ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'searchParams', 'hash', 'toString', 'toJSON']) {
  Object.defineProperty(URL.prototype, k, { enumerable: true });
}
Object.assign(exports, { URL, URLSearchParams });
