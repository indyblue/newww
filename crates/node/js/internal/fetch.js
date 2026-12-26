'use strict';
const http = native('fetch');
const { toBytes, concat, bytesOf, encodeForm, decodeForm, resolveObjectURL } = require('internal/blob');
const inspect = Symbol.for('nodejs.util.inspect.custom');

const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
class Headers {
  #map = new Map();
  constructor(init) {
    if (init === undefined || init === null) return;
    if (typeof init !== 'object') throw new TypeError("Failed to construct 'Headers': invalid init");
    if (typeof init[Symbol.iterator] === 'function') {
      for (const p of init) {
        const [k, v, ...rest] = p;
        if (v === undefined || rest.length) throw new TypeError('Headers constructor: expected name/value pair to be length 2');
        this.append(k, v);
      }
    } else for (const k of Reflect.ownKeys(init)) this.append(k, init[k]);
  }
  static #name(k) {
    k = String(k);
    if (!TOKEN.test(k)) throw new TypeError(`Headers.append: ${k} is an invalid header name.`);
    return k.toLowerCase();
  }
  static #value(v) {
    v = String(v).replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
    if (/[\0\r\n]|[^\x00-\xff]/.test(v)) throw new TypeError(`Headers.append: ${v} is an invalid header value.`);
    return v;
  }
  append(k, v) {
    k = Headers.#name(k); v = Headers.#value(v);
    const old = this.#map.get(k);
    if (old) old.push(v); else this.#map.set(k, [v]);
  }
  delete(k) { this.#map.delete(Headers.#name(k)); }
  get(k) { return this.#map.get(Headers.#name(k))?.join(', ') ?? null; }
  has(k) { return this.#map.has(Headers.#name(k)); }
  set(k, v) { this.#map.set(Headers.#name(k), [Headers.#value(v)]); }
  getSetCookie() { return [...(this.#map.get('set-cookie') ?? [])]; }
  forEach(f, self) { for (const [k, v] of this) f.call(self, v, k, this); }
  *entries() {
    for (const k of [...this.#map.keys()].sort()) {
      const l = this.#map.get(k);
      if (k === 'set-cookie') for (const v of l) yield [k, v];
      else yield [k, l.join(', ')];
    }
  }
  *keys() { for (const e of this.entries()) yield e[0]; }
  *values() { for (const e of this.entries()) yield e[1]; }
  [Symbol.iterator]() { return this.entries(); }
  get [Symbol.toStringTag]() { return 'Headers'; }
  [inspect](d, opts, f) { return `Headers ${f(Object.fromEntries(this), opts)}`; }
}

/** `[body, content type]`, where the body is bytes or a stream. */
function extract(body) {
  if (typeof body === 'string') return [toBytes(body), 'text/plain;charset=UTF-8'];
  if (body instanceof Blob) return [bytesOf(body), body.type || null];
  if (body instanceof FormData) return encodeForm(body);
  if (body instanceof URLSearchParams) return [toBytes(body.toString()), 'application/x-www-form-urlencoded;charset=UTF-8'];
  if (body instanceof ArrayBuffer || ArrayBuffer.isView(body)) return [new Uint8Array(toBytes(body)), null];
  if (body instanceof ReadableStream) {
    if (body.locked || body._disturbed) throw new TypeError('Response body object should not be disturbed or locked');
    return [body, null];
  }
  if (typeof body[Symbol.asyncIterator] === 'function') return [ReadableStream.from(body), null];
  return [toBytes(String(body)), 'text/plain;charset=UTF-8'];
}
async function drain(stream) {
  const parts = [];
  for await (const c of stream) {
    if (!ArrayBuffer.isView(c)) throw new TypeError('Received non-Uint8Array chunk');
    parts.push(c);
  }
  return parts.length ? concat(parts) : new Uint8Array(0);
}

/** Shared by Request and Response. `_body` is null, bytes or a stream. */
class Body {
  _init(body, headers) {
    let type = null;
    Object.defineProperty(this, '_body', { value: null, writable: true });
    Object.defineProperty(this, '_used', { value: false, writable: true });
    if (body !== undefined && body !== null) [this._body, type] = extract(body);
    if (type && !headers.has('content-type')) headers.set('content-type', type);
  }
  get body() {
    if (this._body instanceof Uint8Array) {
      const bytes = this._body;
      const used = this._used;
      this._body = new ReadableStream({ type: 'bytes', pull(c) { if (bytes.length && !used) c.enqueue(bytes); c.close(); } });
      if (used) this._body._disturbed = true;
    }
    return this._body;
  }
  get bodyUsed() { return this._used || (this._body instanceof ReadableStream && this._body._disturbed); }
  async _take() {
    if (this.bodyUsed) throw new TypeError('Body is unusable: Body has already been read');
    if (this._body instanceof ReadableStream && this._body.locked) throw new TypeError('Body is unusable: Body is locked');
    if (this._body === null) return new Uint8Array(0);
    this._used = true;
    return this._body instanceof Uint8Array ? this._body : drain(this._body);
  }
  async arrayBuffer() { return (await this._take()).slice().buffer; }
  async bytes() { return (await this._take()).slice(); }
  async blob() { return new Blob([await this._take()], { type: this.headers.get('content-type') ?? '' }); }
  async text() { return new TextDecoder().decode(await this._take()); }
  async json() { return JSON.parse(await this.text()); }
  async formData() {
    const type = this.headers.get('content-type') ?? '';
    if (/^multipart\/form-data/i.test(type)) return decodeForm(await this._take(), type);
    if (/^application\/x-www-form-urlencoded/i.test(type)) {
      const form = new FormData();
      for (const [k, v] of new URLSearchParams(await this.text())) form.append(k, v);
      return form;
    }
    throw new TypeError('Content-Type was not one of "multipart/form-data" or "application/x-www-form-urlencoded".');
  }
  /** Body for a clone, splitting a stream if needed. */
  _split() {
    if (this.bodyUsed) throw new TypeError('Response.clone: Body has already been consumed.');
    if (!(this._body instanceof ReadableStream)) return this._body;
    const [a, b] = this._body.tee();
    this._body = a;
    return b;
  }
}
for (const k of ['_init', '_take', '_split']) Object.defineProperty(Body.prototype, k, { enumerable: false });

const base = () => { const h = globalThis.location?.href; return h && h !== 'about:blank' ? h : undefined; };
const METHODS = ['DELETE', 'GET', 'HEAD', 'OPTIONS', 'POST', 'PUT', 'PATCH'];
class Request extends Body {
  #o;
  constructor(input, init = {}) {
    super();
    init ??= {};
    const from = input instanceof Request ? input : null;
    let url = from ? from.url : undefined;
    if (!from) {
      try { url = new URL(String(input), base()); } catch (e) { throw new TypeError(`Failed to parse URL from ${input}`, { cause: e }); }
      if (url.username || url.password) throw new TypeError(`Request cannot be constructed from a URL that includes credentials: ${url}`);
      url = url.href;
    }
    let method = init.method === undefined ? from?.method ?? 'GET' : String(init.method);
    if (!TOKEN.test(method) || /^(connect|trace|track)$/i.test(method)) throw new TypeError(`'${method}' is not a valid HTTP method.`);
    if (METHODS.includes(method.toUpperCase()) && !/^patch$/i.test(method)) method = method.toUpperCase();
    const headers = new Headers(init.headers ?? from?.headers);
    let { body } = init;
    if (body !== undefined && body !== null) {
      if (method === 'GET' || method === 'HEAD') throw new TypeError('Request with GET/HEAD method cannot have body.');
      if (body instanceof ReadableStream && init.duplex !== 'half') throw new TypeError('RequestInit: duplex option is required when sending a body.');
    } else if (from && from._body !== null) {
      if (from.bodyUsed) throw new TypeError('Cannot construct a Request with a Request object that has already been used.');
      body = from._body;
      from._used = true;
    }
    const signal = init.signal === undefined ? from?.signal : init.signal;
    if (signal && typeof signal.aborted !== 'boolean') throw new TypeError("Failed to construct 'Request': member signal is not of type AbortSignal.");
    this.#o = { url, method, headers, signal: signal ?? new AbortController().signal };
    for (const [k, d] of [['redirect', 'follow'], ['mode', 'cors'], ['credentials', 'same-origin'], ['cache', 'default'], ['referrer', 'about:client'], ['referrerPolicy', ''], ['integrity', ''], ['keepalive', false], ['destination', '']]) {
      this.#o[k] = init[k] ?? from?.[k] ?? d;
    }
    this._init(body, headers);
  }
  get url() { return this.#o.url; }
  get method() { return this.#o.method; }
  get headers() { return this.#o.headers; }
  get signal() { return this.#o.signal; }
  get redirect() { return this.#o.redirect; }
  get mode() { return this.#o.mode; }
  get credentials() { return this.#o.credentials; }
  get cache() { return this.#o.cache; }
  get referrer() { return this.#o.referrer; }
  get referrerPolicy() { return this.#o.referrerPolicy; }
  get integrity() { return this.#o.integrity; }
  get keepalive() { return this.#o.keepalive; }
  get destination() { return this.#o.destination; }
  get duplex() { return 'half'; }
  clone() {
    const body = this._split();
    const r = new Request(this.url, { ...this.#o, headers: this.headers });
    r._body = body;
    return r;
  }
  get [Symbol.toStringTag]() { return 'Request'; }
  [inspect](d, opts, f) { const { method, url, headers, signal } = this; return `Request ${f({ method, url, headers, signal }, opts)}`; }
}

const internal = Symbol('internal');
class Response extends Body {
  #o;
  constructor(body = null, init = {}) {
    super();
    init ??= {};
    const status = init.status === undefined ? 200 : Number(init.status);
    const own = init[internal];
    if (!own && !(status >= 200 && status <= 599)) throw new RangeError('init["status"] must be in the range of 200 to 599, inclusive.');
    const headers = new Headers(init.headers);
    if (body !== null && [101, 204, 205, 304].includes(status)) throw new TypeError(`Response constructor: Invalid response status code ${status}`);
    this.#o = { status, statusText: init.statusText === undefined ? '' : String(init.statusText), headers, url: '', redirected: false, type: 'default', ...own };
    this._init(body, headers);
  }
  static error() { return new Response(null, { status: 0, [internal]: { type: 'error' } }); }
  static json(data, init) {
    const text = JSON.stringify(data);
    if (text === undefined) throw new TypeError('Value is not JSON serializable');
    const r = new Response(text, init);
    if (!new Headers(init?.headers).has('content-type')) r.headers.set('content-type', 'application/json');
    return r;
  }
  static redirect(url, status = 302) {
    if (![301, 302, 303, 307, 308].includes(status)) throw new RangeError(`Invalid status code ${status}`);
    return new Response(null, { status, headers: { location: new URL(url, base()).href } });
  }
  get status() { return this.#o.status; }
  get statusText() { return this.#o.statusText; }
  get ok() { return this.status >= 200 && this.status < 300; }
  get headers() { return this.#o.headers; }
  get url() { return this.#o.url; }
  get redirected() { return this.#o.redirected; }
  get type() { return this.#o.type; }
  clone() {
    const body = this._split();
    const { status, statusText, headers, url, redirected, type } = this.#o;
    const r = new Response(null, { status, statusText, headers, [internal]: { url, redirected, type } });
    r._body = body;
    return r;
  }
  get [Symbol.toStringTag]() { return 'Response'; }
  [inspect](d, opts, f) {
    const { status, statusText, headers, body, bodyUsed, ok, redirected, type, url } = this;
    return `Response ${f({ status, statusText, headers, body, bodyUsed, ok, redirected, type, url }, opts)}`;
  }
}

function local(req) {
  const url = req.url;
  const reply = (body, type) => new Response(body, { headers: { 'content-type': type, 'content-length': String(body.length ?? body.size) }, [internal]: { url, type: 'basic' } });
  if (url.startsWith('data:')) {
    const m = /^data:([^,]*?)(;\s*base64)?,([^#]*)/is.exec(url);
    if (!m) throw new TypeError('fetch failed', { cause: new Error('invalid data URL') });
    const { fromString } = native('encoding');
    let bytes;
    if (m[2]) bytes = fromString(decodeURIComponent(m[3]), 'base64');
    else {
      const s = toBytes(m[3]), out = [];
      for (let i = 0; i < s.length; i++) {
        const h = s[i] === 37 ? parseInt(String.fromCharCode(s[i + 1], s[i + 2]), 16) : NaN;
        if (Number.isNaN(h)) out.push(s[i]); else { out.push(h); i += 2; }
      }
      bytes = new Uint8Array(out);
    }
    return reply(bytes, m[1] || 'text/plain;charset=US-ASCII');
  }
  if (url.startsWith('blob:')) {
    const blob = resolveObjectURL(url);
    if (!blob) throw new TypeError('fetch failed', { cause: new Error('unknown blob URL') });
    return reply(blob, blob.type);
  }
  return new Promise((ok, no) => http.readFile(url, (e, bytes) => (e ? no(e) : ok(reply(bytes, mime(url))))));
}
function mime(url) {
  const types = { html: 'text/html', js: 'text/javascript', mjs: 'text/javascript', css: 'text/css', json: 'application/json', svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', wasm: 'application/wasm', txt: 'text/plain' };
  return types[/\.(\w+)(?:[?#]|$)/.exec(url)?.[1]?.toLowerCase()] ?? 'application/octet-stream';
}

let policy;
function fetch(input, init) {
  if (policy === undefined) {
    const name = http.policy();
    policy = name && require(name);
  }
  return fetchWith(policy, input, init);
}
/** `policy` is described in `fetch.rs`. */
async function fetchWith(policy, input, init) {
  const req = new Request(input, init);
  const { signal } = req;
  signal.throwIfAborted();
  if (/^(data|blob|file):/.test(req.url)) return local(req);
  const body = req._body === null ? null : await req._take();
  signal.throwIfAborted();
  const sent = { url: req.url, headers: [...req.headers] };
  if (!req.headers.has('accept-language')) sent.headers.unshift(['accept-language', '*']);
  if (policy && !req.headers.has('user-agent')) sent.headers.push(['user-agent', policy.userAgent]);
  const cookies = policy?.cookies(req) ?? false;
  const hooks = policy?.hooks(req, body, cookies);
  if (hooks) {
    await hooks.before(sent);
    signal.throwIfAborted();
  }
  const response = transfer(req, sent, body, cookies && (policy.partition ?? true));
  return hooks ? response.then((r) => hooks.received(r, Response), (e) => { hooks.failed(e); throw e; }) : response;
}
function transfer(req, sent, body, cookies) {
  const { signal } = req;
  return new Promise((resolve, reject) => {
    let transfer, controller;
    const onAbort = () => {
      http.cancel(transfer);
      reject(signal.reason);
      controller?.error(signal.reason);
    };
    const done = () => signal.removeEventListener('abort', onAbort);
    transfer = http.start(req.method, sent.url, sent.headers.flat(), body, req.redirect, cookies, (err, status, statusText, flat, url, redirected) => {
      if (err) { done(); return reject(err); }
      const h = new Headers();
      for (let i = 0; i < flat.length; i += 2) { try { h.append(flat[i], flat[i + 1]); } catch { /* not a valid header: drop it */ } }
      const stream = [204, 205, 304].includes(status) || req.method === 'HEAD' ? null : new ReadableStream({
        type: 'bytes',
        start(c) { controller = c; },
        pull(c) {
          return new Promise((ok) => http.read(transfer, (e, chunk) => {
            ok();
            if (signal.aborted) return;
            if (e) { done(); c.error(e); } else if (chunk) c.enqueue(chunk); else { done(); c.close(); }
          }));
        },
        cancel() { done(); http.cancel(transfer); },
      });
      if (!stream) done();
      resolve(new Response(stream, { status, statusText, headers: h, [internal]: { url, redirected, type: 'basic', headers: h } }));
    });
    signal.addEventListener('abort', onAbort);
  });
}
module.exports = { fetch, fetchWith, extract, Headers, Request, Response };
