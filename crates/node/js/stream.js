'use strict';
// Node's streams: Readable, Writable, Duplex, Transform and helpers.
const process = require('process');
const EE = require('events');
const { StringDecoder } = require('string_decoder');
const { Buffer } = require('buffer');
const { codedError, invalidArgType, invalidArgValue, outOfRange, AbortError, checkFunction, checkInteger, checkObject, checkSignal, describe } = require('internal/errors');
const { AsyncResource } = require('async_hooks');
const { nextTick } = native('timers');
const { asyncContext } = native('inspect');
const err = (code, message, Base = Error) => codedError(Base, code, message);
const premature = () => err('ERR_STREAM_PREMATURE_CLOSE', 'Premature close');
const destroyedError = (what) => err('ERR_STREAM_DESTROYED', `Cannot call ${what} after a stream was destroyed`);
const noop = () => {};
const kConstructed = Symbol('kConstructed'), kDestroy = Symbol('kDestroy'), kCallback = Symbol('kCallback');
const isBytes = (c) => c instanceof Uint8Array;
const toBuffer = (c) => (c instanceof Buffer ? c : Buffer.from(c.buffer, c.byteOffset, c.byteLength));
let hwmBytes = 65536, hwmObjects = 16;

function inherit(C, Base) {
  Object.setPrototypeOf(C.prototype, Base.prototype);
  Object.setPrototypeOf(C, Base);
}
const accessors = (o, list) => { for (const [k, get] of Object.entries(list)) Object.defineProperty(o, k, { configurable: true, get, set() {} }); };

// ---------------------------------------------------------------- shared by both sides

function Stream(options) { EE.call(this, options); }
inherit(Stream, EE);
/** For streams that only have events. */
Stream.prototype.pipe = function (dest, options) {
  const listeners = [], on = (s, type, f, how = 'on') => { s[how](type, f); listeners.push([s, type, f]); };
  const cleanup = () => { for (const [s, type, f] of listeners) s.removeListener(type, f); };
  const onError = function (e) { cleanup(); if (EE.prototype.listenerCount.call(this, 'error') === 0) this.emit('error', e); };
  on(this, 'data', (c) => { if (dest.writable && dest.write(c) === false) this.pause?.(); });
  on(dest, 'drain', () => { if (this.readable) this.resume?.(); });
  if (options?.end !== false && !dest._isStdio) {
    let over = false;
    on(this, 'end', () => { if (!over) { over = true; dest.end(); } });
    on(this, 'close', () => { if (!over) { over = true; dest.destroy?.(); } });
  }
  for (const s of [this, dest]) on(s, 'error', onError, 'prependListener');
  for (const [s, type] of [[this, 'end'], [this, 'close'], [dest, 'close']]) on(s, type, cleanup);
  dest.emit('pipe', this);
  return dest;
};

function highWaterMark(options, isDuplex, side, objectMode) {
  const v = options.highWaterMark ?? (isDuplex ? options[`${side}HighWaterMark`] : undefined);
  if (v == null) return objectMode ? hwmObjects : hwmBytes;
  if (!Number.isInteger(v) || v < 0) throw invalidArgValue(isDuplex && options.highWaterMark == null ? `options.${side}HighWaterMark` : 'options.highWaterMark', v);
  return v;
}
function shared(options) {
  return { constructed: true, destroyed: false, errored: null, errorEmitted: false, closed: false, closeEmitted: false, emitClose: options.emitClose !== false, autoDestroy: options.autoDestroy !== false };
}
function takeMethods(self, options, names) {
  for (const n of names) if (typeof options[n] === 'function') self[`_${n}`] = options[n];
}
function construct(self) {
  if (typeof self._construct !== 'function') return;
  const r = self._readableState, w = self._writableState;
  if (r) r.constructed = false;
  if (w) w.constructed = false;
  nextTick(() => {
    let called = false;
    const done = (e) => {
      if (called) return errorOrDestroy(self, e ?? err('ERR_MULTIPLE_CALLBACK', 'Callback called multiple times'));
      called = true;
      if (r) r.constructed = true;
      if (w) w.constructed = true;
      if ((w ?? r).destroyed) self.emit(kDestroy, e);
      else if (e) errorOrDestroy(self, e, true);
      else {
        self.emit(kConstructed);
        if (r?.needReadable) { if (r.highWaterMark === 0) self.read(0); else maybeReadMore(self, r); }
        if (w) { clearBuffer(self, w); finishMaybe(self, w); }
      }
    };
    try { self._construct((e) => nextTick(done, e)); } catch (e) { nextTick(done, e); }
  });
}
function setErrored(self, e) {
  const r = self._readableState, w = self._writableState;
  if (w && !w.errored) w.errored = e;
  if (r && !r.errored) r.errored = e;
}
function emitError(self, e) {
  const r = self._readableState, w = self._writableState;
  if (r?.errorEmitted || w?.errorEmitted) return;
  if (w) w.errorEmitted = true;
  if (r) r.errorEmitted = true;
  self.emit('error', e);
}
function destroy(e, cb) {
  const r = this._readableState, w = this._writableState;
  if (r?.destroyed || w?.destroyed) { cb?.(); return this; }
  if (e) setErrored(this, e);
  if (w) w.destroyed = true;
  if (r) r.destroyed = true;
  const run = (e) => {
    let called = false;
    const done = (e) => {
      if (called) return;
      called = true;
      if (e) setErrored(this, e);
      if (w) w.closed = true;
      if (r) r.closed = true;
      cb?.(e);
      nextTick(() => {
        try { if (e) emitError(this, e); } finally {
          if (w) w.closeEmitted = true;
          if (r) r.closeEmitted = true;
          if (w?.emitClose || r?.emitClose) this.emit('close');
        }
      });
    };
    try { this._destroy(e || null, done); } catch (x) { done(x); }
  };
  if ((w ?? r).constructed) run(e); else this.once(kDestroy, (x) => run(e ?? x));
  return this;
}
function errorOrDestroy(self, e, sync) {
  const r = self._readableState, w = self._writableState;
  if (r?.destroyed || w?.destroyed) return;
  if (r?.autoDestroy || w?.autoDestroy) { self.destroy(e); return; }
  setErrored(self, e);
  if (sync) nextTick(emitError, self, e); else emitError(self, e);
}
const sharedMethods = {
  destroy,
  _destroy(e, cb) { cb(e); },
  /** For those whose streams can start anew, such as sockets. */
  _undestroy() {
    const r = this._readableState, w = this._writableState, fresh = { constructed: true, destroyed: false, closed: false, closeEmitted: false, errored: null, errorEmitted: false };
    if (r) { const over = r.readable === false; Object.assign(r, fresh, { reading: false, ended: over, endEmitted: over }); }
    if (w) { const over = w.writable === false; Object.assign(w, fresh, { finalCalled: false, prefinished: false, ending: over, ended: over, finished: over }); }
  },
  [EE.captureRejectionSymbol](e) { this.destroy(e); },
  async [Symbol.asyncDispose]() {
    let e = null;
    if (!this.destroyed) { e = this.readableEnded || this.writableFinished ? null : new AbortError(); this.destroy(e); }
    await new Promise((resolve, reject) => finished(this, (x) => (x && x !== e ? reject(x) : resolve())));
  },
};
/** Methods must not be enumerable, or subclasses copying them with `for in` get confused. */
function methods(C, list) { for (const k of Reflect.ownKeys(list)) Object.defineProperty(C.prototype, k, { value: list[k], writable: true, configurable: true, enumerable: typeof k === 'string' }); }

// ---------------------------------------------------------------- Readable

function ReadableState(options = {}, isDuplex = false) {
  const objectMode = !!(options.objectMode || (isDuplex && options.readableObjectMode));
  Object.assign(this, shared(options), {
    objectMode, highWaterMark: highWaterMark(options, isDuplex, 'readable', objectMode),
    buffer: [], length: 0, pipes: [], flowing: null, paused: null, ended: false, endEmitted: false, reading: false, readable: true,
    sync: true, needReadable: false, emittedReadable: false, readableListening: false, resumeScheduled: false, readingMore: false,
    dataEmitted: false, awaitDrain: new Set(), defaultEncoding: options.defaultEncoding ?? 'utf8', decoder: null, encoding: null,
  });
  if (!Buffer.isEncoding(this.defaultEncoding)) throw err('ERR_UNKNOWN_ENCODING', `Unknown encoding: ${this.defaultEncoding}`, TypeError);
  if (options.encoding) { this.decoder = new StringDecoder(options.encoding); this.encoding = options.encoding; }
}
// Who is waited for: nobody, one, or a set when there are several.
Object.defineProperty(ReadableState.prototype, 'awaitDrainWriters', {
  configurable: true,
  get() { return this.pipes.length > 1 ? this.awaitDrain : this.awaitDrain.values().next().value ?? null; },
});
function Readable(options) {
  if (!(this instanceof Readable)) return new Readable(options);
  this._readableState = new ReadableState(options, false);
  if (options) { takeMethods(this, options, ['read', 'destroy', 'construct']); if (options.signal) addAbortSignal(options.signal, this); }
  Stream.call(this, options);
  construct(this);
}
inherit(Readable, Stream);

function addChunk(self, s, chunk, front) {
  if (s.flowing && s.length === 0 && !s.sync && self.listenerCount('data') > 0) {
    s.awaitDrain.clear();
    s.dataEmitted = true;
    self.emit('data', chunk);
  } else {
    s.length += s.objectMode ? 1 : chunk.length;
    if (front) s.buffer.unshift(chunk); else s.buffer.push(chunk);
    if (s.needReadable) emitReadable(self, s);
  }
  maybeReadMore(self, s);
}
function add(self, chunk, enc, front) {
  const s = self._readableState;
  if (chunk === null) {
    s.reading = false;
    if (!s.ended) {
      const rest = s.decoder?.end();
      if (rest?.length) { s.buffer.push(rest); s.length += s.objectMode ? 1 : rest.length; }
      s.ended = true;
      if (s.sync) emitReadable(self, s);
      else { s.needReadable = false; s.emittedReadable = true; emitReadableNow(self, s); }
    }
    return false;
  }
  if (!s.objectMode) {
    if (typeof chunk === 'string') {
      enc ||= s.defaultEncoding;
      if (s.encoding !== enc) {
        chunk = Buffer.from(chunk, enc);
        if (front && s.encoding) chunk = chunk.toString(s.encoding); else enc = '';
      }
    } else if (isBytes(chunk)) { chunk = toBuffer(chunk); enc = ''; }
    else if (ArrayBuffer.isView(chunk)) { chunk = Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength); enc = ''; }
    else if (chunk !== undefined) { errorOrDestroy(self, invalidArgType('chunk', ['string', 'Buffer', 'TypedArray', 'DataView'], chunk)); return false; }
    if (!chunk?.length) {
      if (!front) { s.reading = false; maybeReadMore(self, s); }
      return !s.ended && (s.length < s.highWaterMark || s.length === 0);
    }
  }
  if (front) {
    if (s.endEmitted) errorOrDestroy(self, err('ERR_STREAM_UNSHIFT_AFTER_END_EVENT', 'stream.unshift() after end event'));
    else if (s.destroyed || s.errored) return false;
    else addChunk(self, s, chunk, true);
  } else if (s.ended) errorOrDestroy(self, err('ERR_STREAM_PUSH_AFTER_EOF', 'stream.push() after EOF'));
  else if (s.destroyed || s.errored) return false;
  else {
    s.reading = false;
    if (s.decoder && !enc) {
      chunk = s.decoder.write(chunk);
      if (s.objectMode || chunk.length) addChunk(self, s, chunk, false); else maybeReadMore(self, s);
    } else addChunk(self, s, chunk, false);
  }
  return !s.ended && (s.length < s.highWaterMark || s.length === 0);
}
function emitReadable(self, s) {
  s.needReadable = false;
  if (!s.emittedReadable) { s.emittedReadable = true; nextTick(emitReadableNow, self, s); }
}
function emitReadableNow(self, s) {
  if (!s.destroyed && !s.errored && (s.length || s.ended)) { self.emit('readable'); s.emittedReadable = false; }
  s.needReadable = !s.flowing && !s.ended && s.length <= s.highWaterMark;
  flow(self);
}
function maybeReadMore(self, s) {
  if (s.readingMore || !s.constructed) return;
  s.readingMore = true;
  nextTick(() => {
    while (!s.reading && !s.ended && (s.length < s.highWaterMark || (s.flowing && s.length === 0))) {
      const before = s.length;
      self.read(0);
      if (before === s.length) break;
    }
    s.readingMore = false;
  });
}
function flow(self) { const s = self._readableState; while (s.flowing && self.read() !== null); }
function endReadable(self) {
  const s = self._readableState;
  if (s.endEmitted) return;
  s.ended = true;
  nextTick(() => {
    if (s.errored || s.closeEmitted || s.endEmitted || s.length) return;
    s.endEmitted = true;
    self.emit('end');
    const w = self._writableState;
    if (self.writable && self.allowHalfOpen === false) nextTick(() => { if (self.writable && !self.writableEnded && !self.destroyed) self.end(); });
    else if (s.autoDestroy && (!w || (w.autoDestroy && (w.finished || w.writable === false)))) self.destroy();
  });
}
function howMuch(n, s) {
  if (n <= 0 || (s.length === 0 && s.ended)) return 0;
  if (s.objectMode) return 1;
  if (Number.isNaN(n)) return s.flowing && s.length ? s.buffer[0].length : s.length;
  return n <= s.length ? n : s.ended ? s.length : 0;
}
function takeBuffered(n, s) {
  if (s.length === 0) return null;
  const b = s.buffer;
  if (s.objectMode) return b.shift();
  if (n >= s.length) {
    const all = b.length === 1 ? b[0] : s.decoder ? b.join('') : Buffer.concat(b, s.length);
    s.buffer = [];
    return all;
  }
  if (n === b[0].length) return b.shift();
  if (n < b[0].length) { const r = b[0].slice(0, n); b[0] = b[0].slice(n); return r; }
  const parts = [];
  for (let left = n; left > 0;) {
    const x = b[0];
    if (x.length <= left) { parts.push(b.shift()); left -= x.length; } else { parts.push(x.slice(0, left)); b[0] = x.slice(left); left = 0; }
  }
  return s.decoder ? parts.join('') : Buffer.concat(parts, n);
}
const updateListening = (self) => {
  const s = self._readableState;
  s.readableListening = self.listenerCount('readable') > 0;
  if (s.resumeScheduled && s.paused === false) s.flowing = true;
  else if (self.listenerCount('data') > 0) self.resume();
  else if (!s.readableListening) s.flowing = null;
};
methods(Readable, {
  ...sharedMethods,
  _read() { throw err('ERR_METHOD_NOT_IMPLEMENTED', 'The _read() method is not implemented'); },
  push(chunk, enc) { return add(this, chunk, enc, false); },
  unshift(chunk, enc) { return add(this, chunk, enc, true); },
  isPaused() { const s = this._readableState; return s.paused === true || s.flowing === false; },
  setEncoding(enc) {
    const s = this._readableState;
    s.decoder = new StringDecoder(enc);
    s.encoding = s.decoder.encoding;
    const text = s.buffer.map((b) => s.decoder.write(b)).join('') + (s.ended ? s.decoder.end() : '');
    s.buffer = text ? [text] : [];
    s.length = text.length;
    return this;
  },
  read(n) {
    n = n === undefined ? NaN : Number.isInteger(n) ? n : parseInt(n, 10);
    const s = this._readableState, asked = n;
    if (n > s.highWaterMark) {
      if (n > 2 ** 30) throw outOfRange('size', '<= 1GiB', n);
      s.highWaterMark = 2 ** Math.ceil(Math.log2(n));
    }
    if (n !== 0) s.emittedReadable = false;
    if (n === 0 && s.needReadable && ((s.highWaterMark !== 0 ? s.length >= s.highWaterMark : s.length > 0) || s.ended)) {
      if (s.length === 0 && s.ended) endReadable(this); else emitReadable(this, s);
      return null;
    }
    n = howMuch(n, s);
    if (n === 0 && s.ended) { if (s.length === 0) endReadable(this); return null; }
    if ((s.needReadable || s.length === 0 || s.length - n < s.highWaterMark) && !(s.ended || s.reading || s.destroyed || s.errored || !s.constructed)) {
      s.reading = s.sync = true;
      if (s.length === 0) s.needReadable = true;
      try { this._read(s.highWaterMark); } catch (e) { errorOrDestroy(this, e); }
      s.sync = false;
      if (!s.reading) n = howMuch(asked, s);
    }
    const out = n > 0 ? takeBuffered(n, s) : null;
    if (out === null) { s.needReadable = s.length <= s.highWaterMark; n = 0; } else { s.length -= s.objectMode ? 1 : out.length; s.awaitDrain.clear(); }
    if (s.length === 0) {
      if (!s.ended) s.needReadable = true;
      if (asked !== n && s.ended) endReadable(this);
    }
    if (out !== null && !s.errored && !s.closeEmitted) { s.dataEmitted = true; this.emit('data', out); }
    return out;
  },
  on(ev, fn) {
    const r = Stream.prototype.on.call(this, ev, fn), s = this._readableState;
    if (ev === 'data') {
      s.readableListening = this.listenerCount('readable') > 0;
      if (s.flowing !== false) this.resume();
    } else if (ev === 'readable' && !s.endEmitted && !s.readableListening) {
      s.readableListening = s.needReadable = true;
      s.flowing = false;
      s.emittedReadable = false;
      if (s.length) emitReadable(this, s); else if (!s.reading) nextTick(() => this.read(0));
    }
    return r;
  },
  removeListener(ev, fn) {
    const r = Stream.prototype.removeListener.call(this, ev, fn);
    if (ev === 'readable') nextTick(updateListening, this);
    else if (ev === 'data' && this.listenerCount('data') === 0) this._readableState.dataListening = false;
    return r;
  },
  removeAllListeners(ev) {
    const r = Stream.prototype.removeAllListeners.call(this, ev);
    if (ev === 'readable' || ev === undefined) nextTick(updateListening, this);
    return r;
  },
  resume() {
    const s = this._readableState;
    if (s.destroyed) return this;
    if (!s.flowing) {
      s.flowing = !s.readableListening;
      if (!s.resumeScheduled) {
        s.resumeScheduled = true;
        nextTick(() => {
          if (!s.reading) this.read(0);
          s.resumeScheduled = false;
          this.emit('resume');
          flow(this);
          if (s.flowing && !s.reading) this.read(0);
        });
      }
    }
    s.paused = false;
    return this;
  },
  pause() {
    const s = this._readableState;
    if (s.destroyed) return this;
    if (s.flowing !== false) { s.flowing = false; this.emit('pause'); }
    s.paused = true;
    return this;
  },
  pipe(dest, options) {
    const src = this, s = this._readableState;
    s.pipes.push(dest);
    const doEnd = options?.end !== false && !dest._isStdio;
    const onEnd = doEnd ? () => dest.end() : () => src.unpipe(dest);
    if (s.endEmitted) nextTick(onEnd); else src.once('end', onEnd);
    let drain, cleanedUp = false;
    const onUnpipe = (r, info) => { if (r === src && info && !info.hasUnpiped) { info.hasUnpiped = true; cleanup(); } };
    const onData = (chunk) => { try { if (dest.write(chunk) === false) pause(); } catch (e) { dest.destroy(e); } };
    const pause = () => {
      if (cleanedUp) return;
      if (s.pipes.includes(dest)) { s.awaitDrain.add(dest); src.pause(); }
      if (!drain) {
        drain = () => {
          s.awaitDrain.delete(dest);
          if (s.awaitDrain.size === 0 && src.listenerCount('data') > 0) src.resume();
        };
        dest.on('drain', drain);
      }
    };
    const onError = (e) => {
      src.unpipe(dest);
      dest.removeListener('error', onError);
      if (dest.listenerCount('error') === 0) {
        const d = dest._writableState ?? dest._readableState;
        if (d && !d.errorEmitted) errorOrDestroy(dest, e); else dest.emit('error', e);
      }
    };
    const onClose = () => { dest.removeListener('finish', onFinish); src.unpipe(dest); };
    const onFinish = () => { dest.removeListener('close', onClose); src.unpipe(dest); };
    const cleanup = () => {
      cleanedUp = true;
      for (const [ev, f] of [['close', onClose], ['finish', onFinish], ['error', onError], ['unpipe', onUnpipe]]) dest.removeListener(ev, f);
      if (drain) dest.removeListener('drain', drain);
      src.removeListener('end', onEnd);
      src.removeListener('data', onData);
      if (drain && s.awaitDrain.has(dest)) drain();
    };
    dest.on('unpipe', onUnpipe);
    src.on('data', onData);
    if (dest.prependListener) dest.prependListener('error', onError);
    else {
      process.emitWarning('Piping to an EventEmitter without a prependListener method is deprecated. The emitter should have a prependListener method.', 'DeprecationWarning', 'DEP0216');
      dest.on('error', onError);
    }
    dest.once('close', onClose);
    dest.once('finish', onFinish);
    dest.emit('pipe', src);
    if (dest.writableNeedDrain === true) pause(); else if (!s.flowing) src.resume();
    return dest;
  },
  unpipe(dest) {
    const s = this._readableState;
    const gone = dest === undefined ? s.pipes.splice(0) : s.pipes.includes(dest) ? s.pipes.splice(s.pipes.indexOf(dest), 1) : [];
    if (gone.length && s.pipes.length === 0) this.pause();
    for (const d of gone) d.emit('unpipe', this, { hasUnpiped: false });
    return this;
  },
  wrap(old) {
    old.on('data', (c) => { if (!this.push(c)) old.pause?.(); });
    old.on('end', () => this.push(null));
    old.on('error', (e) => errorOrDestroy(this, e));
    old.on('close', () => this.destroy());
    this._read = () => old.resume?.();
    // Its other methods, as they are when used.
    for (const k in old) if (typeof old[k] === 'function' && this[k] === undefined) this[k] = (...args) => old[k](...args);
    return this;
  },
  [Symbol.asyncIterator]() { return iterate(this); },
  iterator(options) { if (options !== undefined) checkObject(options, 'options'); return iterate(this, options); },
});
Readable.prototype.addListener = Readable.prototype.on;
Readable.prototype.off = Readable.prototype.removeListener;

async function* iterate(self, options) {
  if (typeof self.read !== 'function') self = new Readable({ objectMode: true }).wrap(self);
  let wake = noop, error, done = false;
  const onReadable = () => { wake(); wake = noop; };
  self.on('readable', onReadable);
  const cleanup = finished(self, { writable: false }, (e) => { error = e; done = true; wake(); wake = noop; });
  try {
    for (;;) {
      const chunk = self.destroyed ? null : self.read();
      if (chunk !== null) yield chunk;
      else if (error) throw error;
      else if (done) return;
      else await new Promise((resolve) => { wake = resolve; });
    }
  } catch (e) {
    error = e;
    throw e;
  } finally {
    if ((error || options?.destroyOnReturn !== false) && (!done || error)) destroyStream(self, null);
    else { self.off('readable', onReadable); cleanup(); }
  }
}
accessors(Readable.prototype, {
  readableFlowing() { return this._readableState.flowing; },
  readableEnded() { return this._readableState?.endEmitted ?? false; },
  readableAborted() { const s = this._readableState; return !!(s.readable !== false && (s.destroyed || s.errored) && !s.endEmitted); },
  readableDidRead() { return this._readableState.dataEmitted; },
  readableHighWaterMark() { return this._readableState.highWaterMark; },
  readableLength() { return this._readableState.length; },
  readableObjectMode() { return this._readableState?.objectMode ?? false; },
  readableEncoding() { return this._readableState?.encoding ?? null; },
  readableBuffer() { return this._readableState?.buffer; },
  errored() { return this._readableState?.errored ?? null; },
  closed() { return this._readableState?.closed ?? false; },
});
Object.defineProperty(Readable.prototype, 'readable', {
  configurable: true,
  get() { const s = this._readableState; return !!s && s.readable !== false && !s.destroyed && !s.errorEmitted && !s.endEmitted; },
  set(v) { if (this._readableState) this._readableState.readable = !!v; },
});
Object.defineProperty(Readable.prototype, 'readableFlowing', { configurable: true, get() { return this._readableState?.flowing; }, set(v) { this._readableState.flowing = v; } });
const destroyedAccessor = {
  configurable: true,
  get() { return !!((this._readableState ?? this._writableState)?.destroyed && (this._writableState?.destroyed ?? true)); },
  set(v) { if (this._readableState) this._readableState.destroyed = v; if (this._writableState) this._writableState.destroyed = v; },
};
Object.defineProperty(Readable.prototype, 'destroyed', destroyedAccessor);

Readable.from = function (source, options) {
  if (typeof source === 'string' || isBytes(source)) {
    return new Readable({ objectMode: true, ...options, read() { this.push(source); this.push(null); } });
  }
  const isAsync = typeof source?.[Symbol.asyncIterator] === 'function';
  if (!isAsync && typeof source?.[Symbol.iterator] !== 'function') throw invalidArgType('iterable', ['Iterable'], source);
  const it = isAsync ? source[Symbol.asyncIterator]() : source[Symbol.iterator]();
  let busy = false;
  const r = new Readable({ objectMode: true, highWaterMark: 1, ...options });
  r._read = () => { if (!busy) { busy = true; next(); } };
  r._destroy = (e, cb) => {
    (async () => {
      if (e && typeof it.throw === 'function') { const { value, done } = await it.throw(e); await value; if (done) return; }
      if (typeof it.return === 'function') await (await it.return()).value;
    })().then(() => nextTick(cb, e), (x) => nextTick(cb, x || e));
  };
  async function next() {
    try {
      for (;;) {
        const { value, done } = isAsync ? await it.next() : it.next();
        if (done) { r.push(null); return; }
        const v = value && typeof value.then === 'function' ? await value : value;
        if (v === null) { busy = false; throw err('ERR_STREAM_NULL_VALUES', 'May not write null values to stream', TypeError); }
        if (r.push(v)) continue;
        busy = false;
        return;
      }
    } catch (e) { r.destroy(e); }
  }
  return r;
};
// Iterator helpers. Results are streams, or promises for the ones that consume everything.
/** `f(self, ...args)` makes the values, after `check(...args)`. */
const lazy = (check, f) => function (arg, ...rest) { check(arg, ...rest); return Readable.from(f(this, arg, ...rest)); };
function checkOptions(options) {
  if (options === undefined) return;
  checkObject(options, 'options');
  if (options.signal !== undefined) checkSignal(options.signal, 'options.signal');
}
function checkMap(fn, options) {
  checkFunction(fn, 'fn');
  checkOptions(options);
  if (options?.concurrency !== undefined && !(Math.floor(options.concurrency) >= 1)) throw outOfRange('concurrency', '>= 1', options.concurrency);
}
const checkCount = (n, options) => { checkOptions(options); if (Number(n) < 0) throw outOfRange('number', '>= 0', n); };
/** The chunks of a stream. An abort destroys it, and ends the waiting for `others` too. */
async function* chunks(self, signal, others) {
  if (!signal) { yield* self; return; }
  const failed = () => new AbortError(undefined, { cause: signal.reason });
  const abort = () => { destroyStream(self, failed()); others?.reject(failed()); };
  if (signal.aborted) abort(); else signal.addEventListener('abort', abort, { once: true });
  try {
    for await (const x of self) {
      if (signal.aborted) break;
      yield x;
    }
    if (signal.aborted) throw failed();
  } catch (e) { throw signal.aborted ? failed() : e; } finally { signal.removeEventListener('abort', abort); }
}
async function* concurrent(self, fn, { concurrency = 1, highWaterMark = concurrency - 1, signal } = {}) {
  const inner = new AbortController(), aborted = Promise.withResolvers();
  aborted.promise.catch(noop);
  signal?.addEventListener('abort', () => inner.abort(signal.reason), { once: true });
  const results = [], call = async (x) => fn(x, { signal: inner.signal });
  let running = 0, over = false, room = null, news = null;
  const isFull = () => running >= concurrency || results.length >= highWaterMark + concurrency;
  const proceed = () => { if (room && (over || !isFull())) { room(); room = null; } };
  // Goes ahead of the reader as far as it may.
  const work = async () => {
    try {
      for await (const x of chunks(self, signal, aborted)) {
        if (over) return;
        running++;
        const p = call(x);
        p.catch(noop).then(() => { running--; proceed(); });
        results.push(p);
        news?.();
        if (isFull()) await new Promise((resolve) => { room = resolve; });
        if (over) return;
      }
    } catch (e) { const p = Promise.reject(e); p.catch(noop); results.push(p); }
    over = true;
    news?.();
  };
  const done = work();
  try {
    for (;;) {
      if (results.length) { const v = await (signal ? Promise.race([results[0], aborted.promise]) : results[0]); yield v; results.shift(); proceed(); }
      else if (over) return;
      else await new Promise((resolve) => { news = resolve; });
    }
  } finally {
    if (!over) { over = true; destroyStream(self); proceed(); }
    await done;
  }
}
const withInput = (fn) => async (x, o) => [x, await fn(x, o)];
methods(Readable, {
  map: lazy(checkMap, concurrent),
  filter: lazy(checkMap, async function* (self, fn, options) { for await (const [x, keep] of concurrent(self, withInput(fn), options)) if (keep) yield x; }),
  flatMap: lazy(checkMap, async function* (self, fn, options) { for await (const x of concurrent(self, fn, options)) yield* x; }),
  take: lazy(checkCount, async function* (self, n, options) { if (n > 0) for await (const x of chunks(self, options?.signal)) { yield x; if (--n <= 0) return; } }),
  drop: lazy(checkCount, async function* (self, n, options) { for await (const x of chunks(self, options?.signal)) if (!(n-- > 0)) yield x; }),
  async forEach(fn, options) { checkMap(fn, options); for await (const _ of concurrent(this, fn, options)); },
  async toArray(options) { checkOptions(options); const out = []; for await (const x of chunks(this, options?.signal)) out.push(x); return out; },
  async some(fn, options) { checkMap(fn, options); for await (const x of concurrent(this, fn, options)) if (x) return true; return false; },
  async every(fn, options) { checkMap(fn, options); for await (const x of concurrent(this, fn, options)) if (!x) return false; return true; },
  async find(fn, options) { checkMap(fn, options); for await (const [x, ok] of concurrent(this, withInput(fn), options)) if (ok) return x; return undefined; },
  async reduce(fn, ...rest) {
    checkFunction(fn, 'reducer');
    let [acc, options] = rest, first = rest.length === 0;
    checkOptions(options);
    for await (const x of chunks(this, options?.signal)) { if (first) { acc = x; first = false; } else acc = await fn(acc, x, { signal: options?.signal }); }
    if (first) throw err('ERR_MISSING_ARGS', 'Reduce of an empty stream requires an initial value', TypeError);
    return acc;
  },
  compose(stream, options) {
    checkOptions(options);
    const d = compose(this, stream);
    return options?.signal ? addAbortSignal(options.signal, d) : d;
  },
});

// ---------------------------------------------------------------- Writable

function WritableState(options = {}, self, isDuplex = false) {
  const objectMode = !!(options.objectMode || (isDuplex && options.writableObjectMode));
  Object.assign(this, shared(options), {
    objectMode, highWaterMark: highWaterMark(options, isDuplex, 'writable', objectMode), decodeStrings: options.decodeStrings !== false,
    defaultEncoding: options.defaultEncoding ?? 'utf8', length: 0, writing: false, corked: 0, sync: true, bufferProcessing: false,
    buffered: [], writecb: null, writelen: 0, pendingcb: 0, needDrain: false, ending: false, ended: false, finished: false, writable: undefined,
    finalCalled: false, prefinished: false, onFinished: [], onwrite: (e) => onWrite(self, e),
  });
  if (!Buffer.isEncoding(this.defaultEncoding)) throw err('ERR_UNKNOWN_ENCODING', `Unknown encoding: ${this.defaultEncoding}`, TypeError);
}
WritableState.prototype.getBuffer = function () { return this.buffered; };
Object.defineProperty(WritableState.prototype, 'bufferedRequestCount', { get() { return this.buffered.length; } });

function Writable(options) {
  if (!(this instanceof Writable)) return new Writable(options);
  this._writableState = new WritableState(options, this, false);
  if (options) { takeMethods(this, options, ['write', 'writev', 'destroy', 'final', 'construct']); if (options.signal) addAbortSignal(options.signal, this); }
  Stream.call(this, options);
  construct(this);
}
inherit(Writable, Stream);
Object.defineProperty(Writable, Symbol.hasInstance, {
  value(o) { return Function.prototype[Symbol.hasInstance].call(this, o) || (this === Writable && o?._writableState instanceof WritableState); },
});

function write(self, chunk, enc, cb) {
  const s = self._writableState;
  if (typeof enc === 'function') { cb = enc; enc = undefined; }
  if (!enc) enc = s.defaultEncoding;
  else if (!(enc === 'buffer' && typeof chunk !== 'string') && !Buffer.isEncoding(enc)) throw err('ERR_UNKNOWN_ENCODING', `Unknown encoding: ${enc}`, TypeError);
  if (typeof cb !== 'function') cb = noop;
  if (chunk === null) throw err('ERR_STREAM_NULL_VALUES', 'May not write null values to stream', TypeError);
  if (!s.objectMode) {
    if (typeof chunk === 'string') { if (s.decodeStrings) { chunk = Buffer.from(chunk, enc); enc = 'buffer'; } }
    else if (isBytes(chunk)) { chunk = toBuffer(chunk); enc = 'buffer'; }
    else if (ArrayBuffer.isView(chunk)) { chunk = Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength); enc = 'buffer'; }
    else throw invalidArgType('chunk', ['string', 'Buffer', 'TypedArray', 'DataView'], chunk);
  }
  const e = s.ending ? err('ERR_STREAM_WRITE_AFTER_END', 'write after end') : s.destroyed ? destroyedError('write') : null;
  if (e) { nextTick(cb, e); errorOrDestroy(self, e, true); return e; }
  s.pendingcb++;
  const len = s.objectMode ? 1 : chunk.length;
  s.length += len;
  const ok = s.length < s.highWaterMark;
  if (!ok) s.needDrain = true;
  if (s.writing || s.corked || s.errored || !s.constructed) s.buffered.push({ chunk, encoding: enc, callback: cb });
  else doWrite(self, s, len, cb, () => self._write(chunk, enc, s.onwrite));
  return ok && !s.errored && !s.destroyed;
}
function doWrite(self, s, len, cb, run) {
  s.writelen = len;
  s.writecb = cb;
  s.writing = s.sync = true;
  if (s.destroyed) s.onwrite(destroyedError('write')); else run();
  s.sync = false;
}
function onWrite(self, e) {
  const s = self._writableState, { sync, writecb: cb } = s;
  if (typeof cb !== 'function') { errorOrDestroy(self, err('ERR_MULTIPLE_CALLBACK', 'Callback called multiple times')); return; }
  s.writing = false;
  s.writecb = null;
  s.length -= s.writelen;
  s.writelen = 0;
  if (e) {
    setErrored(self, e);
    const fail = () => { s.pendingcb--; cb(e); failBuffered(s); errorOrDestroy(self, e); };
    if (sync) nextTick(fail); else fail();
    return;
  }
  if (s.buffered.length) clearBuffer(self, s);
  if (sync) nextTick(afterWrite, self, s, cb); else afterWrite(self, s, cb);
}
function afterWrite(self, s, cb) {
  if (!s.ending && !s.destroyed && s.length === 0 && s.needDrain) { s.needDrain = false; self.emit('drain'); }
  s.pendingcb--;
  cb(null);
  if (s.destroyed) failBuffered(s);
  finishMaybe(self, s);
}
function failBuffered(s) {
  if (s.writing) return;
  for (const { chunk, callback } of s.buffered.splice(0)) { s.length -= s.objectMode ? 1 : chunk.length; callback(s.errored ?? destroyedError('write')); }
  for (const f of s.onFinished.splice(0)) f(s.errored ?? destroyedError('end'));
}
function clearBuffer(self, s) {
  if (s.corked || s.bufferProcessing || s.destroyed || !s.constructed || !s.buffered.length || s.writing) return;
  s.bufferProcessing = true;
  if (self._writev && s.buffered.length > 1) {
    const all = s.buffered.splice(0);
    s.pendingcb -= all.length - 1;
    const chunks = all.map(({ chunk, encoding }) => ({ chunk, encoding }));
    chunks.allBuffers = all.every((x) => x.encoding === 'buffer');
    doWrite(self, s, s.length, (e) => { for (const x of all) x.callback(e); }, () => self._writev(chunks, s.onwrite));
  } else {
    let i = 0;
    while (i < s.buffered.length && !s.writing) {
      const { chunk, encoding, callback } = s.buffered[i++];
      doWrite(self, s, s.objectMode ? 1 : chunk.length, callback, () => self._write(chunk, encoding, s.onwrite));
    }
    s.buffered.splice(0, i);
  }
  s.bufferProcessing = false;
}
const needFinish = (s) => s.ending && !s.destroyed && s.constructed && s.length === 0 && !s.errored && !s.buffered.length && !s.finished && !s.writing && !s.errorEmitted && !s.closeEmitted;
function finishMaybe(self, s, sync) {
  if (!needFinish(s)) return;
  if (!s.prefinished && !s.finalCalled) {
    if (typeof self._final === 'function' && !s.destroyed) {
      s.finalCalled = true;
      s.pendingcb++;
      let called = false;
      const done = (e) => {
        if (called) { errorOrDestroy(self, e ?? err('ERR_MULTIPLE_CALLBACK', 'Callback called multiple times')); return; }
        called = true;
        s.pendingcb--;
        if (e) { for (const f of s.onFinished.splice(0)) f(e); errorOrDestroy(self, e, true); }
        else if (needFinish(s)) { s.prefinished = true; self.emit('prefinish'); s.pendingcb++; nextTick(finish, self, s); }
      };
      try { self._final(done); } catch (e) { done(e); }
    } else { s.prefinished = true; self.emit('prefinish'); }
  }
  if (s.pendingcb === 0) {
    s.pendingcb++;
    if (sync) nextTick(() => { if (needFinish(s)) finish(self, s); else s.pendingcb--; });
    else if (needFinish(s)) finish(self, s); else s.pendingcb--;
  }
}
function finish(self, s) {
  s.pendingcb--;
  s.finished = true;
  for (const f of s.onFinished.splice(0)) f(null);
  self.emit('finish');
  const r = self._readableState;
  if (s.autoDestroy && (!r || (r.autoDestroy && (r.endEmitted || r.readable === false)))) self.destroy();
}
const writableMethods = {
  _write(chunk, enc, cb) {
    if (this._writev) this._writev([{ chunk, encoding: enc }], cb);
    else throw err('ERR_METHOD_NOT_IMPLEMENTED', 'The _write() method is not implemented');
  },
  _writev: null,
  write(chunk, enc, cb) { return write(this, chunk, enc, cb) === true; },
  cork() { this._writableState.corked++; },
  uncork() { const s = this._writableState; if (s.corked && !--s.corked && !s.writing) clearBuffer(this, s); },
  setDefaultEncoding(enc) {
    if (!Buffer.isEncoding(enc)) throw err('ERR_UNKNOWN_ENCODING', `Unknown encoding: ${typeof enc === 'object' ? require('internal/inspect').inspect(enc) : enc}`, TypeError);
    this._writableState.defaultEncoding = String(enc).toLowerCase();
    return this;
  },
  end(chunk, enc, cb) {
    const s = this._writableState;
    if (typeof chunk === 'function') { cb = chunk; chunk = enc = null; } else if (typeof enc === 'function') { cb = enc; enc = null; }
    let e;
    if (chunk !== null && chunk !== undefined) { const r = write(this, chunk, enc); if (r instanceof Error) e = r; }
    if (s.corked) { s.corked = 1; this.uncork(); }
    if (!e) {
      if (!s.errored && !s.ending) { s.ending = true; finishMaybe(this, s, true); s.ended = true; }
      else if (s.finished) e = err('ERR_STREAM_ALREADY_FINISHED', 'Cannot call end after a stream was finished');
      else if (s.destroyed) e = destroyedError('end');
    }
    if (typeof cb === 'function') { if (e) nextTick(cb, e); else if (s.finished) nextTick(cb, null); else s.onFinished.push(cb); }
    return this;
  },
};
methods(Writable, {
  ...sharedMethods,
  ...writableMethods,
  destroy(e, cb) {
    const s = this._writableState;
    if (!s.destroyed && (s.buffered.length || s.onFinished.length)) nextTick(failBuffered, s);
    return destroy.call(this, e, cb);
  },
  pipe() { errorOrDestroy(this, err('ERR_STREAM_CANNOT_PIPE', 'Cannot pipe, not readable')); },
});
const writableAccessors = {
  writableFinished() { return this._writableState?.finished ?? false; },
  writableEnded() { return this._writableState?.ending ?? false; },
  writableAborted() { const s = this._writableState; return !!(s && s.writable !== false && (s.destroyed || s.errored) && !s.finished); },
  writableHighWaterMark() { return this._writableState?.highWaterMark; },
  writableLength() { return this._writableState?.length; },
  writableObjectMode() { return this._writableState?.objectMode ?? false; },
  writableCorked() { return this._writableState?.corked ?? 0; },
  writableNeedDrain() { const s = this._writableState; return !!s && !s.destroyed && !s.ending && s.needDrain; },
  writableBuffer() { return this._writableState?.buffered; },
};
accessors(Writable.prototype, { ...writableAccessors, errored() { return this._writableState?.errored ?? null; }, closed() { return this._writableState?.closed ?? false; } });
const writableAccessor = {
  configurable: true,
  get() { const s = this._writableState; return !!s && s.writable !== false && !s.destroyed && !s.errored && !s.ending && !s.ended; },
  set(v) { if (this._writableState) this._writableState.writable = !!v; },
};
Object.defineProperty(Writable.prototype, 'writable', writableAccessor);
Object.defineProperty(Writable.prototype, 'destroyed', destroyedAccessor);

// ---------------------------------------------------------------- Duplex, Transform

function Duplex(options) {
  if (!(this instanceof Duplex)) return new Duplex(options);
  this._readableState = new ReadableState(options, true);
  this._writableState = new WritableState(options, this, true);
  this.allowHalfOpen = options?.allowHalfOpen !== false;
  if (options) {
    if (options.readable === false) { this._readableState.readable = false; this._readableState.ended = this._readableState.endEmitted = true; }
    if (options.writable === false) { this._writableState.writable = false; this._writableState.ending = this._writableState.ended = this._writableState.finished = true; }
    takeMethods(this, options, ['read', 'write', 'writev', 'destroy', 'final', 'construct']);
    if (options.signal) addAbortSignal(options.signal, this);
  }
  Stream.call(this, options);
  construct(this);
}
inherit(Duplex, Readable);
methods(Duplex, { ...writableMethods, destroy: Writable.prototype.destroy });
accessors(Duplex.prototype, writableAccessors);
Object.defineProperty(Duplex.prototype, 'writable', writableAccessor);

function Transform(options) {
  if (!(this instanceof Transform)) return new Transform(options);
  // An output buffer of nothing makes no sense when the input side has one.
  const hwm = options ? highWaterMark(options, true, 'readable', options.objectMode || options.readableObjectMode) : undefined;
  Duplex.call(this, hwm === 0 ? { ...options, highWaterMark: null, readableHighWaterMark: 0, writableHighWaterMark: options.writableHighWaterMark || 0 } : options);
  this._readableState.sync = false;
  this[kCallback] = null;
  if (options) takeMethods(this, options, ['transform', 'flush']);
  this.on('prefinish', function () { if (this._final !== transformFinal) transformFinal.call(this); });
}
inherit(Transform, Duplex);
function transformFinal(cb) {
  if (typeof this._flush === 'function' && !this.destroyed) {
    this._flush((e, data) => {
      if (e) { if (cb) cb(e); else this.destroy(e); return; }
      if (data != null) this.push(data);
      this.push(null);
      cb?.();
    });
  } else { this.push(null); cb?.(); }
}
methods(Transform, {
  _final: transformFinal,
  _transform() { throw err('ERR_METHOD_NOT_IMPLEMENTED', 'The _transform() method is not implemented'); },
  _write(chunk, enc, cb) {
    const r = this._readableState, w = this._writableState, before = r.length;
    this._transform(chunk, enc, (e, v) => {
      if (e) { cb(e); return; }
      if (v != null) this.push(v);
      if (w.ended || before === r.length || r.length < r.highWaterMark) cb(); else this[kCallback] = cb;
    });
  },
  _read() { const cb = this[kCallback]; if (cb) { this[kCallback] = null; cb(); } },
});
function PassThrough(options) {
  if (!(this instanceof PassThrough)) return new PassThrough(options);
  Transform.call(this, options);
}
inherit(PassThrough, Transform);
PassThrough.prototype._transform = (chunk, enc, cb) => cb(null, chunk);

// ---------------------------------------------------------------- finished, pipeline

const isNode = (s) => !!s && typeof s === 'object' && typeof s.on === 'function' && (s._readableState || s._writableState || typeof s.write === 'function' || typeof s.pipe === 'function');
const isReadableNode = (s) => isNode(s) && typeof s.pipe === 'function' && (!s._writableState || (s._readableState && s._readableState.readable !== false));
const isWritableNode = (s) => isNode(s) && typeof s.write === 'function' && (!s._readableState || (s._writableState && s._writableState.writable !== false));
const isAsyncIterable = (s) => typeof s?.[Symbol.asyncIterator] === 'function';
const isIterable = (s) => isAsyncIterable(s) || typeof s?.[Symbol.iterator] === 'function';
const isWeb = (s, ...names) => names.some((name) => typeof globalThis[name] === 'function' && s instanceof globalThis[name]);
function destroyStream(s, e) {
  if (!s || s.destroyed) return;
  if (typeof s.destroy === 'function') s.destroy(e ?? (s.readableEnded !== false && s.writableFinished !== false ? undefined : new AbortError()));
  else if (typeof s.close === 'function') s.close();
}
/** Calls `cb` when the stream of the web has ended or failed. */
function finishedWeb(stream, { signal }, cb) {
  let called = false;
  const done = (...e) => { if (!called) { called = true; signal?.removeEventListener('abort', abort); cb.apply(stream, e); } };
  const abort = () => done(new AbortError(undefined, { cause: signal.reason }));
  if (signal?.aborted) nextTick(abort); else signal?.addEventListener('abort', abort, { once: true });
  stream._ended.promise.then(() => nextTick(done), (e) => nextTick(done, e));
  return () => { called = true; };
}
function finished(stream, options, cb) {
  if (typeof options === 'function') { cb = options; options = {}; }
  options ??= {};
  checkFunction(cb);
  checkSignal(options.signal);
  if (isWeb(stream, 'ReadableStream', 'WritableStream')) return finishedWeb(stream, options, cb);
  if (!isNode(stream)) throw invalidArgType('stream', ['ReadableStream', 'WritableStream', 'Stream'], stream);
  let called = false;
  const user = asyncContext() ? AsyncResource.bind(cb) : cb;
  cb = (...a) => { if (!called) { called = true; Reflect.apply(user, stream, a); } };
  const r = stream._readableState, w = stream._writableState, st = w ?? r;
  const readable = options.readable ?? isReadableNode(stream), writable = options.writable ?? isWritableNode(stream);
  let willClose = !!st && st.autoDestroy && st.emitClose && st.closed === false && isReadableNode(stream) === readable && isWritableNode(stream) === writable;
  let wDone = w ? w.finished : stream.writableFinished ?? false, rDone = r ? r.endEmitted : stream.readableEnded ?? false;
  const onFinish = () => { wDone = true; if (stream.destroyed) willClose = false; if (willClose && (!stream.writable || readable)) return; if (!readable || rDone) cb(); };
  const onEnd = () => { rDone = true; if (stream.destroyed) willClose = false; if (willClose && (!stream.readable || writable)) return; if (!writable || wDone) cb(); };
  const onError = (e) => cb(e);
  const onClose = () => {
    const e = w?.errored ?? r?.errored;
    if (e) return cb(e);
    if (readable && !rDone && !(r?.endEmitted || (r && r.ended && r.length === 0 && !r.destroyed))) return cb(premature());
    if (writable && !wDone && !w?.finished) return cb(premature());
    return cb();
  };
  stream.on('end', onEnd);
  stream.on('finish', onFinish);
  if (options.error !== false) stream.on('error', onError);
  stream.on('close', onClose);
  if (!st && typeof stream.abort === 'function') stream.on('abort', onClose);
  if (st?.closeEmitted || stream.closed === true) nextTick(onClose);
  else if (st?.errorEmitted) { if (!willClose) nextTick(onClose); }
  else if (!readable && (!willClose || stream.readable) && (wDone || stream.writable === false)) nextTick(onClose);
  else if (!writable && (!willClose || stream.writable) && (rDone || stream.readable === false)) nextTick(onClose);
  const cleanup = () => {
    called = true;
    for (const [ev, f] of [['end', onEnd], ['finish', onFinish], ['error', onError], ['close', onClose], ['abort', onClose]]) stream.removeListener(ev, f);
  };
  if (options.signal) {
    const abort = () => { const f = user; cleanup(); f.call(stream, new AbortError(undefined, { cause: options.signal.reason })); };
    if (options.signal.aborted) nextTick(() => { if (!called) abort(); });
    else { options.signal.addEventListener('abort', abort, { once: true }); const old = cb; cb = (...a) => { options.signal.removeEventListener('abort', abort); old(...a); }; }
  }
  return cleanup;
}
async function pump(iterable, dest, done, end) {
  let error, wake = null;
  const resume = (e) => { if (e) error = e; const w = wake; wake = null; w?.(); };
  const wait = () => new Promise((resolve, reject) => { const f = () => (error ? reject(error) : resolve()); if (error) reject(error); else wake = f; });
  dest.on('drain', resume);
  const cleanup = finished(dest, { readable: false }, resume);
  try {
    if (dest.writableNeedDrain) await wait();
    for await (const chunk of iterable) if (!dest.write(chunk)) await wait();
    if (end) { dest.end(); await wait(); }
    done();
  } catch (e) { done(error && error !== e && error.code !== 'ERR_STREAM_PREMATURE_CLOSE' ? error : e); } finally { cleanup(); dest.off('drain', resume); }
}
function pipeline(...streams) {
  const cb = streams.pop();
  checkFunction(cb, 'streams[stream.length - 1]');
  return pipelineImpl(streams, cb);
}
function pipelineImpl(streams, cb, opts) {
  if (streams.length === 1 && Array.isArray(streams[0])) streams = streams[0];
  if (streams.length < 2) throw err('ERR_MISSING_ARGS', 'The "streams" argument must be specified', TypeError);
  const ac = new AbortController(), outer = opts?.signal, destroys = [], last = streams.length - 1;
  let error, value, pending = 0;
  // What to take off the last stream, whose reader may go on for longer.
  const lastCleanup = [];
  const finishAll = (e, final) => {
    if (e && (!error || error.code === 'ERR_STREAM_PREMATURE_CLOSE')) error = e;
    if (!error && !final) return;
    while (destroys.length) destroys.shift()(error);
    outer?.removeEventListener('abort', abort);
    ac.abort();
    if (final) { if (!error) for (const f of lastCleanup.splice(0)) f(); nextTick(cb, error, value); }
  };
  const done = (e) => finishAll(e, --pending === 0);
  const abort = () => finishAll(new AbortError(undefined, { cause: outer.reason }), pending === 0);
  checkSignal(outer);
  if (outer?.aborted) nextTick(abort); else outer?.addEventListener('abort', abort, { once: true });
  const guard = (s, reading, writing) => {
    let over = false;
    s.on('close', () => { over = true; });
    const cleanup = finished(s, { readable: reading, writable: writing }, (e) => { over = !e; });
    if (!reading && isReadableNode(s)) lastCleanup.push(cleanup);
    destroys.push((e) => { if (!over) { over = true; if (e || !s._isStdio) destroyStream(s, e || destroyedError('pipe')); } });
  };
  let ret;
  streams.forEach((s, i) => {
    const reading = i < last, writing = i > 0, end = reading || opts?.end !== false;
    s = fromWeb(s);
    if (isNode(s)) {
      if (end) guard(s, reading, writing);
      const onError = (e) => { if (e && e.name !== 'AbortError' && e.code !== 'ERR_STREAM_PREMATURE_CLOSE') finishAll(e, false); };
      s.on('error', onError);
      if (i === last && isReadableNode(s)) lastCleanup.push(() => s.removeListener('error', onError));
    }
    if (i === 0) {
      ret = typeof s === 'function' ? s({ signal: ac.signal }) : s;
      if (typeof s === 'function' && !isIterable(ret)) throw err('ERR_INVALID_RETURN_VALUE', `Expected Iterable, AsyncIterable or Stream to be returned from the "source" function but got ${describe(ret)}.`, TypeError);
      if (!isIterable(ret) && !isReadableNode(ret)) throw invalidArgType('source', ['Stream', 'Iterable', 'AsyncIterable'], ret);
    } else if (typeof s === 'function') {
      ret = s(isReadableNode(ret) && !isIterable(ret) ? new Readable().wrap(ret) : ret, { signal: ac.signal });
      if (reading) {
        if (!isAsyncIterable(ret)) throw err('ERR_INVALID_RETURN_VALUE', `Expected AsyncIterable to be returned from the "transform[${i - 1}]" function`, TypeError);
      } else {
        const out = new PassThrough({ objectMode: true });
        const then = ret?.then;
        if (typeof then === 'function') {
          pending++;
          then.call(ret, (v) => { value = v; if (v != null) out.write(v); if (end) out.end(); nextTick(done); }, (e) => { out.destroy(e); nextTick(done, e); });
        } else if (isAsyncIterable(ret)) { pending++; pump(ret, out, done, end); }
        else throw err('ERR_INVALID_RETURN_VALUE', 'Expected AsyncIterable or Promise to be returned from the "destination" function', TypeError);
        ret = out;
        guard(out, false, true);
      }
    } else if (isNode(s)) {
      if (isReadableNode(ret)) {
        pending += 2;
        const src = ret;
        let ended = false;
        s.on('close', () => { if (!ended) done2(premature()); });
        let first = false;
        const done2 = (e) => { if (!first) { first = true; done(e); } };
        src.pipe(s, { end: false });
        if (end) { const f = () => { ended = true; s.end(); }; if (src.readableEnded) nextTick(f); else src.once('end', f); } else done2();
        finished(src, { readable: true, writable: false }, (e) => {
          const r = src._readableState;
          if (e?.code === 'ERR_STREAM_PREMATURE_CLOSE' && r?.ended && !r.errored) src.once('end', done).once('error', done); else done(e);
        });
        if (end) {
          const cleanup = finished(s, { readable: false, writable: true }, done2);
          if (i === last && isReadableNode(s)) lastCleanup.push(cleanup);
        }
      } else { pending++; pump(ret, s, done, end); }
      ret = s;
    } else throw invalidArgType('val', ['Function', 'Stream', 'Iterable'], s);
  });
  return ret;
}
/** A stream of the web as one of Node. */
function fromWeb(s) {
  if (isWeb(s, 'ReadableStream')) return Readable.fromWeb(s, { objectMode: true });
  if (isWeb(s, 'WritableStream')) return Writable.fromWeb(s, { objectMode: true });
  return s && !isNode(s) && isWeb(s.readable, 'ReadableStream') ? Duplex.fromWeb(s, { objectMode: true }) : s;
}
function compose(...streams) {
  if (streams.length === 0) throw err('ERR_MISSING_ARGS', 'The "streams" argument must be specified', TypeError);
  streams = streams.map(fromWeb);
  const first = streams[0], last = streams.at(-1), isFunction = (s) => typeof s === 'function';
  if (streams.length === 1 && !isFunction(first)) return Duplex.from(first);
  streams.forEach((s, i) => {
    if (!isNode(s)) return;
    if (i < streams.length - 1 && !isReadableNode(s)) throw invalidArgValue(`streams[${i}]`, s, 'must be readable');
    if (i > 0 && !isWritableNode(s)) throw invalidArgValue(`streams[${i}]`, s, 'must be writable');
  });
  const input = isWritableNode(first) || isFunction(first) ? new PassThrough({ objectMode: true }) : null;
  let over = false, onOver = noop, consumes = false;
  // One that returns a promise has nothing to read.
  if (isFunction(last)) {
    streams[streams.length - 1] = (...args) => {
      const r = last(...args);
      consumes = !isIterable(r);
      return consumes && isFunction(r?.then) ? r.then((v) => { if (v != null) throw err('ERR_INVALID_RETURN_VALUE', `Expected nully to be returned from the "body" function but got ${typeof v}.`, TypeError); }) : r;
    };
  }
  const tail = pipelineImpl([...(input ? [input] : []), ...streams], (e) => {
    over = true;
    if (e || (consumes && onOver === noop)) d.destroy(e); else onOver();
  });
  const output = isReadableNode(tail) && !consumes ? tail : null;
  const d = new Duplex({
    writable: !!input, readable: !!output, writableObjectMode: isFunction(first) || !!first.writableObjectMode, readableObjectMode: isFunction(last) || !!last.readableObjectMode,
    write(c, enc, cb) { if (input.write(c, enc)) cb(); else input.once('drain', cb); },
    final(cb) { input.end(); if (over) cb(); else onOver = cb; },
    read() { output.resume(); },
    destroy(e, cb) { destroyStream(input ?? first, e); destroyStream(tail, e); cb(e); },
  });
  output?.on('data', (c) => { if (!d.push(c)) output.pause(); });
  output?.on('end', () => d.push(null));
  tail.on('error', (e) => d.destroy(e));
  return d;
}
Duplex.from = function (body) {
  if (body instanceof Duplex) return body;
  if (isReadableNode(body) && !isWritableNode(body)) return half(body, null);
  if (isWritableNode(body) && !isReadableNode(body)) return half(null, body);
  if (isWeb(body, 'ReadableStream')) return half(Readable.fromWeb(body), null);
  if (isWeb(body, 'WritableStream')) return half(null, Writable.fromWeb(body));
  if (typeof body === 'function') return compose(body);
  if (body instanceof Blob) return Duplex.from(body.arrayBuffer());
  if (typeof body?.then === 'function') {
    const d = new Duplex({ objectMode: true, writable: false, read: noop });
    body.then((v) => { if (v != null) d.push(v); d.push(null); }, (e) => d.destroy(e));
    return d;
  }
  if (isIterable(body)) return half(Readable.from(body), null);
  if (body && (body.readable || body.writable)) {
    const pick = (s, isKind) => (s ? (isKind(s) ? s : Duplex.from(s)) : null);
    return half(pick(body.readable, isReadableNode), pick(body.writable, isWritableNode));
  }
  throw invalidArgType('body', ['Stream', 'Iterable', 'AsyncIterable', 'Function', 'Promise'], body);
};
/** Duplex made of a readable and a writable, either of which may be missing. */
function half(r, w) {
  const d = new Duplex({
    readable: !!r, writable: !!w, readableObjectMode: r?.readableObjectMode ?? true, writableObjectMode: w?.writableObjectMode ?? true,
    read() { r.resume(); },
    write(c, enc, cb) { if (w.write(c, enc)) cb(); else w.once('drain', cb); },
    final(cb) { w.end(); w.once('finish', cb); },
    destroy(e, cb) { destroyStream(r, e); destroyStream(w, e); cb(e); },
  });
  r?.on('data', (c) => { if (!d.push(c)) r.pause(); });
  r?.on('end', () => d.push(null));
  r?.on('error', (e) => d.destroy(e));
  w?.on('error', (e) => d.destroy(e));
  return d;
}
/** Two ends of one connection. */
function duplexPair(options) {
  const ends = [], waiting = [null, null];
  for (const i of [0, 1]) {
    ends.push(new Duplex({
      ...options,
      read() { const cb = waiting[i]; waiting[i] = null; cb?.(); },
      write(chunk, _, cb) {
        if (!ends[1 - i].readableObjectMode && !chunk?.length) { nextTick(cb); return; }
        waiting[1 - i] = cb;
        ends[1 - i].push(chunk);
      },
      final(cb) { ends[1 - i].on('end', cb); ends[1 - i].push(null); },
    }));
  }
  return ends;
}
function addAbortSignal(signal, stream) {
  checkSignal(signal, 'signal');
  const isOfWeb = isWeb(stream, 'ReadableStream', 'WritableStream');
  if (!isOfWeb && typeof stream?.destroy !== 'function') throw invalidArgType('stream', ['ReadableStream', 'WritableStream', 'Stream'], stream);
  const abort = () => { const e = new AbortError(undefined, { cause: signal.reason }); if (isOfWeb) stream._controller.error(e); else stream.destroy(e); };
  if (signal.aborted) nextTick(abort);
  else { signal.addEventListener('abort', abort, { once: true }); nextTick(() => finished(stream, () => signal.removeEventListener('abort', abort))); }
  return stream;
}

// ---------------------------------------------------------------- web streams

const checkType = (type, name) => { if (type !== undefined && type !== 'bytes') throw invalidArgValue(name, type, "must be one of: undefined, 'bytes'"); };
Readable.toWeb = (r, options) => new ReadableStream({
  type: (checkType(options?.type, 'options.type'), options?.type),
  start(c) {
    r.pause();
    r.on('data', (x) => { c.enqueue(typeof x === 'string' || r.readableObjectMode ? x : new Uint8Array(x)); if (c.desiredSize <= 0) r.pause(); });
    finished(r, { writable: false }, (e) => { if (e) c.error(e); else try { c.close(); } catch { /* canceled */ } });
  },
  pull() { r.resume(); },
  cancel(e) { destroyStream(r, e); },
}, options?.strategy ?? { highWaterMark: options?.type ? 0 : 1 });
Readable.fromWeb = (web, options) => {
  const reader = web.getReader();
  return new Readable({
    ...options,
    read() { reader.read().then(({ value, done }) => this.push(done ? null : value), (e) => this.destroy(e)); },
    destroy(e, cb) { reader.cancel(e).then(() => cb(e), () => cb(e)); },
  });
};
Writable.toWeb = (w) => new WritableStream({
  start(c) { w.on('error', (e) => c.error(e)); },
  write(x) { return new Promise((resolve, reject) => { w.write(!w.writableObjectMode && isAnyArrayBuffer(x) ? Buffer.from(x) : x, (e) => (e ? reject(e) : resolve())); }); },
  close() { return new Promise((resolve, reject) => { finished(w, { readable: false }, (e) => (e ? reject(e) : resolve())); w.end(); }); },
  abort(e) { destroyStream(w, e); },
});
Writable.fromWeb = (web, options) => {
  const writer = web.getWriter();
  return new Writable({
    ...options,
    write(x, _, cb) { writer.write(x).then(() => cb(), cb); },
    final(cb) { writer.close().then(() => cb(), cb); },
    destroy(e, cb) { if (e) writer.abort(e).then(() => cb(e), () => cb(e)); else cb(e); },
  });
};
const { isAnyArrayBuffer } = require('util/types');

Duplex.toWeb = (d, options) => {
  checkType(options?.readableType, 'options.readableType');
  if (options?.type !== undefined) process.emitWarning("Passing 'options.type' to Duplex.toWeb() is deprecated. Please use 'options.readableType' instead.", 'DeprecationWarning', 'DEP0201');
  return { readable: Readable.toWeb(d, { type: options?.readableType ?? options?.type }), writable: Writable.toWeb(d) };
};
Duplex.fromWeb = ({ readable, writable }, options) => half(Readable.fromWeb(readable, options), Writable.fromWeb(writable, options));

module.exports = Stream;
Object.assign(Stream, {
  Stream, Readable, Writable, Duplex, Transform, PassThrough, finished, pipeline, compose, addAbortSignal, duplexPair,
  destroy: destroyStream,
  isReadable: (s) => (isNode(s) ? !!s.readable : null),
  isWritable: (s) => (isNode(s) ? !!s.writable : null),
  isErrored: (s) => !!(s?.errored ?? s?._readableState?.errored ?? s?._writableState?.errored),
  isDisturbed: (s) => !!(s?.locked || s?.readableDidRead || s?.readableAborted),
  getDefaultHighWaterMark: (objectMode) => (objectMode ? hwmObjects : hwmBytes),
  setDefaultHighWaterMark(objectMode, v) { checkInteger(v, 'value', 0); if (objectMode) hwmObjects = v; else hwmBytes = v; },
  _isUint8Array: isBytes,
  _uint8ArrayToBuffer: toBuffer,
  _pipelineImpl: pipelineImpl,
});
Readable.ReadableState = ReadableState;
Writable.WritableState = WritableState;
Object.defineProperty(Stream, 'promises', { enumerable: true, configurable: true, get: () => require('stream/promises') });
const custom = Symbol.for('nodejs.util.promisify.custom');
Object.defineProperty(finished, custom, { get: () => require('stream/promises').finished });
Object.defineProperty(pipeline, custom, { get: () => require('stream/promises').pipeline });
