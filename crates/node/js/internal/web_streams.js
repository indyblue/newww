'use strict';
// WHATWG streams. Follows the spec's observable behaviour with simpler internals: byte streams
// use the default queue, and BYOB readers copy into the caller's view.
const { codedError, invalidArgType } = require('internal/errors');
const invalidState = (text) => codedError(TypeError, 'ERR_INVALID_STATE', `Invalid state: ${text}`);
const make = Symbol('make');
const noop = () => {};
const defer = () => { const d = Promise.withResolvers(); d.promise.catch(noop); return d; };
const attempt = (f, self, ...args) => { try { return Promise.resolve(f?.call(self, ...args)); } catch (e) { return Promise.reject(e); } };
const sizeOf = (strategy, hwm) => {
  const n = strategy?.highWaterMark ?? hwm;
  if (Number.isNaN(+n) || n < 0) throw new RangeError('Invalid highWaterMark');
  return [+n, strategy?.size ?? (() => 1)];
};

class ReadableStreamDefaultController {
  constructor(token, stream) { if (token !== make) throw new TypeError('Illegal constructor'); this._s = stream; }
  get desiredSize() { const s = this._s; return s._state === 'errored' ? null : s._state === 'closed' ? 0 : s._hwm - s._size; }
  enqueue(chunk) {
    const s = this._s;
    if (s._closing || s._state !== 'readable') throw invalidState('Controller is already closed');
    if (s._bytes && (!ArrayBuffer.isView(chunk) || chunk.byteLength === 0)) throw new TypeError('chunk must be a non-empty ArrayBufferView');
    if (s._reads.length && !s._bytes) s._reads.shift().resolve({ value: chunk, done: false });
    else {
      let n;
      try {
        n = s._bytes ? chunk.byteLength : Number(s._sizeOf(chunk));
        if (!(n >= 0 && n < Infinity)) throw new RangeError('Invalid chunk size');
      } catch (e) { fail(s, e); throw e; }
      s._queue.push([chunk, n]);
      s._size += n;
      if (s._bytes) while (s._reads.length && s._queue.length) { const r = s._reads.shift(); r.resolve({ value: take(s, r.view), done: false }); }
    }
    pull(s);
  }
  close() {
    const s = this._s;
    if (s._closing || s._state !== 'readable') throw invalidState('Controller is already closed');
    s._closing = true;
    if (!s._queue.length) finish(s);
  }
  error(e) { fail(this._s, e); }
}
class ReadableByteStreamController extends ReadableStreamDefaultController {
  get byobRequest() { const s = this._s, r = s._reads[0]; return r?.view ? r.request ??= new ReadableStreamBYOBRequest(make, s, r) : null; }
}
/** Lets the source write into the view of the reader who waits. */
class ReadableStreamBYOBRequest {
  constructor(token, s, read) {
    if (token !== make) throw new TypeError('Illegal constructor');
    for (const [k, value] of [['_s', s], ['_read', read]]) Object.defineProperty(this, k, { value, writable: true });
  }
  get view() { const v = this._read?.view; return v ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : null; }
  respond(n) {
    const { view } = this;
    if (!view) throw invalidState('This BYOB request has been invalidated');
    if (!(n >= 0 && n <= view.byteLength)) throw new RangeError('Invalid number of bytes');
    this.respondWithNewView(view.subarray(0, n));
  }
  respondWithNewView(view) {
    const { _s: s, _read: r } = this;
    if (!r) throw invalidState('This BYOB request has been invalidated');
    if (view.byteLength === 0 && s._state === 'readable') throw invalidState('Nothing was written although the stream is open');
    this._read = null;
    if (s._reads[0] !== r) return;
    s._reads.shift();
    r.resolve({ value: like(r.view, view.buffer, view.byteOffset, view.byteLength), done: false });
    pull(s);
  }
}
/** A view of the kind that the reader gave. */
const like = (view, buffer, offset, bytes) => new view.constructor(buffer, offset, Math.floor(bytes / (view.BYTES_PER_ELEMENT ?? 1)));
/** The next chunk of a byte stream, or what fits into a view. */
function take(s, view) {
  if (!view) { const [value, n] = s._queue.shift(); s._size -= n; return value; }
  const out = new Uint8Array(view.buffer, view.byteOffset, view.byteLength);
  let at = 0;
  while (at < out.length && s._queue.length) {
    const [chunk, n] = s._queue[0], part = new Uint8Array(chunk.buffer, chunk.byteOffset, Math.min(n, out.length - at));
    out.set(part, at);
    at += part.length;
    s._size -= part.length;
    if (part.length === n) s._queue.shift(); else s._queue[0] = [new Uint8Array(chunk.buffer, chunk.byteOffset + part.length, n - part.length), n - part.length];
  }
  return like(view, view.buffer, view.byteOffset, at);
}

function finish(s) {
  if (s._state !== 'readable') return;
  s._state = 'closed';
  for (const r of s._reads.splice(0)) r.resolve({ value: r.view && like(r.view, r.view.buffer, r.view.byteOffset, 0), done: true });
  s._reader?._closed.resolve();
  s._ended.resolve();
}
function fail(s, e) {
  if (s._state !== 'readable') return;
  s._state = 'errored';
  s._error = e;
  s._queue = [];
  s._size = 0;
  for (const r of s._reads.splice(0)) r.reject(e);
  s._reader?._closed.reject(e);
  s._ended.reject(e);
}
function pull(s) {
  if (!s._started || s._closing || s._state !== 'readable') return;
  if (!(s._reads.length || s._hwm - s._size > 0)) return;
  if (s._pulling) { s._again = true; return; }
  s._pulling = true;
  attempt(s._source.pull, s._source, s._controller).then(() => {
    s._pulling = false;
    if (s._again) { s._again = false; pull(s); }
  }, (e) => fail(s, e));
}
function read(s, view) {
  s._disturbed = true;
  if (s._queue.length) {
    const value = take(s, view);
    if (!s._queue.length) s._size = 0;
    if (s._closing && !s._queue.length) finish(s); else pull(s);
    return Promise.resolve({ value, done: false });
  }
  if (s._state === 'closed') return Promise.resolve({ value: view && like(view, view.buffer, view.byteOffset, 0), done: true });
  if (s._state === 'errored') return Promise.reject(s._error);
  const d = Promise.withResolvers();
  d.view = view;
  s._reads.push(d);
  pull(s);
  return d.promise;
}
function cancel(s, reason) {
  s._disturbed = true;
  if (s._state === 'closed') return Promise.resolve();
  if (s._state === 'errored') return Promise.reject(s._error);
  s._queue = [];
  s._size = 0;
  finish(s);
  return attempt(s._source.cancel, s._source, reason).then(noop);
}

class ReadableStream {
  constructor(source = {}, strategy = {}) {
    if (source === null) source = {};
    this._bytes = source.type === 'bytes';
    if (source.type !== undefined && !this._bytes) throw new TypeError(`Invalid type '${source.type}'`);
    [this._hwm, this._sizeOf] = sizeOf(strategy, this._bytes ? 0 : 1);
    this._source = source;
    this._auto = this._bytes && source.autoAllocateChunkSize;
    this._state = 'readable';
    this._queue = [];
    this._size = 0;
    this._reads = [];
    this._reader = null;
    this._ended = defer();
    this._disturbed = this._closing = this._started = this._pulling = this._again = false;
    this._controller = new (this._bytes ? ReadableByteStreamController : ReadableStreamDefaultController)(make, this);
    for (const k of Object.keys(this)) Object.defineProperty(this, k, { enumerable: false });
    const r = source.start?.(this._controller);
    Promise.resolve(r).then(() => { this._started = true; pull(this); }, (e) => fail(this, e));
  }
  static from(iterable) {
    const f = iterable?.[Symbol.asyncIterator] ?? iterable?.[Symbol.iterator];
    if (typeof f !== 'function') throw codedError(TypeError, 'ERR_ARG_NOT_ITERABLE', `${String(iterable)} is not iterable`);
    const it = f.call(iterable);
    if (it === null || (typeof it !== 'object' && typeof it !== 'function')) throw invalidState('The iterator method must return an object');
    return new ReadableStream({
      async pull(c) { const { value, done } = await it.next(); if (done) c.close(); else c.enqueue(await value); },
      async cancel(r) { await it.return?.(r); },
    }, { highWaterMark: 0 });
  }
  get locked() { return this._reader !== null; }
  getReader(options) { return options?.mode === 'byob' ? new ReadableStreamBYOBReader(this) : new ReadableStreamDefaultReader(this); }
  cancel(reason) { return this.locked ? Promise.reject(invalidState('ReadableStream is locked')) : cancel(this, reason); }
  tee() {
    const reader = this.getReader(), out = [], canceled = [false, false], reasons = [], done = defer();
    let reading = false;
    const pullBoth = async () => {
      if (reading) return;
      reading = true;
      try {
        const { value, done: end } = await reader.read();
        reading = false;
        out.forEach((c, i) => { if (!canceled[i]) if (end) c.close(); else c.enqueue(i && ArrayBuffer.isView(value) ? value.slice() : value); });
        if (end) done.resolve();
      } catch (e) { out.forEach((c) => c.error(e)); done.resolve(); }
    };
    return [0, 1].map((i) => new ReadableStream({
      type: this._bytes ? 'bytes' : undefined,
      start(c) { out[i] = c; },
      pull: pullBoth,
      cancel(r) {
        canceled[i] = true;
        reasons[i] = r;
        if (canceled[0] && canceled[1]) reader.cancel(reasons).then(done.resolve, done.reject);
        return done.promise;
      },
    }));
  }
  pipeThrough(t, options) {
    this.pipeTo(t.writable, options).catch(noop);
    return t.readable;
  }
  async pipeTo(dest, { preventClose, preventAbort, preventCancel, signal } = {}) {
    const reader = this.getReader(), writer = dest.getWriter();
    let onAbort;
    const aborted = signal && new Promise((_, no) => {
      onAbort = () => no(signal.reason);
      if (signal.aborted) onAbort(); else signal.addEventListener('abort', onAbort);
    });
    aborted?.catch(noop);
    const race = (p) => (aborted ? Promise.race([p, aborted]) : p);
    let from = null;
    try {
      for (;;) {
        await race(Promise.race([writer.ready, writer.closed]).catch((e) => { from = 'dest'; throw e; }));
        const { value, done } = await race(Promise.race([reader.read(), writer.closed.then(() => { from = 'dest'; throw new TypeError('Destination closed'); }, (e) => { from = 'dest'; throw e; })]));
        if (done) break;
        writer.write(value).catch(noop);
      }
      if (!preventClose) await writer.close(); else await writer._s._idle();
    } catch (e) {
      if (from !== 'dest' && !preventAbort) await writer.abort(e).catch(noop);
      if (this._state === 'readable' && !preventCancel) await reader.cancel(e).catch(noop);
      throw e;
    } finally {
      if (onAbort) signal.removeEventListener('abort', onAbort);
      reader.releaseLock();
      writer.releaseLock();
    }
  }
  async *values({ preventCancel = false } = {}) {
    const reader = this.getReader();
    let done = false;
    try {
      for (;;) {
        const r = await reader.read().catch((e) => { done = true; throw e; });
        if (r.done) { done = true; return; }
        yield r.value;
      }
    } finally {
      if (!done && !preventCancel) await reader.cancel();
      reader.releaseLock();
    }
  }
}
Object.defineProperty(ReadableStream.prototype, Symbol.asyncIterator, { value: ReadableStream.prototype.values, writable: true, configurable: true });

class ReadableStreamDefaultReader {
  constructor(stream) {
    if (!(stream instanceof ReadableStream)) throw invalidArgType('stream', 'ReadableStream', stream);
    if (stream._reader) throw invalidState('ReadableStream is locked');
    stream._reader = this;
    Object.defineProperty(this, '_s', { value: stream, writable: true });
    Object.defineProperty(this, '_closed', { value: defer(), writable: true });
    if (stream._state === 'closed') this._closed.resolve();
    if (stream._state === 'errored') this._closed.reject(stream._error);
  }
  get closed() { return this._closed.promise; }
  read() { return this._s ? read(this._s, this._s._auto ? new Uint8Array(this._s._auto) : undefined) : Promise.reject(invalidState('The reader is not attached to a stream')); }
  cancel(reason) { return this._s ? cancel(this._s, reason) : Promise.reject(invalidState('The reader is not attached to a stream')); }
  releaseLock() {
    const s = this._s;
    if (!s) return;
    const e = invalidState('Reader released');
    for (const r of s._reads.splice(0)) r.reject(e);
    if (s._state === 'readable') this._closed.reject(e);
    else { this._closed = defer(); this._closed.reject(e); }
    s._reader = null;
    this._s = undefined;
  }
}
class ReadableStreamBYOBReader extends ReadableStreamDefaultReader {
  constructor(stream) {
    if (!stream?._bytes) throw new TypeError('Cannot use a BYOB reader with a non-byte stream');
    super(stream);
  }
  async read(view) {
    if (!ArrayBuffer.isView(view)) throw invalidArgType('view', ['Buffer', 'TypedArray', 'DataView'], view);
    if (!view.byteLength) throw invalidState('The view must not be empty');
    if (!this._s) throw invalidState('The reader is not attached to a stream');
    const { byteOffset, byteLength } = view;
    return read(this._s, like(view, view.buffer.transfer?.() ?? view.buffer, byteOffset, byteLength));
  }
}

class WritableStreamDefaultController {
  constructor(token, stream) {
    if (token !== make) throw new TypeError('Illegal constructor');
    Object.defineProperty(this, '_s', { value: stream });
    Object.defineProperty(this, '_abort', { value: new AbortController() });
  }
  get signal() { return this._abort.signal; }
  error(e) { this._s._fail(e); }
}
class WritableStream {
  constructor(sink = {}, strategy = {}) {
    if (sink?.type !== undefined) throw new RangeError('Invalid type is specified');
    this._sink = sink ?? {};
    [this._hwm, this._sizeOf] = sizeOf(strategy, 1);
    this._state = 'writable';
    this._queue = [];
    this._size = 0;
    this._busy = true;
    this._writer = null;
    this._waiting = [];
    this._ended = defer();
    this._closeReq = null;
    this._controller = new WritableStreamDefaultController(make, this);
    for (const k of Object.keys(this)) Object.defineProperty(this, k, { enumerable: false });
    const r = this._sink.start?.(this._controller);
    Promise.resolve(r).then(() => { this._busy = false; this._next(); }, (e) => { this._busy = false; this._fail(e); });
  }
  get locked() { return this._writer !== null; }
  getWriter() { return new WritableStreamDefaultWriter(this); }
  abort(reason) { return this.locked ? Promise.reject(invalidState('WritableStream is locked')) : this._abort(reason); }
  close() { return this.locked ? Promise.reject(invalidState('WritableStream is locked')) : this._close(); }
  _pressure() { return this._hwm - this._size <= 0; }
  _updateReady() {
    const w = this._writer;
    if (!w || this._state !== 'writable') return;
    if (this._pressure() && !this._closeReq) { if (w._isReady) { w._isReady = false; w._ready = defer(); } }
    else if (!w._isReady) { w._isReady = true; w._ready.resolve(); }
  }
  _fail(e, aborting) {
    if (this._state !== 'writable') return;
    this._state = 'errored';
    this._error = e;
    for (const [, , d] of this._queue.splice(0)) d.reject(e);
    this._closeReq?.reject(e);
    const w = this._writer;
    if (w) {
      if (w._isReady) w._ready = defer();
      w._ready.reject(e);
    }
    if (!aborting) { w?._closed.reject(e); this._ended.reject(e); }
    for (const f of this._waiting.splice(0)) f();
  }
  _write(chunk) {
    if (this._state === 'errored') return Promise.reject(this._error);
    if (this._state === 'closed' || this._closeReq) return Promise.reject(invalidState('WritableStream is closed'));
    let n;
    try { n = Number(this._sizeOf(chunk)); } catch (e) { this._fail(e); return Promise.reject(e); }
    const d = Promise.withResolvers();
    this._queue.push([chunk, n, d]);
    this._size += n;
    this._updateReady();
    this._next();
    return d.promise;
  }
  _close() {
    if (this._state === 'errored') return Promise.reject(this._error);
    if (this._state === 'closed' || this._closeReq) return Promise.reject(invalidState('WritableStream is closed'));
    this._closeReq = Promise.withResolvers();
    this._updateReady();
    this._next();
    return this._closeReq.promise;
  }
  _next() {
    if (this._busy || this._state !== 'writable') return;
    if (this._queue.length) {
      const [chunk, n, d] = this._queue[0];
      this._busy = true;
      attempt(this._sink.write, this._sink, chunk, this._controller).then(() => {
        this._busy = false;
        this._queue.shift();
        this._size = this._queue.length ? this._size - n : 0;
        d.resolve();
        this._updateReady();
        if (!this._queue.length) for (const f of this._waiting.splice(0)) f();
        this._next();
      }, (e) => { this._busy = false; this._queue.shift(); d.reject(e); this._fail(e); });
    } else if (this._closeReq) {
      this._busy = true;
      attempt(this._sink.close, this._sink).then(() => {
        this._state = 'closed';
        this._closeReq.resolve();
        this._writer?._closed.resolve();
        this._ended.resolve();
      }, (e) => { this._busy = false; this._fail(e); });
    }
  }
  _idle() { return this._queue.length && this._state === 'writable' ? new Promise((r) => this._waiting.push(r)) : Promise.resolve(); }
  async _abort(reason) {
    if (this._state !== 'writable') return;
    this._controller._abort.abort(reason);
    this._fail(reason, true);
    try { await attempt(this._sink.abort, this._sink, reason); } finally {
      this._ended.reject(reason);
      this._writer?._closed.reject(reason);
    }
  }
}
class WritableStreamDefaultWriter {
  constructor(stream) {
    if (!(stream instanceof WritableStream)) throw invalidArgType('stream', 'WritableStream', stream);
    if (stream._writer) throw invalidState('WritableStream is locked');
    stream._writer = this;
    const d = (k, value) => Object.defineProperty(this, k, { value, writable: true });
    d('_s', stream); d('_ready', defer()); d('_closed', defer()); d('_isReady', false);
    if (stream._state === 'errored') { this._ready.reject(stream._error); this._closed.reject(stream._error); }
    else if (stream._state === 'closed') { this._ready.resolve(); this._closed.resolve(); }
    else stream._updateReady();
  }
  get ready() { return this._ready.promise; }
  get closed() { return this._closed.promise; }
  get desiredSize() { const s = this._attached(); return s._state === 'errored' ? null : s._state === 'closed' ? 0 : s._hwm - s._size; }
  _attached() { if (!this._s) throw invalidState('Writer is not bound to a WritableStream'); return this._s; }
  async write(chunk) { return this._attached()._write(chunk); }
  async close() { return this._attached()._close(); }
  async abort(reason) { return this._attached()._abort(reason); }
  releaseLock() {
    if (!this._s) return;
    const e = invalidState('Writer has been released');
    this._s._writer = null;
    this._s = undefined;
    if (this._isReady) this._ready = defer();
    this._ready.reject(e);
    this._closed = defer();
    this._closed.reject(e);
  }
}

class TransformStreamDefaultController {
  constructor(token, r) { if (token !== make) throw new TypeError('Illegal constructor'); this._r = r; }
  get desiredSize() { return this._r.c.desiredSize; }
  enqueue(chunk) { this._r.c.enqueue(chunk); }
  error(e) { this._r.c.error(e); this._r.w.error(e); }
  terminate() { this._r.c.close(); this._r.w.error(invalidState('TransformStream terminated')); }
}
class TransformStream {
  constructor(transformer = {}, writable = {}, readable = {}) {
    transformer ??= {};
    const r = { c: null, w: null };
    const controller = new TransformStreamDefaultController(make, r);
    let wake = defer(), started;
    const start = new Promise((ok) => { started = ok; });
    this.readable = new ReadableStream({
      start(c) { r.c = c; return start; },
      pull() { wake.resolve(); wake = defer(); },
      cancel(reason) { r.w.error(reason); return transformer.cancel?.(reason); },
    }, { highWaterMark: 0, ...readable });
    this.writable = new WritableStream({
      start(c) { r.w = c; return start; },
      async write(chunk) {
        // Backpressure: wait until the readable side wants data.
        while (r.c.desiredSize !== null && r.c.desiredSize <= 0 && !r.c._s._reads.length && r.c._s._state === 'readable') await wake.promise;
        try {
          if (transformer.transform) await transformer.transform(chunk, controller); else r.c.enqueue(chunk);
        } catch (e) { r.c.error(e); throw e; }
      },
      async close() {
        try {
          await transformer.flush?.(controller);
          if (r.c._s._state === 'readable' && !r.c._s._closing) r.c.close();
        } catch (e) { r.c.error(e); throw e; }
      },
      abort(reason) { r.c.error(reason); wake.resolve(); return transformer.cancel?.(reason); },
    }, writable);
    started(transformer.start?.(controller));
  }
}

class CountQueuingStrategy {
  constructor({ highWaterMark }) { this.highWaterMark = highWaterMark; }
  size() { return 1; }
}
class ByteLengthQueuingStrategy {
  constructor({ highWaterMark }) { this.highWaterMark = highWaterMark; }
  size(chunk) { return chunk.byteLength; }
}
class TextEncoderStream extends TransformStream {
  constructor() { const e = new TextEncoder(); super({ transform(s, c) { const b = e.encode(s); if (b.length) c.enqueue(b); } }); }
  get encoding() { return 'utf-8'; }
}
class TextDecoderStream extends TransformStream {
  constructor(label, options) {
    const d = new TextDecoder(label, options);
    super({
      transform(b, c) { const s = d.decode(b, { stream: true }); if (s) c.enqueue(s); },
      flush(c) { const s = d.decode(); if (s) c.enqueue(s); },
    });
    for (const k of ['encoding', 'fatal', 'ignoreBOM']) Object.defineProperty(this, k, { value: d[k], configurable: true });
  }
}
const classes = module.exports = {
  ReadableStream, ReadableStreamDefaultReader, ReadableStreamBYOBReader, ReadableStreamBYOBRequest, ReadableStreamDefaultController, ReadableByteStreamController,
  WritableStream, WritableStreamDefaultWriter, WritableStreamDefaultController, TransformStream, TransformStreamDefaultController,
  CountQueuingStrategy, ByteLengthQueuingStrategy, TextEncoderStream, TextDecoderStream,
};
/** What `console.log` shows of each. */
const shown = {
  ReadableStream: (s) => ({ locked: s.locked, state: s._state, supportsBYOB: s._bytes }),
  WritableStream: (s) => ({ locked: s.locked, state: s._state }),
  TransformStream: ({ readable, writable }) => ({ readable, writable }),
  TextEncoderStream: ({ encoding, readable, writable }) => ({ encoding, readable, writable }),
  TextDecoderStream: ({ encoding, fatal, ignoreBOM, readable, writable }) => ({ encoding, fatal, ignoreBOM, readable, writable }),
};
for (const [name, { prototype }] of Object.entries(classes)) {
  Object.defineProperty(prototype, Symbol.toStringTag, { value: name, configurable: true });
  const show = shown[name];
  if (show) Object.defineProperty(prototype, Symbol.for('nodejs.util.inspect.custom'), { configurable: true, value(depth, options, inspect) {
    if (!(this instanceof classes[name])) throw codedError(TypeError, 'ERR_INVALID_THIS', `Value of "this" must be of type ${name}`);
    return depth < 0 ? this : `${name} ${inspect(show(this), options)}`;
  } });
}
