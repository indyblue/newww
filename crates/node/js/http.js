'use strict';
const { Buffer } = require('buffer');
const process = require('process');
const n = native('http');
const net = require('net');
const EE = require('events');
const { Readable, Writable } = require('stream');
const { codedError, invalidArgType, invalidArgValue, checkBoolean, checkFunction, checkInteger, checkNumber, checkObject, checkString } = require('internal/errors');
const { nextTick } = native('timers');
function inherit(C, Base) {
  Object.setPrototypeOf(C.prototype, Base.prototype);
  Object.setPrototypeOf(C, Base);
}
const STATUS_CODES = require('internal/status_codes');
const METHODS = n.methods();
const warnBare = (name) => require('util').deprecate(() => {}, `Instantiating ${name} without the 'new' keyword has been deprecated.`, 'DEP0195')();
const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const EMPTY = new Uint8Array(0);
const reset = (message) => codedError(Error, 'ECONNRESET', message);
/** What a response that is cut off fails with. */
const aborted = (cause) => (cause ? Object.defineProperty(reset('aborted'), 'cause', { value: cause, writable: true, enumerable: false, configurable: true }) : reset('aborted'));
/** Any duplex stream may stand in for a socket. */
const endSocket = (s) => { if (s.destroySoon) s.destroySoon(); else s.end(); };
const parseError = ([code, reason, bytesParsed], rawPacket) => codedError(Error, code, `Parse Error: ${reason}`, { reason, bytesParsed, rawPacket });
/** What `--max-http-header-size` says. */
const maxHeaderSize = +(process.execArgv.findLast((a) => a.startsWith('--max-http-header-size='))?.split('=')[1] ?? 16384);
/** Too many headers. A limit of 0 is none. */
const overflow = (limit, raw) => limit !== 0 && raw.length > (limit ?? 1000) * 2 && ['HPE_HEADER_OVERFLOW', 'Header overflow', 0];
/** Headers given as `[name, value, ...]`, `[[name, value], ...]` or an object, as pairs. */
function pairs(headers) {
  if (!Array.isArray(headers)) return Object.entries(headers);
  if (Array.isArray(headers[0])) return headers;
  if (headers.length % 2) throw invalidArgValue('headers', headers);
  return headers.flatMap((k, i) => (i % 2 ? [] : [[k, headers[i + 1]]]));
}

// ---------------------------------------------------------------- IncomingMessage

/** Headers of which only the first counts. Others are joined with a comma. */
const SINGLE = new Set('age authorization content-length content-type etag expires from host if-modified-since if-unmodified-since last-modified location max-forwards proxy-authorization referer retry-after server user-agent'.split(' '));
function addHeader(out, name, v, join) {
  const k = name.toLowerCase();
  if (k === 'set-cookie') (out[k] ??= []).push(v);
  else if (out[k] === undefined) out[k] = v;
  else if (join || !SINGLE.has(k)) out[k] += (k === 'cookie' ? '; ' : ', ') + v;
}
function merge(raw, join) {
  const out = { __proto__: null };
  for (let i = 0; i < raw.length; i += 2) addHeader(out, raw[i], raw[i + 1], join);
  return out;
}
function distinct(raw) {
  const out = { __proto__: null };
  for (let i = 0; i < raw.length; i += 2) (out[raw[i].toLowerCase()] ??= []).push(raw[i + 1]);
  return out;
}
const kAbort = Symbol('abort'), kHeaders = Symbol('headers'), kDistinct = Symbol('headersDistinct'), kTrailers = Symbol('trailers'), kTrailersDistinct = Symbol('trailersDistinct');
function IncomingMessage(socket) {
  if (!(this instanceof IncomingMessage)) { warnBare('IncomingMessage'); return new IncomingMessage(socket); }
  Readable.call(this, { highWaterMark: socket?.readableHighWaterMark });
  this.socket = socket;
  this.httpVersion = null;
  this.httpVersionMajor = this.httpVersionMinor = null;
  this.complete = false;
  this.aborted = false;
  this.upgrade = null;
  this.url = '';
  this.method = null;
  this.statusCode = null;
  this.statusMessage = null;
  this.rawHeaders = [];
  this.rawTrailers = [];
  this.joinDuplicateHeaders = false;
  this[kHeaders] = this[kDistinct] = this[kTrailers] = this[kTrailersDistinct] = null;
}
inherit(IncomingMessage, Readable);
const lazy = (key, make) => ({ configurable: true, enumerable: true, get() { return (this[key] ??= make(this)); }, set(v) { this[key] = v; } });
Object.defineProperties(IncomingMessage.prototype, {
  connection: { configurable: true, get() { return this.socket; }, set(v) { this.socket = v; } },
  headers: lazy(kHeaders, (m) => merge(m.rawHeaders, m.joinDuplicateHeaders)),
  headersDistinct: lazy(kDistinct, (m) => distinct(m.rawHeaders)),
  trailers: lazy(kTrailers, (m) => merge(m.rawTrailers, m.joinDuplicateHeaders)),
  trailersDistinct: lazy(kTrailersDistinct, (m) => distinct(m.rawTrailers)),
  /** Tells work for this message that nobody waits for it any more. */
  signal: {
    configurable: true,
    get() {
      if (!this[kAbort]) { this[kAbort] = new AbortController(); if (this.aborted) this._giveUp(); }
      return this[kAbort].signal;
    },
  },
});
Object.assign(IncomingMessage.prototype, {
  _read() { this._consumed = true; if (this._paused) { this._paused = false; this.socket?.resume(); } },
  _addHeaderLine(name, value, out) { addHeader(out, name, value, this.joinDuplicateHeaders); },
  _addHeaderLines(list, n) { for (let i = 0; i < n; i += 2) this._addHeaderLine(list[i], list[i + 1], this.complete ? this.trailers : this.headers); },
  _giveUp() { this[kAbort]?.abort(); },
  _head([method, url, status, minor, raw, , upgrade]) {
    this.upgrade = upgrade;
    this.httpVersionMajor = 1;
    this.httpVersionMinor = minor;
    this.httpVersion = `1.${minor}`;
    this.rawHeaders = raw;
    if (method) { this.method = method; this.url = url; } else { this.statusCode = status; this.statusMessage = url; }
  },
  _body(b) {
    if (this.destroyed || this._readableState.ended) return;
    if (!this.push(Buffer.from(b.buffer))) { this._paused = true; this.socket.pause(); }
  },
  _end(trailers) {
    this.complete = true;
    this.rawTrailers = trailers;
    if (!this._readableState.ended) this.push(null);
  },
  _destroy(e, cb) {
    if (!this.readableEnded || !this.complete) {
      this.aborted = true;
      this._giveUp();
      this.emit('aborted');
    }
    // A complete message leaves the connection usable.
    if (this.socket && !this.socket.destroyed && this.aborted && !this.complete) this.socket.destroy(e);
    if (e && this.listenerCount('error') === 0) e = null;
    nextTick(cb, e);
  },
  setTimeout(ms, cb) {
    if (cb) this.on('timeout', cb);
    // On a server it is told by whoever serves the connection.
    this.socket.setTimeout(ms, this.req ? () => this.emit('timeout') : undefined);
    return this;
  },
  _dump() {
    if (this._dumped) return;
    this._dumped = true;
    // What is there already would go to them.
    this.removeAllListeners('data');
    this.resume();
  },
});

// ---------------------------------------------------------------- OutgoingMessage

function validateHeaderName(name, label) {
  if (typeof name !== 'string' || !TOKEN.test(name)) throw codedError(TypeError, 'ERR_INVALID_HTTP_TOKEN', `${label || 'Header name'} must be a valid HTTP token ["${name}"]`);
}
function validateHeaderValue(name, v) {
  if (v === undefined) throw codedError(TypeError, 'ERR_HTTP_INVALID_HEADER_VALUE', `Invalid value "undefined" for header "${name}"`);
  for (const x of Array.isArray(v) ? v : [v]) if (/[^\t\x20-\x7e\x80-\xff]/.test(x)) throw codedError(TypeError, 'ERR_INVALID_CHAR', `Invalid character in header content ["${name}"]`);
}
const passes = (check, ...args) => { try { check(...args); return true; } catch { return false; } };
/** `relaxed` forbids only what could end the header, as `fetch` does. */
function isValidHeaderValue(v, options) {
  if (options === undefined) return passes(validateHeaderValue, '', v);
  checkObject(options, 'options');
  const { httpValidation = 'strict' } = options;
  if (httpValidation !== 'strict' && httpValidation !== 'relaxed') throw invalidArgValue('options.httpValidation', httpValidation, "must be one of: 'strict', 'relaxed'");
  return httpValidation === 'relaxed' ? v !== undefined && !/[^\x01-\x09\x0b\x0c\x0e-\xff]/.test(v) : passes(validateHeaderValue, '', v);
}
/** Lists are copied, so that later changes to the caller's own do nothing. */
const ownValue = (v) => (Array.isArray(v) ? [...v] : v);
const sent = (what) => codedError(Error, 'ERR_HTTP_HEADERS_SENT', `Cannot ${what} headers after they are sent to the client`);
let dateCache;
function utcDate() {
  if (!dateCache) {
    dateCache = new Date().toUTCString();
    setTimeout(() => { dateCache = undefined; }, 1000 - (Date.now() % 1000)).unref();
  }
  return dateCache;
}
const hasToken = (v, t) => v.toLowerCase().split(',').some((x) => x.trim() === t);

function OutgoingMessage(options) {
  if (!(this instanceof OutgoingMessage)) { warnBare('OutgoingMessage'); return new OutgoingMessage(options); }
  Writable.call(this, { highWaterMark: options?.highWaterMark, autoDestroy: this._ownsClose !== true });
  this._fields = new Map();
  this._header = null;
  this._headSent = false;
  this._contentLength = null;
  this._hasBody = true;
  this._trailer = '';
  this._inflight = 0;
  this._idle = null;
  this._waiting = null;
  this._left = null;
  this._last = false;
  this.chunkedEncoding = false;
  this.shouldKeepAlive = true;
  this.useChunkedEncodingByDefault = true;
  this.sendDate = false;
  this.strictContentLength = false;
  this.socket = null;
}
inherit(OutgoingMessage, Writable);
Object.assign(OutgoingMessage.prototype, {
  setHeader(name, value) {
    if (this._header) throw sent('set');
    validateHeaderName(name);
    validateHeaderValue(name, value);
    this._fields.set(name.toLowerCase(), [name, ownValue(value)]);
    return this;
  },
  setHeaders(h) {
    if (this._header) throw sent('set');
    if (!h || typeof h !== 'object' || Array.isArray(h) || typeof h[Symbol.iterator] !== 'function') throw invalidArgType('headers', ['Headers', 'Map'], h);
    const cookies = [];
    for (const [k, v] of h) if (k === 'set-cookie') cookies.push(...[].concat(v)); else this.setHeader(k, v);
    if (cookies.length) this.setHeader('set-cookie', cookies);
    return this;
  },
  appendHeader(name, value) {
    if (this._header) throw sent('append');
    validateHeaderName(name);
    validateHeaderValue(name, value);
    const old = this._fields.get(name.toLowerCase());
    if (old) old[1] = [].concat(old[1], value); else this._fields.set(name.toLowerCase(), [name, ownValue(value)]);
    return this;
  },
  getHeader(name) { checkString(name, 'name'); return this._fields.get(name.toLowerCase())?.[1]; },
  getHeaders() { const o = { __proto__: null }; for (const [k, [, v]] of this._fields) o[k] = v; return o; },
  // In the order that the keys of an object have.
  getHeaderNames() { return Object.keys(this.getHeaders()); },
  getRawHeaderNames() { return this.getHeaderNames().map((k) => this._fields.get(k)[0]); },
  hasHeader(name) { checkString(name, 'name'); return this._fields.has(name.toLowerCase()); },
  removeHeader(name) {
    checkString(name, 'name');
    if (this._header) throw sent('remove');
    name = name.toLowerCase();
    this._fields.delete(name);
    if (name === 'date') this.sendDate = false;
    if (name === 'connection') this._removedConnection = true;
    if (name === 'content-length') this._removedLength = true;
    if (name === 'transfer-encoding') this._removedChunks = true;
  },
  addTrailers(h) {
    for (const [k, v] of Array.isArray(h) ? h : Object.entries(h)) {
      validateHeaderName(k);
      validateHeaderValue(k, v);
      for (const x of Array.isArray(v) ? this._unique?.has(k.toLowerCase()) ? [v.join('; ')] : v : [v]) this._trailer += `${k}: ${x}\r\n`;
    }
  },
  /** Decides on framing and connection, and makes the text of the head. */
  _storeHeader(first, fields) {
    let out = first, framing = '', connection, length, te, date = false, keepAlive = false, trailer = false;
    const add = (k, v) => { out += `${k}: ${v}\r\n`; };
    for (const [name, value] of fields) {
      validateHeaderName(name);
      validateHeaderValue(name, value);
      const k = name.toLowerCase();
      if (k === 'connection') connection = String(value);
      else if (k === 'content-length') { length = +value; if (te !== undefined) continue; }
      else if (k === 'transfer-encoding') te = String(value);
      else if (k === 'date') date = true;
      else if (k === 'keep-alive') keepAlive = true;
      else if (k === 'trailer') trailer = true;
      if (Array.isArray(value) && k !== 'cookie' && !this._unique?.has(k)) for (const v of value) add(name, v);
      else add(name, Array.isArray(value) ? value.join('; ') : value);
    }
    if (this.sendDate && !date) add('Date', utcDate());
    this.chunkedEncoding = te !== undefined && hasToken(te, 'chunked');
    // Without a body the client cannot tell where the answer ends.
    if (this.chunkedEncoding && !this._hasBody && this._noBody) { this.chunkedEncoding = false; this._last = true; }
    if (te === undefined && length === undefined) {
      if (!this._hasBody || this._noFraming) { /* nothing to say */ }
      else if (this._contentLength !== null && !this._removedLength && !this._trailer && (this._contentLength > 0 || this.useChunkedEncodingByDefault)) { length = this._contentLength; framing = `Content-Length: ${length}\r\n`; }
      else if (this._contentLength === 0 && this._isRequest) { /* no body, as is usual for the method */ }
      else if ((this.useChunkedEncodingByDefault || this._isRequest) && !this._removedChunks) { this.chunkedEncoding = true; framing = 'Transfer-Encoding: chunked\r\n'; }
      else this._last = true;
    }
    if (trailer && !this.chunkedEncoding) throw codedError(Error, 'ERR_HTTP_TRAILER_INVALID', 'Trailers are invalid with this transfer encoding');
    this._left = length ?? null;
    if (connection !== undefined) { if (hasToken(connection, 'close')) this._last = true; else this.shouldKeepAlive = true; }
    else if (this._removedConnection) this._last ||= !this.shouldKeepAlive;
    else {
      if (this.shouldKeepAlive && !this._last) {
        // Requests beyond the limit are refused, not left without an answer.
        add('Connection', this._lastAllowed ? 'close' : 'keep-alive');
        if (this._keepAliveTimeout && !keepAlive && !this._lastAllowed) add('Keep-Alive', `timeout=${Math.floor(this._keepAliveTimeout / 1000)}${this._maxRequests ? `, max=${this._maxRequests}` : ''}`);
      }
      else { this._last = true; add('Connection', 'close'); }
    }
    if (this._last) this.shouldKeepAlive = false;
    this._header = `${out}${framing}\r\n`;
  },
  flushHeaders() {
    if (!this._header) this._implicitHeader();
    this._sendHead(() => {});
  },
  _sendHead(cb) {
    if (this._headSent) { cb(); return; }
    this._withSocket(() => { if (this._headSent) cb(); else this._put(this._headBytes(), cb); });
  },
  _headBytes() { this._headSent = true; return Buffer.from(this._header ?? '', 'latin1'); },
  _withSocket(f) {
    if (this._waiting) { const g = this._waiting; this._waiting = () => { g(); f(); }; } else if (this.socket) f(); else this._waiting = f;
  },
  _put(b, cb) {
    const { socket } = this;
    if (socket.destroyed) { cb(); return; }
    this._inflight++;
    // What is written in one go is sent in one go.
    if (!this._corked && socket.cork) { this._corked = true; socket.cork(); nextTick(() => { this._corked = false; socket.uncork(); }); }
    const ok = socket.write(b, () => { if (--this._inflight === 0 && this._idle) { const f = this._idle; this._idle = null; f(); } });
    if (ok !== false || typeof socket.once !== 'function') { cb(); return; }
    const done = () => { socket.removeListener('drain', done); socket.removeListener('close', done); cb(); };
    socket.on('drain', done);
    socket.on('close', done);
  },
  _write(chunk, enc, cb) { this._writev([{ chunk }], cb); },
  _writev(list, cb) {
    if (!this._hasBody) { cb(); return; }
    this._withSocket(() => {
      const parts = [];
      let size = 0;
      if (!this._headSent) parts.push(this._headBytes());
      for (const { chunk } of list) size += chunk.length;
      if (size && this.chunkedEncoding) parts.push(Buffer.from(`${size.toString(16)}\r\n`, 'latin1'));
      if (size) for (const { chunk } of list) parts.push(chunk);
      if (size && this.chunkedEncoding) parts.push(CRLF);
      this._put(parts.length === 1 ? parts[0] : Buffer.concat(parts), cb);
    });
  },
  _final(cb) {
    this._withSocket(() => {
      const parts = [];
      if (!this._headSent) parts.push(this._headBytes());
      if (this.chunkedEncoding && this._hasBody) parts.push(Buffer.from(`0\r\n${this._trailer}\r\n`, 'latin1'));
      if (parts.length) this._put(Buffer.concat(parts), () => {});
      if (this._inflight === 0 || this.socket.destroyed) cb(); else this._idle = cb;
    });
  },
  _count(chunk, enc, last) {
    if (!this.strictContentLength || this._left === null) return;
    const left = this._left - (chunk == null ? 0 : typeof chunk === 'string' ? Buffer.byteLength(chunk, enc) : chunk.byteLength);
    if (left < 0 || (last && left > 0 && this._hasBody)) throw mismatch();
    this._left = left;
  },
  /** Unlike with other streams, writing too late is an error but not the end of the message. */
  _tooLate(cb) {
    const e = codedError(Error, 'ERR_STREAM_WRITE_AFTER_END', 'write after end');
    nextTick(() => { cb?.(e); if (!this.destroyed) this.emit('error', e); });
  },
  write(chunk, enc, cb) {
    if (typeof enc === 'function') { cb = enc; enc = undefined; }
    if (this.writableEnded && chunk != null) { this._tooLate(cb); return false; }
    if (chunk != null && !this._hasBody && this._strictBody) throw codedError(Error, 'ERR_HTTP_BODY_NOT_ALLOWED', 'Adding content for this request method or response status is not allowed.');
    if (!this._header && !this.writableEnded && !this.destroyed && chunk != null) this._implicitHeader();
    this._count(chunk, enc);
    return Writable.prototype.write.call(this, chunk, enc, cb);
  },
  end(chunk, enc, cb) {
    if (typeof chunk === 'function') { cb = chunk; chunk = enc = undefined; } else if (typeof enc === 'function') { cb = enc; enc = undefined; }
    if (chunk != null && typeof chunk !== 'string' && !ArrayBuffer.isView(chunk)) throw invalidArgType('chunk', ['string', 'Buffer', 'Uint8Array'], chunk);
    if (this.writableEnded && chunk != null) { this._tooLate(cb); return this; }
    if (chunk != null && !this._hasBody && this._strictBody) this.write(chunk, enc);
    if (!this._header && !this.writableEnded && !this.destroyed) {
      this._contentLength = chunk == null ? 0 : typeof chunk === 'string' ? Buffer.byteLength(chunk, enc) : chunk.byteLength;
      this._implicitHeader();
    }
    if (!this.writableEnded) this._count(chunk, enc, true);
    // Not `write`, which others may have replaced to get at the body.
    if (chunk != null && chunk.length === 0) chunk = undefined;
    return Writable.prototype.end.call(this, chunk, enc, cb);
  },
  _setSocket(socket) {
    this.socket = socket;
    const f = this._waiting;
    this._waiting = null;
    f?.();
  },
  setTimeout(ms, cb) {
    if (cb) this.on('timeout', cb);
    if (this.socket) this.socket.setTimeout(ms); else this.once('socket', (s) => s.setTimeout(ms));
    return this;
  },
  // The error is one of the connection. Here it can only be asked for, with `errored`.
  _destroy(e, cb) { cb(); },
  [EE.captureRejectionSymbol](e) { this.destroy(e); },
  _implicitHeader() { throw codedError(Error, 'ERR_METHOD_NOT_IMPLEMENTED', 'The _implicitHeader() method is not implemented'); },
  pipe() { this.emit('error', codedError(Error, 'ERR_STREAM_CANNOT_PIPE', 'Cannot pipe, not readable')); },
});
const CRLF = Buffer.from('\r\n');

const mismatch = () => codedError(Error, 'ERR_HTTP_CONTENT_LENGTH_MISMATCH', "Response body's content-length is not equal to the given content-length");
Object.defineProperties(OutgoingMessage.prototype, {
  headersSent: { configurable: true, enumerable: true, get() { return !!this._header; } },
  finished: { configurable: true, get() { return this.writableEnded; }, set() {} },
  /** Always, as it has been from the start. `writableEnded` tells more. */
  writable: { configurable: true, get() { return true; }, set() {} },
  outputSize: { configurable: true, get() { return this.writableLength; } },
  connection: { configurable: true, get() { return this.socket; }, set(v) { this.socket = v; } },
});

// ---------------------------------------------------------------- server side

function ServerResponse(req, options) {
  if (!(this instanceof ServerResponse)) { warnBare('ServerResponse'); return new ServerResponse(req, options); }
  OutgoingMessage.call(this, options);
  this.req = req;
  this.statusCode = 200;
  this.statusMessage = undefined;
  this.sendDate = true;
  if (req.method === 'HEAD') this._hasBody = false;
  if (req.httpVersionMajor < 1 || (req.httpVersionMajor === 1 && req.httpVersionMinor < 1)) { this.useChunkedEncodingByDefault = false; this.shouldKeepAlive = false; }
}
inherit(ServerResponse, OutgoingMessage);
Object.assign(ServerResponse.prototype, {
  _implicitHeader() { this.writeHead(this.statusCode); },
  writeHead(status, reason, headers) {
    if (this._header) throw sent('write');
    const code = status | 0;
    if (code < 100 || code > 999) throw codedError(RangeError, 'ERR_HTTP_INVALID_STATUS_CODE', require('util').format('Invalid status code: %s', status));
    if (typeof reason === 'string') this.statusMessage = reason; else { headers ??= reason; this.statusMessage ||= STATUS_CODES[code] ?? 'unknown'; }
    this.statusCode = code;
    if (/[^\t\x20-\x7e\x80-\xff]/.test(this.statusMessage)) throw codedError(TypeError, 'ERR_INVALID_CHAR', 'Invalid character in statusMessage');
    let fields = [...this._fields.values()];
    if (headers) {
      const list = pairs(headers);
      if (this._fields.size) {
        // An array may name a header more than once.
        const array = Array.isArray(headers);
        if (array) for (const [k] of list) this._fields.delete(String(k).toLowerCase());
        for (const [k, v] of list) if (k) this[array ? 'appendHeader' : 'setHeader'](k, v);
        fields = [...this._fields.values()];
      } else fields = list;
    }
    this._noBody = code === 204 || code === 304 || code < 200;
    if (this._noBody) this._hasBody = false;
    if (this._server?._closing) this.shouldKeepAlive = false;
    this._storeHeader(`HTTP/1.1 ${code} ${this.statusMessage}\r\n`, fields);
    return this;
  },
  writeHeader(...args) { return this.writeHead(...args); },
  assignSocket(socket) {
    if (socket._httpMessage) throw codedError(Error, 'ERR_HTTP_SOCKET_ASSIGNED', 'Socket already assigned');
    socket._httpMessage = this;
    this._setSocket(socket);
  },
  detachSocket(socket) { if (socket._httpMessage === this) socket._httpMessage = null; this.socket = null; },

  _interim(text) { this._withSocket(() => { if (!this.socket.destroyed) this.socket.write(text, 'latin1'); }); },
  writeContinue(cb) { this._interim('HTTP/1.1 100 Continue\r\n\r\n'); if (cb) nextTick(cb); },
  writeProcessing(cb) { this.writeInformation(102, cb); },
  writeInformation(status, headers, cb) {
    if (typeof headers === 'function') { cb = headers; headers = undefined; }
    if (this._header) throw sent('write');
    checkInteger(status, 'statusCode', 100, 199);
    // This one ends the conversation in HTTP.
    if (status === 101) throw codedError(RangeError, 'ERR_HTTP_INVALID_STATUS_CODE', `Invalid status code: ${status}`);
    let out = `HTTP/1.1 ${status} ${STATUS_CODES[status] ?? 'Information'}\r\n`;
    for (const [k, v] of pairs(headers ?? {})) { validateHeaderName(k); validateHeaderValue(k, v); for (const x of [].concat(v)) out += `${k}: ${x}\r\n`; }
    this._interim(`${out}\r\n`);
    if (cb) nextTick(cb);
  },
  writeEarlyHints(hints, cb) {
    checkObject(hints, 'hints');
    if (hints.link == null) return;
    const links = [].concat(hints.link);
    if (links.length === 0) return;
    for (const l of links) if (typeof l !== 'string' || !/^<[^>\r\n]*>(?:[ \t]*;[ \t]*[^;"\s]+(?:=(")?[^;"\s]*\1)?)*$/.test(l)) throw invalidArgValue('hints', l, 'must be an array or string of format "</styles.css>; rel=preload; as=style"');
    const { link, ...others } = hints;
    this.writeInformation(103, { Link: links.join(', '), ...others }, cb);
  },
  _destroy(e, cb) {
    // Given up halfway, the connection cannot be used again.
    if (!this.writableFinished && this.socket && !this.socket.destroyed) this.socket.destroy(e);
    cb();
  },
});

function setup(server, options, listener) {
  const { requestTimeout = 300000, headersTimeout = Math.min(60000, requestTimeout || 60000), keepAliveTimeout = 65000, connectionsCheckingInterval = 30000, maxHeaderSize, insecureHTTPParser } = options;
  for (const [k, v] of Object.entries({ requestTimeout, headersTimeout, keepAliveTimeout, connectionsCheckingInterval })) checkInteger(v, k, 0);
  if (maxHeaderSize !== undefined) checkInteger(maxHeaderSize, 'maxHeaderSize', 0);
  if (insecureHTTPParser !== undefined) checkBoolean(insecureHTTPParser, 'options.insecureHTTPParser');
  if (requestTimeout > 0 && headersTimeout > requestTimeout) throw codedError(RangeError, 'ERR_OUT_OF_RANGE', `The value of "headersTimeout" is out of range. It must be <= requestTimeout. Received ${headersTimeout}`);
  Object.assign(server, { timeout: 0, keepAliveTimeout, headersTimeout, requestTimeout, maxHeadersCount: null, maxRequestsPerSocket: 0, _http: options, _open: new Set() });
  if (listener) server.on('request', listener);
  server.on('listening', () => {
    const checks = setInterval(() => { const now = Date.now(); for (const c of server._open) c.check(now); }, connectionsCheckingInterval).unref();
    server.once('close', () => clearInterval(checks));
  });
}
function Server(options, listener) {
  if (!(this instanceof Server)) { warnBare('Server'); return new Server(options, listener); }
  if (typeof options === 'function') { listener = options; options = {}; }
  if (options == null) options = {}; else checkObject(options, 'options');
  net.Server.call(this, { ...options, allowHalfOpen: true, noDelay: options.noDelay ?? true });
  setup(this, options, listener);
  this.on('connection', serve);
}
inherit(Server, net.Server);
const serverMethods = {
  setTimeout(ms, cb) { this.timeout = ms; if (cb) this.on('timeout', cb); return this; },
  closeAllConnections() { for (const c of this._open) c.socket.destroy(); },
  closeIdleConnections() { for (const c of this._open) if (!c.res && !c.started) c.socket.destroy(); },
  /** An `async` handler has failed: whoever waits gets an answer. */
  [EE.captureRejectionSymbol](e, event, ...args) {
    const res = args[1];
    if (event !== 'request' || !res) { net.Server.prototype[EE.captureRejectionSymbol].call(this, e, event, ...args); return; }
    if (res.headersSent || res.writableEnded) { res.destroy(); return; }
    for (const name of res.getHeaderNames()) res.removeHeader(name);
    res.statusCode = 500;
    res.end(STATUS_CODES[500]);
  },
};
Object.assign(Server.prototype, serverMethods, {
  close(cb) { net.Server.prototype.close.call(this, cb); this.closeIdleConnections(); return this; },
});

/** Speaks HTTP on a connection. Requests on it are answered one after another. */
function serve(socket) {
  const server = this, parser = n.parser(true, server._http.maxHeaderSize || maxHeaderSize, !!server._http.insecureHTTPParser), c = { socket, res: null, started: false, check };
  // Events of the parser, of which those before `at` have been dealt with.
  let events = [], at = 0;
  const more = () => at < events.length;
  // `since` is when the request that is coming in began, or 0.
  let req = null, idle = null, detached = false, over = false, failed = false, since = Date.now(), count = 0;
  server._open.add(c);
  socket.parser = parser;
  const feed = (b) => { events = events.slice(at).concat(n.feed(parser, b)); at = 0; drain(b); };
  const onTimeout = () => {
    const taken = (req && !req.complete && req.emit('timeout', socket)) | (c.res && c.res.emit('timeout', socket)) | server.emit('timeout', socket);
    if (!taken) socket.destroy();
  };
  if (server.timeout) socket.setTimeout?.(server.timeout);
  /** Requests may not take for ever to arrive. */
  function check(now) {
    const { requestTimeout, headersTimeout } = server, inBody = req && !req.complete;
    if (!since || (c.res && !inBody)) return;
    if ((requestTimeout && now - since > requestTimeout) || (!inBody && headersTimeout && now - since > headersTimeout)) refuse(codedError(Error, 'ERR_HTTP_REQUEST_TIMEOUT', 'Request timeout'));
  }
  const onData = (b) => { c.started = true; since ||= Date.now(); clearTimeout(idle); feed(b); };
  const onEnd = () => {
    over = true;
    if (!failed) events = events.slice(at).concat(n.finish(parser));
    at = 0;
    drain();
    // A client that hangs up without waiting is taken to be gone, unless the server says otherwise.
    if (!more() && (!c.res || !server.httpAllowHalfOpen)) socket.end();
  };
  const onError = (e) => { if (server.listenerCount('clientError') > 0) server.emit('clientError', e, socket); else socket.destroy(e); };
  const onClose = () => {
    server._open.delete(c);
    clearTimeout(idle);
    if (req && (c.res || !req.complete)) req.destroy(reset('aborted'));
    if (c.res) { req._giveUp(); c.res.destroyed || c.res.destroy(); c.res = null; }
  };
  const listeners = [['data', onData], ['end', onEnd], ['error', onError], ['close', onClose], ['timeout', onTimeout]];
  for (const [ev, f] of listeners) socket.on(ev, f);
  socket.setEncoding = () => { throw codedError(Error, 'ERR_HTTP_SOCKET_ENCODING', 'Changing the socket encoding is not allowed per RFC7230 Section 3.'); };

  function detach() {
    detached = true;
    socket.parser = null;
    delete socket.setEncoding;
    server._open.delete(c);
    for (const [ev, f] of listeners) socket.removeListener(ev, f);
    socket.setTimeout?.(0);
    socket.pause();
    socket._readableState.flowing = null;
    socket._readableState.paused = null;
  }
  function refuse(e) {
    failed = true;
    events = [];
    at = 0;
    if (server.listenerCount('clientError') > 0) { server.emit('clientError', e, socket); return; }
    if (socket.writable && !c.res?.headersSent) {
      const status = { HPE_HEADER_OVERFLOW: 431, HPE_CHUNK_EXTENSIONS_OVERFLOW: 413, ERR_HTTP_REQUEST_TIMEOUT: 408 }[e.code] ?? 400;
      socket.end(`HTTP/1.1 ${status} ${STATUS_CODES[status]}\r\nConnection: close\r\n\r\n`, () => socket.destroy(e));
    } else endSocket(socket);
  }
  function drain(input) {
    while (at < events.length && !detached && !socket.destroyed) {
      const kind = events[at], v = events[at + 1];
      // The next request has to wait for the answer to this one.
      if (kind === 0 && c.res) { socket.pause(); return; }
      at += 2;
      const tooMany = kind === 0 && overflow(server.maxHeadersCount, v[4]);
      if (tooMany) refuse(parseError(tooMany, input));
      else if (kind === 0) start(v);
      else if (kind === 1) req._body(v);
      else if (kind === 2) { since = 0; req._end(v); } else if (kind === 4) refuse(parseError(v, input));
    }
  }
  function start(h) {
    c.started = true;
    since ||= Date.now();
    const [, , , minor, , keepAlive, upgrade] = h;
    req = new (server._http.IncomingMessage ?? IncomingMessage)(socket);
    req.joinDuplicateHeaders = !!server._http.joinDuplicateHeaders;
    req._head(h);
    if (upgrade) {
      const event = req.method === 'CONNECT' ? 'connect' : 'upgrade', wanted = server.listenerCount(event) > 0;
      req.upgrade = event === 'connect' ? wanted : server._http.shouldUpgradeCallback?.(req) ?? wanted;
      if (req.upgrade && !wanted) { socket.destroy(); return; }
      if (req.upgrade) {
        detach();
        const rest = n.detach(parser);
        req._end([]);
        server.emit(event, req, socket, rest.length ? Buffer.from(rest[1].buffer) : Buffer.alloc(0));
        return;
      }
      if (event === 'connect') { socket.destroy(); return; }
      // Nobody wants it, so it is a request like any other.
      nextTick(() => { if (!socket.destroyed) feed(EMPTY); });
    }
    const res = new (server._http.ServerResponse ?? ServerResponse)(req, { highWaterMark: socket.writableHighWaterMark });
    c.res = res;
    const max = server.maxRequestsPerSocket;
    count++;
    res.shouldKeepAlive = keepAlive;
    res._server = server;
    res._lastAllowed = max > 0 && count >= max;
    res._keepAliveTimeout = server.keepAliveTimeout;
    res._maxRequests = max;
    res._unique = server._http.uniqueHeaders && new Set(server._http.uniqueHeaders.map((x) => x.toLowerCase()));
    res._strictBody = !!server._http.rejectNonStandardBodyWrites;
    res.assignSocket(socket);
    res.on('finish', () => finish(res));
    if (minor === 1 && server._http.requireHostHeader !== false && req.headers.host === undefined) {
      res.writeHead(400, ['Connection', 'close']);
      res.end();
      return;
    }
    if (max > 0 && count > max) {
      server.emit('dropRequest', req, socket);
      res.writeHead(503);
      res.end();
      return;
    }
    const { expect } = req.headers;
    if (expect !== undefined && minor === 1) {
      if (/(?:^|\W)100-continue(?:$|\W)/i.test(expect)) {
        if (server.listenerCount('checkContinue') > 0) { server.emit('checkContinue', req, res); return; }
        res.writeContinue();
      } else if (server.listenerCount('checkExpectation') > 0) { server.emit('checkExpectation', req, res); return; }
      else { res.writeHead(417); res.end(); return; }
    }
    server.emit('request', req, res);
  }
  function finish(res) {
    if (c.res !== res) return;
    c.res = null;
    c.started = at < events.length;
    res.detachSocket(socket);
    // What the handler did not read has to go, to get to the next request.
    if (!req.readableEnded) { if (req._consumed) req.resume(); else req._dump(); }
    if (res._last || (over && !more()) || server._closing) { endSocket(socket); return; }
    if (server.timeout) socket.setTimeout?.(server.timeout);
    if (server.keepAliveTimeout && !c.started) idle = setTimeout(() => { if (!c.started) endSocket(socket); }, server.keepAliveTimeout + 1000).unref();
    nextTick(() => { if (!socket.destroyed && !detached) { drain(); if (!c.res) socket.resume(); } });
  }
}

// ---------------------------------------------------------------- Agent

function Agent(options) {
  if (!(this instanceof Agent)) { warnBare('Agent'); return new Agent(options); }
  EE.call(this);
  this.options = { __proto__: null, noDelay: true, path: null, ...options };
  this.defaultPort ??= 80;
  this.protocol ??= 'http:';
  this.requests = { __proto__: null };
  this.sockets = { __proto__: null };
  this.freeSockets = { __proto__: null };
  this.keepAlive = !!this.options.keepAlive;
  this.keepAliveMsecs = this.options.keepAliveMsecs || 1000;
  this.maxSockets = this.options.maxSockets || Infinity;
  this.maxFreeSockets = this.options.maxFreeSockets || 256;
  if (this.options.maxTotalSockets !== undefined) checkNumber(this.options.maxTotalSockets, 'maxTotalSockets', 1);
  this.maxTotalSockets = this.options.maxTotalSockets || Infinity;
  this.scheduling = this.options.scheduling || 'lifo';
  const buffer = this.options.agentKeepAliveTimeoutBuffer;
  /** How long before the server gives up an idle connection it is no longer used, for a request on its way. */
  this.agentKeepAliveTimeoutBuffer = buffer >= 0 && Number.isFinite(buffer) ? buffer : 1000;
  this.on('free', (socket, options) => {
    const name = this.getName(options), waiting = this.requests[name];
    if (socket.destroyed || !socket.writable) { socket.destroy(); return; }
    if (waiting?.length) {
      const req = waiting.shift();
      if (!waiting.length) delete this.requests[name];
      this._assign(req, socket);
      return;
    }
    const req = socket._httpMessage;
    if (!req?.shouldKeepAlive || !this.keepAlive || (this.freeSockets[name]?.length ?? 0) >= this.maxFreeSockets || !this.keepSocketAlive(socket)) { socket.destroy(); return; }
    drop(this.sockets, name, socket);
    socket._httpMessage = null;
    (this.freeSockets[name] ??= []).push(socket);
    this._next(options);
  });
}
inherit(Agent, EE);
function drop(table, name, socket) {
  const list = table[name], i = list?.indexOf(socket) ?? -1;
  if (i < 0) return false;
  list.splice(i, 1);
  if (!list.length) delete table[name];
  return true;
}
Object.assign(Agent.prototype, {
  createConnection(...args) { return net.connect(...args); },
  getName(o = {}) {
    let s = `${o.host || 'localhost'}:${o.port || ''}:${o.localAddress || ''}`;
    if (o.family === 4 || o.family === 6) s += `:${o.family}`;
    if (o.socketPath) s += `:${o.socketPath}`;
    return s;
  },
  addRequest(req, options, port, localAddress) {
    if (typeof options === 'string') options = { host: options, port, localAddress };
    options = { ...options, ...this.options };
    if (options.socketPath) options.path = options.socketPath;
    this._serverName(options, req);
    const name = this.getName(options), free = this.freeSockets[name];
    // Who checks the server in another way has to do so on a connection of its own.
    const fits = (s) => !s.destroyed && s._checkIdentity === options.checkServerIdentity;
    const socket = this.scheduling === 'fifo' ? free?.find(fits) : free?.findLast(fits);
    if (socket) {
      drop(this.freeSockets, name, socket);
      this.reuseSocket(socket, req);
      (this.sockets[name] ??= []).push(socket);
      this._assign(req, socket);
    } else if ((this.sockets[name]?.length ?? 0) < this.maxSockets && this._total() < this.maxTotalSockets) this._create(req, options);
    else { req._agentOptions = options; (this.requests[name] ??= []).push(req); }
  },
  _create(req, options) { this.createSocket(req, options, (e, socket) => { if (e) req.onSocket(null, e); else this._assign(req, socket); }); },
  _serverName(o, req) {
    if (o.servername || o.servername === '') return;
    let host = o.host;
    const h = String(req.getHeader?.('host') ?? '');
    if (h) host = h.startsWith('[') ? h.slice(1, h.indexOf(']')) : h.split(':', 1)[0];
    o.servername = host && !net.isIP(host) ? host : '';
  },
  createSocket(req, options, cb) {
    options = { ...options, ...this.options };
    if (options.socketPath) options.path = options.socketPath;
    this._serverName(options, req);
    const name = this.getName(options);
    options._agentKey = name;
    if (this.keepAlive) { options.keepAlive = true; options.keepAliveInitialDelay = this.keepAliveMsecs; }
    let called = false;
    const done = (e, s) => {
      if (called) return;
      called = true;
      if (e) { cb(e); return; }
      s._checkIdentity = options.checkServerIdentity;
      (this.sockets[name] ??= []).push(s);
      const onFree = () => this.emit('free', s, options);
      const onClose = () => this.removeSocket(s, options);
      const onTimeout = () => { if (Object.values(this.freeSockets).some((l) => l.includes(s))) s.destroy(); };
      const onRemove = () => { this.removeSocket(s, options); for (const [ev, f] of all) s.removeListener(ev, f); };
      const all = [['free', onFree], ['close', onClose], ['timeout', onTimeout], ['agentRemove', onRemove]];
      for (const [ev, f] of all) s.on(ev, f);
      cb(null, s);
    };
    const s = this.createConnection(options, done);
    if (s) done(null, s);
  },
  _assign(req, socket) { req.onSocket(socket); },
  removeSocket(socket, options) {
    const name = this.getName(options);
    drop(this.sockets, name, socket);
    drop(this.freeSockets, name, socket);
    this._next(options);
  },
  _total() { return Object.values(this.sockets).reduce((a, l) => a + l.length, 0); },
  /** Makes a connection for a waiting request, if there may be one more; the same server first. */
  _next(options) {
    const name = [this.getName(options), ...Object.keys(this.requests)].find((k) => this.requests[k] && (this.sockets[k]?.length ?? 0) < this.maxSockets);
    if (name === undefined || this._total() >= this.maxTotalSockets) return;
    const req = this.requests[name].shift();
    if (!this.requests[name].length) delete this.requests[name];
    this._create(req, req._agentOptions ?? options);
  },
  keepSocketAlive(socket) {
    socket.setKeepAlive?.(true, this.keepAliveMsecs);
    socket.unref?.();
    const own = this.options.timeout || 0, told = /^timeout=(\d+)/.exec(socket._httpMessage?.res?.headers['keep-alive'])?.[1];
    if (!told) { if (own) socket.setTimeout(own); return true; }
    const hint = told * 1000 - this.agentKeepAliveTimeoutBuffer;
    if (hint <= 0) return false;
    socket.setTimeout(own ? Math.min(own, hint) : hint);
    return true;
  },
  reuseSocket(socket, req) { req.reusedSocket = true; socket.setTimeout?.(0); socket.ref?.(); },
  destroy() { for (const t of [this.freeSockets, this.sockets]) for (const l of Object.values(t)) for (const s of [...l]) s.destroy(); },
});
Object.defineProperty(Agent.prototype, 'totalSocketCount', { configurable: true, get() { return [this.sockets, this.freeSockets].flatMap((t) => Object.values(t)).reduce((a, l) => a + l.length, 0); } });
Agent.defaultMaxSockets = Infinity;
let globalAgent = new Agent({ keepAlive: true, scheduling: 'lifo', timeout: 5000 });

// ---------------------------------------------------------------- client side

const ignore = () => {};

function ClientRequest(input, options, cb) {
  if (!(this instanceof ClientRequest)) { warnBare('ClientRequest'); return new ClientRequest(input, options, cb); }
  this._ownsClose = true;
  OutgoingMessage.call(this);
  if (typeof input === 'string' || input instanceof URL || (input?.href !== undefined && input.searchParams)) {
    input = require('url').urlToHttpOptions(typeof input === 'string' ? new URL(input) : input);
    // The path of a tunnel is a host and a port.
    if (options?.method === 'CONNECT') input.path = input.path.slice(1);
  } else { cb = options; options = input; input = null; }
  if (typeof options === 'function') { cb = options; options = null; }
  options = { __proto__: null, ...input, ...options };
  let { agent } = options;
  const fallback = options._defaultAgent ?? module.exports.globalAgent;
  if (agent === false) agent = new fallback.constructor();
  else if (agent == null) agent = typeof options.createConnection === 'function' ? null : fallback;
  else if (typeof agent.addRequest !== 'function') throw invalidArgType('options.agent', ['Agent-like Object', 'undefined', 'false'], agent);
  this.agent = agent;
  const protocol = options.protocol || fallback.protocol, expected = agent?.protocol || fallback.protocol;
  if (options.path) options.path = checkPath(String(options.path));
  if (protocol !== expected) throw codedError(TypeError, 'ERR_INVALID_PROTOCOL', `Protocol "${protocol}" not supported. Expected "${expected}"`);
  const defaultPort = options.defaultPort || agent?.defaultPort;
  options.port = options.port || defaultPort || 80;
  for (const k of ['hostname', 'host']) if (options[k] != null && typeof options[k] !== 'string') throw invalidArgType(`options.${k}`, ['string', 'undefined', 'null'], options[k]);
  const host = (options.host = options.hostname || options.host || 'localhost');
  if (options.method != null) checkString(options.method, 'options.method');
  this.method = (options.method || 'GET').toUpperCase();
  validateHeaderName(this.method, 'Method');
  this.path = options.path || '/';
  this.host = host;
  this.protocol = protocol;
  this.socketPath = options.socketPath;
  for (const k of ['timeout', 'maxHeaderSize']) if (options[k] !== undefined) checkNumber(options[k], k);
  if (options.insecureHTTPParser !== undefined) checkBoolean(options.insecureHTTPParser, 'options.insecureHTTPParser');
  this.timeout = options.timeout ?? agent?.options?.timeout;
  this.aborted = false;
  this.res = null;
  this.reusedSocket = false;
  this.maxHeadersCount = null;
  this._isRequest = true;
  this._agentKey = undefined;
  this._ended = false;
  this._released = false;
  this.useChunkedEncodingByDefault = !['GET', 'HEAD', 'DELETE', 'OPTIONS', 'TRACE', 'CONNECT'].includes(this.method);
  this.shouldKeepAlive = agent ? !!agent.keepAlive || (agent.maxSockets !== undefined && agent.maxSockets !== Infinity) : false;
  if (cb) { checkFunction(cb); this.once('response', cb); }
  this._joinDuplicates = !!options.joinDuplicateHeaders;
  this._maxHeaderSize = options.maxHeaderSize || maxHeaderSize;
  this._lenient = !!options.insecureHTTPParser;
  this._unique = options.uniqueHeaders && new Set(options.uniqueHeaders.map((x) => x.toLowerCase()));
  const defaults = options.setDefaultHeaders !== false;
  if (!defaults) this._removedConnection = this._removedLength = this._removedChunks = true;
  // An array is sent as it is, repeated names and all.
  const list = Array.isArray(options.headers) ? pairs(options.headers) : null;
  const given = !list && Object.keys(options.headers ?? {}).find((k) => k.toLowerCase() === 'host');
  if (given) checkString(options.headers[given], 'options.headers.host');
  if (list) for (const [k, v] of list) this.appendHeader(k, v);
  else if (options.headers) for (const k of Object.keys(options.headers)) this.setHeader(k, options.headers[k]);
  if (host && !list && !this.hasHeader('host') && (options.setHost === undefined ? defaults : options.setHost)) {
    let h = net.isIPv6(host) ? `[${host}]` : host;
    if (+options.port !== defaultPort) h += `:${options.port}`;
    // With CONNECT it is about the server behind the one that is asked.
    this.setHeader('Host', this.method === 'CONNECT' && options.path ? options.path : h);
  }
  if (options.auth && !list && !this.hasHeader('authorization')) this.setHeader('Authorization', `Basic ${Buffer.from(options.auth).toString('base64')}`);
  if (list) {
    // Sent before it is known whether there is a body.
    this._noFraming = !this.useChunkedEncodingByDefault;
    this._storeHeader(this._first(), list);
  }
  if (this.hasHeader('expect')) nextTick(() => { if (!this._header && !this.destroyed) this.flushHeaders(); });
  if (options.signal) require('stream').addAbortSignal(options.signal, this);
  if (options.timeout !== undefined) this.setTimeout(options.timeout);

  if (agent) agent.addRequest(this, options);
  else {
    let called = false;
    const done = (e, s) => { if (!called) { called = true; this.onSocket(s, e); } };
    if (options.socketPath) options.path = options.socketPath; else delete options.path;
    if (typeof options.createConnection === 'function') { const s = options.createConnection(options, done); if (s) done(null, s); } else done(null, net.connect(options));
  }
}
inherit(ClientRequest, OutgoingMessage);
function checkPath(path) {
  if (/[^\x21-\xff]/.test(path)) throw codedError(TypeError, 'ERR_UNESCAPED_CHARACTERS', 'Request path contains unescaped characters');
  return path;
}
Object.defineProperty(ClientRequest.prototype, 'path', { configurable: true, enumerable: true, get() { return this._path; }, set(v) { this._path = checkPath(String(v)); } });
Object.assign(ClientRequest.prototype, {
  _ownsClose: true,
  _first() { return `${this.method} ${this.path} HTTP/1.1\r\n`; },
  _implicitHeader() { this._storeHeader(this._first(), this._fields.values()); },
  onSocket(socket, e) {
    // It may fail before the request listens to it.
    if (socket && !socket.listeners('error').includes(ignore)) socket.on('error', ignore);
    nextTick(() => {
      if (this.destroyed || e) {
        if (socket) { if (this.agent && !e) { socket._httpMessage = this; socket.emit('free'); } else socket.destroy(e); }
        if (!this.destroyed) this.destroy(e);
        return;
      }
      if (socket.destroyed) { this.socket = socket; this.destroy(socket.errored ?? reset('socket hang up')); return; }
      this._attach(socket);
    });
  },
  _attach(socket) {
    const parser = n.parser(false, this._maxHeaderSize, this._lenient), req = this;
    let res = null, interim = false;
    const run = (events, input) => {
      for (let i = 0; i < events.length && !req._released && !socket.destroyed; i += 2) {
        const kind = events[i], v = events[i + 1];
        if (kind === 0) {
          const status = v[2], tooMany = overflow(req.maxHeadersCount, v[4]);
          if (tooMany) { fail(parseError(tooMany, input)); return; }
          interim = status >= 100 && status < 200 && status !== 101;
          if (interim) {
            if (status === 100) req.emit('continue');
            if (socket.destroyed) return;
            const headers = merge(v[4]);
            req.emit('information', { statusCode: status, statusMessage: v[1], httpVersion: `1.${v[3]}`, httpVersionMajor: 1, httpVersionMinor: v[3], headers, rawHeaders: v[4] });
            continue;
          }
          if (res) { socket.destroy(); return; }
          res = req.res = new IncomingMessage(socket);
          res.req = req;
          res.joinDuplicateHeaders = req._joinDuplicates;
          res._head(v);
          if (!v[5]) req.shouldKeepAlive = false;
          if (v[6]) { upgrade(); return; }
          res.once('end', () => release(res));
          res.once('close', () => release(res));
          if (!req.emit('response', res)) res._dump();
        } else if (kind === 1) res._body(v);
        else if (kind === 2) { if (interim) interim = false; else res._end(v); }
        else if (kind === 4) fail(parseError(v, input));
      }
    };
    const fail = (e) => {
      req._failed = true;
      for (const [ev, f] of listeners) if (ev !== 'close') socket.removeListener(ev, f);
      if (!res) req.destroy(e); else if (!res.complete) res.destroy(e); else if (!req.destroyed) req.emit('error', e);
      socket.destroy();
    };
    const onData = (b) => run(n.feed(parser, b, req.method), b);
    const onEnd = () => { run(n.finish(parser).filter((_, i, a) => a[i - (i % 2)] !== 4)); if (!req._released) onClose(); };
    const onError = (e) => { if (res && !res.complete) res.destroy(aborted(e)); if (!req.destroyed) req.destroy(e); };
    const onClose = () => {
      if (!res) { if (!req.destroyed) req.destroy(reset('socket hang up')); }
      else if (!res.complete) {
        // The response fails, not the request.
        socket.removeListener('error', onError);
        socket.on('error', ignore);
        res.destroy(reset('aborted'));
      } else if (!req._ended) release(res);
    };
    const onTimeout = () => { socket.removeListener('timeout', onTimeout); req.emit('timeout'); };
    this.timeoutCb = onTimeout;
    const listeners = [['data', onData], ['end', onEnd], ['error', onError], ['close', onClose], ['timeout', onTimeout]];
    const detach = () => {
      req._released = true;
      socket.parser = null;
      for (const [ev, f] of listeners) socket.removeListener(ev, f);
    };
    const close = () => { if (!req._ended) { req._ended = true; req.destroy(); } };
    function upgrade() {
      const event = req.method === 'CONNECT' ? 'connect' : 'upgrade', rest = n.detach(parser);
      detach();
      socket._httpMessage = null;
      socket.emit('agentRemove');
      req._ended = true;
      res._end([]);
      socket.setTimeout(0);
      if (req.listenerCount(event) === 0) { socket.destroy(); req.destroy(); return; }
      socket.pause();
      socket._readableState.flowing = null;
      socket._readableState.paused = null;
      req.emit(event, res, socket, rest.length ? Buffer.from(rest[1].buffer) : Buffer.alloc(0));
      req.destroy();
    }
    /** The response is over: the socket goes back to the agent, or away. */
    function release(res) {
      if (req._released) { close(); return; }
      if (res.complete && req.shouldKeepAlive && !socket.destroyed && socket.writable) {
        // The answer may come before the request is all sent.
        if (!req.writableFinished) { req.once('finish', () => release(res)); return; }
        detach();
        socket.setTimeout?.(0);
        // Notices when the server hangs up. Whatever else it says now belongs to no request.
        socket._pooled = true;
        socket.resume();
        socket.on('error', ignore);
        nextTick(() => socket.emit('free'));
        close();
        return;
      }
      detach();
      socket.on('error', ignore);
      if (res.complete) endSocket(socket); else socket.destroy();
      close();
    }
    socket.removeListener('error', ignore);
    socket._httpMessage = req;
    socket._pooled = false;
    socket.parser = parser;
    for (const [ev, f] of listeners) socket.on(ev, f);
    if (this.timeout) socket.setTimeout?.(this.timeout);
    this.socket = socket;
    this.emit('socket', socket);
    if (this.destroyed) return;
    this._setSocket(socket);
    socket.resume();
  },
  _destroy(e, cb) {
    const { socket } = this;
    if (!this._ended) {
      this._ended = true;
      if (this.res?.complete) { e = null; this.res._dump(); }
      else if (this.res) this.res.destroy(aborted(e));
      // Giving up before there is a connection is no error.
      else if (!this.aborted || socket) e ??= reset('socket hang up');
      if (socket && !socket.destroyed) socket.destroy(this._failed ? undefined : e);
    }
    cb(e);
  },
  destroy(e, cb) {
    if (this.destroyed) return this;
    return OutgoingMessage.prototype.destroy.call(this, e, cb);
  },
  abort() { if (this.aborted) return; this.aborted = true; nextTick(() => this.emit('abort')); this.destroy(); },
  setTimeout(ms, cb) {
    if (cb) this.once('timeout', cb);
    this.timeout = ms;
    if (this.socket) this.socket.setTimeout(ms);
    return this;
  },
  setNoDelay(on) { this._withSocket(() => this.socket.setNoDelay(on)); },
  setSocketKeepAlive(on, ms) { this._withSocket(() => this.socket.setKeepAlive(on, ms)); },
  clearTimeout(cb) { this.setTimeout(0, cb); },
});

const request = (url, options, cb) => new ClientRequest(url, options, cb);
const get = (url, options, cb) => { const r = request(url, options, cb); r.end(); return r; };

module.exports = {
  METHODS, STATUS_CODES, Agent, ClientRequest, IncomingMessage, OutgoingMessage, Server, ServerResponse, request, get,
  createServer: (options, listener) => new Server(options, listener), validateHeaderName, validateHeaderValue, maxHeaderSize, setMaxIdleHTTPParsers() {},
  isValidHeaderName: (name) => passes(validateHeaderName, name), isValidHeaderValue,
  CloseEvent: globalThis.CloseEvent, MessageEvent: globalThis.MessageEvent,
  _connectionListener: serve,
};
require('internal/lazy')(module.exports, 'WebSocket', () => globalThis.WebSocket);
Object.defineProperty(module.exports, 'globalAgent', { configurable: true, enumerable: true, get: () => globalAgent, set(v) { globalAgent = v; } });
Object.defineProperty(module.exports, '_internal', { value: { setup, serve, serverMethods } });
