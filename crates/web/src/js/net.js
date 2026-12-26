// `fetch` for the schemes of the embedder, and XMLHttpRequest on top of it.
const node = native.require('internal/fetch');
const { bytesOf } = native.require('internal/blob');
const { Request, Response, Headers } = globalThis;

const base = () => globalThis.document?.baseURI ?? location.href;
const TYPES = { html: 'text/html', js: 'text/javascript', mjs: 'text/javascript', css: 'text/css', json: 'application/json', svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', wasm: 'application/wasm', txt: 'text/plain' };
const typeOf = url => TYPES[/\.(\w+)(?:[?#]|$)/.exec(url)?.[1]?.toLowerCase()] ?? 'application/octet-stream';
const failed = cause => new TypeError('Failed to fetch', { cause });
// Tells a debugger about a request, if there is one that wants to know.
function watch(type, url, method, headers, hasPostData) {
  const id = native.requestId();
  if (!id) return;
  const tell = (event, params) => native.tell(event, JSON.stringify({ requestId: id, type, ...params }));
  tell('requestWillBeSent', { request: { url, method, headers: Object.fromEntries(headers), hasPostData } });
  let size = 0;
  return {
    sent: bytes => native.keep(`${id} sent`, bytes),
    answered: r => tell('responseReceived', { response: { url: r.url, status: r.status, statusText: r.statusText, headers: Object.fromEntries(r.headers), mimeType: (r.headers.get('content-type') ?? '').split(';')[0], charset: '' } }),
    data(n) { size += n; tell('dataReceived', { dataLength: n, encodedDataLength: n }); },
    done(bytes) { if (bytes) native.keep(id, bytes); tell('loadingFinished', { encodedDataLength: size }); },
    failed(e, canceled = false) {
      while (e?.cause) e = e.cause;
      tell('loadingFailed', { errorText: canceled ? 'net::ERR_ABORTED' : String(e?.message ?? e), canceled });
    },
  };
}
const MAX_KEPT = 16 << 20;
async function follow(w, r, signal) {
  let parts = [], size = 0;
  try {
    if (r.body) for await (const part of r.body) {
      w.data(part.length);
      size += part.length;
      if (size > MAX_KEPT) parts = null;
      parts?.push(part);
    }
    w.done(parts && bytesOf(new Blob(parts)));
  } catch (e) { w.failed(e, signal.aborted); }
}
async function watched(w, req) {
  if (req.body) req.clone().arrayBuffer().then(b => w.sent(new Uint8Array(b)), () => {});
  let r;
  try { r = await transfer(req); } catch (e) { w.failed(e, req.signal.aborted); throw e; }
  w.answered(r);
  follow(w, r.clone(), req.signal);
  return r;
}
async function load(type, input, init) {
  const req = new Request(input instanceof Request ? input : new URL(input, base()), init);
  const w = /^(data|blob):/.test(req.url) ? undefined : watch(type, req.url, req.method, req.headers, !!req.body);
  return w ? watched(w, req) : transfer(req);
}
async function fetch(input, init) { return load('Fetch', input, init); }
// Adds what servers hear about the page.
function introduce(headers, url, method, policy = '') {
  const own = native.introduce(url, method, policy);
  for (let i = 0; i < own.length; i += 2) if (!headers.has(own[i])) headers.set(own[i], own[i + 1]);
}
async function transfer(req) {
  if (/^https?:/.test(req.url)) {
    introduce(req.headers, req.url, req.method, req.referrer === '' ? 'no-referrer' : req.referrerPolicy);
    try { return await node.fetch(req); } catch (e) { throw req.signal.aborted ? req.signal.reason : failed(e); }
  }
  if (/^(data|blob):/.test(req.url)) return node.fetch(req);
  req.signal.throwIfAborted();
  let bytes;
  try { bytes = native.load(req.url); } catch (e) { throw failed(e); }
  const r = new Response(bytes, { headers: { 'content-type': typeOf(req.url), 'content-length': String(bytes.length) } });
  Object.defineProperty(r, 'url', { value: req.url, configurable: true });
  return r;
}

class XMLHttpRequestEventTarget extends EventTarget {}
class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
const EVENTS = ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend'];
const handlers = (proto, names) => {
  for (const name of names) {
    const key = Symbol(name);
    Object.defineProperty(proto, 'on' + name, {
      configurable: true, enumerable: true,
      get() { return this[key]?.f ?? null; },
      set(f) {
        if (this[key]) this[key].f = f; else {
          const h = { f, handleEvent: e => { if (typeof h.f === 'function' && h.f.call(this, e) === false) e.preventDefault(); } };
          Object.defineProperty(this, key, { value: h });
          this.addEventListener(name, h);
        }
      },
    });
  }
};
handlers(XMLHttpRequestEventTarget.prototype, EVENTS);
const STATES = ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'];
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  #state = 0; #method; #url; #async = true; #headers; #sent = false; #abort; #response; #bytes = null; #cache; #text = ''; #decoder; #type = ''; #timeout = 0; #mime; #id = 0; #error = false; #credentials = false;
  /** Bytes of the body that is on its way. */
  #uploading = 0;
  upload = new XMLHttpRequestUpload();
  open(method, url, async = true, user, password) {
    this.#cancel();
    url = new URL(url, base());
    if (user != null) url.username = user;
    if (password != null) url.password = password;
    this.#method = /^(get|post|put|delete|head|options)$/i.test(method) ? method.toUpperCase() : String(method);
    this.#url = url.href; this.#async = !!async; this.#headers = new Headers(); this.#sent = false; this.#error = false;
    this.#clear();
    if (this.#state !== 1) this.#set(1);
  }
  #clear() { this.#response = undefined; this.#bytes = null; this.#cache = undefined; this.#text = ''; this.#decoder = undefined; }
  #cancel() { this.#id++; this.#abort?.abort(); this.#abort = undefined; }
  #set(state) { this.#state = state; this.dispatchEvent(new Event('readystatechange')); }
  #check() { if (this.#state !== 1 || this.#sent) throw new DOMException('The object\'s state must be OPENED.', 'InvalidStateError'); }
  setRequestHeader(name, value) { this.#check(); this.#headers.append(name, value); }
  get withCredentials() { return this.#credentials; }
  set withCredentials(v) {
    if (this.#state > 1 || this.#sent) throw new DOMException('The value may only be set before the request is sent.', 'InvalidStateError');
    this.#credentials = !!v;
  }
  #early() { if (this.#state > 2) throw new DOMException('The response is loading or done.', 'InvalidStateError'); }
  overrideMimeType(type) { this.#early(); this.#mime = String(type); }
  #progress(target, type, loaded = 0, total = 0) { target.dispatchEvent(new ProgressEvent(type, { lengthComputable: total > 0, loaded, total })); }
  #fail(type) {
    this.#sent = false; this.#error = true;
    this.#clear();
    this.#set(4);
    const uploading = this.#uploading;
    this.#uploading = 0;
    if (uploading) for (const e of [type, 'loadend']) this.#progress(this.upload, e);
    this.#progress(this, type); this.#progress(this, 'loadend');
  }
  send(body = null) {
    this.#check();
    this.#sent = true;
    if (this.#method === 'GET' || this.#method === 'HEAD') body = null;
    if (globalThis.Document && body instanceof Document) { body = body.documentElement.outerHTML; if (!this.#headers.has('content-type')) this.#headers.set('content-type', 'text/html;charset=UTF-8'); }
    let bytes = null, type;
    if (body !== null) [bytes, type] = node.extract(body);
    if (type && !this.#headers.has('content-type')) this.#headers.set('content-type', type);
    if (!this.#async) return this.#sync(bytes);
    this.#run(bytes, this.#id);
  }
  #sync(body) {
    const w = watch('XHR', this.#url, this.#method, this.#headers, body !== null);
    introduce(this.#headers, this.#url, this.#method);
    const [status, statusText, headers, url, bytes] = native.request(this.#method, this.#url, [...this.#headers].flat(), body, this.#credentials || new URL(this.#url).origin === location.origin) ?? [];
    if (status === undefined) w?.failed('net::ERR_FAILED');
    if (status === undefined) { this.#error = true; this.#state = 4; throw new DOMException(`Failed to load '${this.#url}'.`, 'NetworkError'); }
    const h = new Headers();
    for (let i = 0; i < headers.length; i += 2) h.append(headers[i], headers[i + 1]);
    if (!h.has('content-type')) h.set('content-type', typeOf(url));
    this.#response = { status, statusText, headers: h, url };
    this.#bytes = bytes;
    this.#read(bytes, true);
    if (w) { w.answered(this.#response); w.data(bytes.length); w.done(bytes); }
    this.#set(4); this.#progress(this, 'load', bytes.length, bytes.length); this.#progress(this, 'loadend', bytes.length, bytes.length);
  }
  /** Adds to `responseText`. */
  #read(part, last) {
    if (this.#type !== '' && this.#type !== 'text') return;
    if (!this.#decoder) {
      const label = /charset=["']?([^\s;"']+)/i.exec(this.#contentType)?.[1] ?? 'utf-8';
      try { this.#decoder = new TextDecoder(label); } catch { this.#decoder = new TextDecoder(); }
    }
    this.#text += this.#decoder.decode(part, { stream: !last });
  }
  async #run(body, id) {
    const abort = this.#abort = new AbortController();
    const live = () => id === this.#id;
    let timer;
    if (this.#timeout) timer = setTimeout(() => { if (live()) { this.#cancel(); this.#fail('timeout'); } }, this.#timeout);
    const size = this.#uploading = body?.length ?? 0;
    this.#progress(this, 'loadstart');
    if (size && live()) this.#progress(this.upload, 'loadstart', 0, size);
    if (!live()) return clearTimeout(timer);
    try {
      const r = await load('XHR', this.#url, { method: this.#method, headers: this.#headers, body, signal: abort.signal, credentials: this.#credentials ? 'include' : 'same-origin' });
      if (!live()) return;
      this.#uploading = 0;
      if (size) for (const e of ['progress', 'load', 'loadend']) this.#progress(this.upload, e, size, size);
      this.#response = r;
      this.#set(2);
      const total = +r.headers.get('content-length') || 0, parts = [];
      let n = 0, last = 0;
      if (r.body && live()) for await (const part of r.body) {
        if (!live()) return;
        parts.push(part); n += part.length;
        this.#read(part);
        this.#set(3);
        if (!live()) return;
        if (performance.now() - last > 50) { last = performance.now(); this.#progress(this, 'progress', n, total); }
      }
      if (!live()) return;
      this.#bytes = bytesOf(new Blob(parts));
      this.#read(undefined, true);
      this.#progress(this, 'progress', n, total);
      this.#sent = false; this.#abort = undefined;
      this.#set(4); this.#progress(this, 'load', n, total); this.#progress(this, 'loadend', n, total);
    } catch {
      if (live()) { this.#cancel(); this.#fail('error'); }
    } finally { clearTimeout(timer); }
  }
  abort() {
    const active = this.#sent && this.#state > 0 && this.#state < 4;
    this.#cancel();
    if (active) this.#fail('abort');
    if (this.#state === 4) {
      this.#state = 0;
      this.#clear();
    }
  }
  get readyState() { return this.#state; }
  get status() { return this.#response?.status ?? 0; }
  get statusText() { return this.#response?.statusText ?? ''; }
  get responseURL() { return this.#response?.url.split('#')[0] ?? ''; }
  get responseType() { return this.#type; }
  set responseType(v) { this.#early(); if (['', 'text', 'json', 'blob', 'arraybuffer', 'document'].includes(v)) this.#type = v; }
  get timeout() { return this.#timeout; }
  set timeout(v) { this.#timeout = +v; }
  getResponseHeader(name) { return this.#state >= 2 ? this.#response?.headers.get(name) ?? null : null; }
  getAllResponseHeaders() { return this.#state >= 2 && this.#response ? [...this.#response.headers].map(([k, v]) => `${k}: ${v}\r\n`).join('') : ''; }
  get #contentType() { return this.#mime ?? this.#response?.headers.get('content-type') ?? ''; }
  get responseText() {
    if (this.#type !== '' && this.#type !== 'text') throw new DOMException('The value is only accessible if responseType is "" or "text".', 'InvalidStateError');
    return this.#text;
  }
  get response() {
    if (this.#type === '' || this.#type === 'text') return this.responseText;
    if (this.#state !== 4 || this.#bytes === null) return null;
    if (this.#cache !== undefined) return this.#cache;
    const text = () => new TextDecoder().decode(this.#bytes);
    switch (this.#type) {
      case 'json': try { this.#cache = JSON.parse(text()); } catch { this.#cache = null; } break;
      case 'blob': this.#cache = new Blob([this.#bytes], { type: this.#contentType }); break;
      case 'arraybuffer': this.#cache = this.#bytes.slice().buffer; break;
      case 'document': this.#cache = new DOMParser().parseFromString(text(), /xml/.test(this.#contentType) && !/html/.test(this.#contentType) ? 'text/xml' : 'text/html'); break;
    }
    return this.#cache;
  }
  get responseXML() {
    if (this.#type !== '' && this.#type !== 'document') throw new DOMException('The value is only accessible if responseType is "" or "document".', 'InvalidStateError');
    if (this.#type === 'document') return this.response;
    return this.#state === 4 && /xml/.test(this.#contentType) ? new DOMParser().parseFromString(this.responseText, 'text/xml') : null;
  }
}
STATES.forEach((k, i) => { for (const o of [XMLHttpRequest, XMLHttpRequest.prototype]) Object.defineProperty(o, k, { value: i, enumerable: true }); });
handlers(XMLHttpRequest.prototype, ['readystatechange']);
return { fetch, XMLHttpRequest, XMLHttpRequestUpload, XMLHttpRequestEventTarget };
