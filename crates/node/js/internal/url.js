'use strict';
const url = native('url');
const { checkCount, checkFunction, codedError, invalidThis } = require('internal/errors');
const inspect = Symbol.for('nodejs.util.inspect.custom');
const HREF = 0, PROTOCOL = 1, USERNAME = 2, PASSWORD = 3, HOST = 4, HOSTNAME = 5, PORT = 6, PATHNAME = 7, SEARCH = 8, HASH = 9, ORIGIN = 10;

const text = (v) => `${v}`.toWellFormed();
/** Iterates over the entries of a list of names and values, also when it changes meanwhile. */
class ParamsIterator {
  #list; #pick; #i = 0;
  constructor(list, pick) { this.#list = list; this.#pick = pick; }
  next() {
    if (this === null || typeof this !== 'object' || !(#list in this)) throw invalidThis('URLSearchParamsIterator');
    const list = this.#list(), i = this.#i;
    if (i >= list.length) return { value: undefined, done: true };
    this.#i += 2;
    return { value: this.#pick(list[i], list[i + 1]), done: false };
  }
  [inspect](depth, opts, inspectFn) {
    if (depth < 0) return '[Object]';
    const items = [], list = this.#list();
    for (let i = this.#i; i < list.length; i += 2) items.push(inspectFn(this.#pick(list[i], list[i + 1]), opts));
    return braces('URLSearchParams Iterator', items, opts);
  }
}
Object.setPrototypeOf(ParamsIterator.prototype, Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())));
Object.defineProperty(ParamsIterator.prototype, 'next', { enumerable: true });
Object.defineProperty(ParamsIterator.prototype, Symbol.toStringTag, { value: 'URLSearchParams Iterator', configurable: true });
const braces = (name, items, { breakLength }) => {
  const long = items.reduce((n, s) => n + s.replace(/\x1b\[\d+m/g, '').length + 2, name.length) > breakLength;
  return long ? `${name} {\n  ${items.join(',\n  ')} }` : `${name} { ${items.join(', ')} }`;
};

class URLSearchParams {
  #list = [];
  #owner = null;
  constructor(init = undefined) {
    if (init === undefined) return;
    if (init !== null && (typeof init === 'object' || typeof init === 'function')) {
      const iter = init[Symbol.iterator];
      if (typeof iter === 'function') {
        for (const pair of init) {
          const p = pair !== null && (typeof pair === 'object' || typeof pair === 'function') && typeof pair[Symbol.iterator] === 'function' ? [...pair] : [];
          if (p.length !== 2) throw codedError(TypeError, 'ERR_INVALID_TUPLE', 'Each query pair must be an iterable [name, value] tuple');
          this.#list.push(text(p[0]), text(p[1]));
        }
      } else if (iter !== undefined && iter !== null) {
        throw codedError(TypeError, 'ERR_ARG_NOT_ITERABLE', 'Query pairs must be iterable');
      } else {
        const all = new Map();
        for (const k of Reflect.ownKeys(init)) if (Reflect.getOwnPropertyDescriptor(init, k)?.enumerable) all.set(text(k), text(init[k]));
        this.#list = [...all].flat();
      }
    } else {
      init = text(init);
      this.#list = url.parseQuery(init[0] === '?' ? init.slice(1) : init);
    }
  }
  static #check(o) { if (o === null || typeof o !== 'object' || !(#list in o)) throw invalidThis('URLSearchParams'); }
  // Used by URL to keep both sides in step.
  static bind(params, owner) { params.#owner = owner; }
  static reset(params, search) { params.#list = url.parseQuery(search.slice(1)); }
  #changed() { this.#owner?.(this.toString()); }
  get size() { URLSearchParams.#check(this); return this.#list.length / 2; }
  append(name, value) {
    URLSearchParams.#check(this);
    checkCount(arguments, 'name', 'value');
    this.#list.push(text(name), text(value));
    this.#changed();
  }
  delete(k, v = undefined) {
    URLSearchParams.#check(this);
    checkCount(arguments, 'name');
    k = text(k);
    if (v !== undefined) v = text(v);
    const out = [], l = this.#list;
    for (let i = 0; i < l.length; i += 2) {
      if (l[i] !== k || (v !== undefined && l[i + 1] !== v)) out.push(l[i], l[i + 1]);
    }
    this.#list = out;
    this.#changed();
  }
  get(k) {
    URLSearchParams.#check(this);
    checkCount(arguments, 'name');
    k = text(k);
    for (let i = 0; i < this.#list.length; i += 2) if (this.#list[i] === k) return this.#list[i + 1];
    return null;
  }
  getAll(k) {
    URLSearchParams.#check(this);
    checkCount(arguments, 'name');
    k = text(k);
    return this.#list.filter((_, i) => i % 2 === 1 && this.#list[i - 1] === k);
  }
  has(k, v = undefined) {
    URLSearchParams.#check(this);
    checkCount(arguments, 'name');
    k = text(k);
    if (v !== undefined) v = text(v);
    for (let i = 0; i < this.#list.length; i += 2) {
      if (this.#list[i] === k && (v === undefined || this.#list[i + 1] === v)) return true;
    }
    return false;
  }
  set(k, v) {
    URLSearchParams.#check(this);
    checkCount(arguments, 'name', 'value');
    k = text(k); v = text(v);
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
    URLSearchParams.#check(this);
    this.#list = [...this].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)).flat();
    this.#changed();
  }
  forEach(f, self = undefined) {
    URLSearchParams.#check(this);
    checkFunction(f, 'callback');
    for (let i = 0; i < this.#list.length; i += 2) f.call(self, this.#list[i + 1], this.#list[i], this);
  }
  entries() { URLSearchParams.#check(this); return new ParamsIterator(() => this.#list, (k, v) => [k, v]); }
  keys() { URLSearchParams.#check(this); return new ParamsIterator(() => this.#list, (k) => k); }
  values() { URLSearchParams.#check(this); return new ParamsIterator(() => this.#list, (_, v) => v); }
  toString() { URLSearchParams.#check(this); return url.formatQuery(this.#list); }
  [inspect](depth, opts, inspectFn) {
    URLSearchParams.#check(this);
    if (depth < 0) return '[Object]';
    const items = [...this].map(([k, v]) => `${inspectFn(k, opts)} => ${inspectFn(v, opts)}`);
    return items.length ? braces('URLSearchParams', items, opts) : 'URLSearchParams {}';
  }
}
for (const k of ['append', 'delete', 'entries', 'forEach', 'get', 'getAll', 'has', 'keys', 'set', 'size', 'sort', 'toString', 'values']) Object.defineProperty(URLSearchParams.prototype, k, { enumerable: true });
Object.defineProperty(URLSearchParams.prototype, Symbol.toStringTag, { value: 'URLSearchParams', configurable: true });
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
  static revokeObjectURL(id) { checkCount(arguments, 'id'); require('internal/blob').revokeObjectURL(id); }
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
Object.defineProperty(URL.prototype, Symbol.toStringTag, { value: 'URL', configurable: true });
Object.assign(exports, { URL, URLSearchParams });
