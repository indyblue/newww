'use strict';
const { codedError, checkBoolean, checkFunction, checkNumber, checkSignal, AbortError, invalidArgType } = require('internal/errors');
const kCapture = Symbol('kCapture');
const errorMonitor = Symbol('events.errorMonitor');
const rejection = Symbol.for('nodejs.rejection');
let defaultMax = 10;

function EventEmitter(opts) { EventEmitter.init.call(this, opts); }
EventEmitter.init = function (opts) {
  if (this._events === undefined || this._events === Object.getPrototypeOf(this)._events) {
    this._events = Object.create(null);
    this._eventsCount = 0;
  }
  this._maxListeners ||= undefined;
  if (opts?.captureRejections !== undefined) checkBoolean(opts.captureRejections, 'options.captureRejections');
  if (opts?.captureRejections ?? captureAll) this[kCapture] = true;
};
const P = EventEmitter.prototype;
P._events = undefined;
P._eventsCount = 0;
P._maxListeners = undefined;
let captureAll = false;
Object.defineProperty(EventEmitter, 'captureRejections', { enumerable: true, get: () => captureAll, set(v) { checkBoolean(v, 'EventEmitter.captureRejections'); captureAll = v; } });

const count = (n, name = 'n') => { checkNumber(n, name, 0); return n; };
P.setMaxListeners = function setMaxListeners(n) { this._maxListeners = count(n, 'setMaxListeners'); return this; };
P.getMaxListeners = function () { return this._maxListeners ?? defaultMax; };

P.emit = function emit(type, ...args) {
  const events = this._events;
  if (type === 'error') {
    if (events?.[errorMonitor] !== undefined) this.emit(errorMonitor, ...args);
    if (events?.error === undefined) {
      const e = args[0];
      if (e instanceof Error) throw e;
      let shown;
      try { shown = require('internal/inspect').inspect(e); } catch { shown = String(e); }
      const err = codedError(Error, 'ERR_UNHANDLED_ERROR', `Unhandled error. (${shown})`);
      err.context = e;
      throw err;
    }
  }
  const h = events?.[type];
  if (h === undefined) return false;
  if (typeof h === 'function') {
    const r = Reflect.apply(h, this, args);
    if (r != null && this[kCapture]) capture(this, r, type, args);
  } else {
    for (const f of h.slice()) {
      const r = Reflect.apply(f, this, args);
      if (r != null && this[kCapture]) capture(this, r, type, args);
    }
  }
  return true;
};
function capture(self, r, type, args) {
  if (typeof r.then !== 'function') return;
  r.then(undefined, (e) => require('process').nextTick(() => {
    if (typeof self[rejection] === 'function') return self[rejection](e, type, ...args);
    const old = self[kCapture];
    // A failing error handler must not come back here.
    self[kCapture] = false;
    try { self.emit('error', e); } finally { self[kCapture] = old; }
  }));
}

function add(self, type, f, front) {
  checkFunction(f, 'listener');
  if (self._events === undefined) { self._events = Object.create(null); self._eventsCount = 0; }
  else if (self._events.newListener !== undefined) self.emit('newListener', type, f.listener ?? f);
  const events = self._events, old = events[type];
  if (old === undefined) { events[type] = f; self._eventsCount++; return self; }
  const list = typeof old === 'function' ? (events[type] = front ? [f, old] : [old, f]) : (front ? old.unshift(f) : old.push(f), old);
  // Objects can take over some of these functions without the others.
  const max = self._maxListeners ?? defaultMax;
  if (max > 0 && list.length > max && !list.warned) {
    list.warned = true;
    const w = new Error(`Possible EventEmitter memory leak detected. ${list.length} ${String(type)} listeners added to ${require('internal/inspect').inspect(self, { depth: -1 })}. MaxListeners is ${max}. Use emitter.setMaxListeners() to increase limit`);
    w.name = 'MaxListenersExceededWarning';
    Object.assign(w, { emitter: self, type, count: list.length });
    require('process').emitWarning?.(w);
  }
  return self;
}
P.addListener = function (type, f) { return add(this, type, f, false); };
P.on = P.addListener;
P.prependListener = function (type, f) { return add(this, type, f, true); };
function onceWrap(self, type, f) {
  checkFunction(f, 'listener');
  const w = function (...args) {
    if (w.fired) return undefined;
    w.fired = true;
    self.removeListener(type, w);
    return Reflect.apply(f, self, args);
  };
  w.listener = f;
  return w;
}
P.once = function (type, f) { return this.on(type, onceWrap(this, type, f)); };
P.prependOnceListener = function (type, f) { return this.prependListener(type, onceWrap(this, type, f)); };
P.removeListener = function (type, f) {
  checkFunction(f, 'listener');
  const events = this._events, list = events?.[type];
  if (list === undefined) return this;
  if (list === f || list.listener === f) {
    delete events[type];
    this._eventsCount--;
  } else if (typeof list !== 'function') {
    let i = list.length - 1;
    while (i >= 0 && list[i] !== f && list[i].listener !== f) i--;
    if (i < 0) return this;
    list.splice(i, 1);
    if (list.length === 1) events[type] = list[0];
  } else return this;
  if (events.removeListener !== undefined) this.emit('removeListener', type, f.listener ?? f);
  return this;
};
P.off = P.removeListener;
P.removeAllListeners = function (type) {
  const events = this._events;
  if (events === undefined) return this;
  if (events.removeListener === undefined) {
    if (type === undefined) { this._events = Object.create(null); this._eventsCount = 0; }
    else if (events[type] !== undefined) { delete events[type]; this._eventsCount--; }
    return this;
  }
  if (type === undefined) {
    for (const k of Reflect.ownKeys(events)) if (k !== 'removeListener') this.removeAllListeners(k);
    return this.removeAllListeners('removeListener');
  }
  for (const f of this.rawListeners(type).reverse()) this.removeListener(type, f);
  return this;
};
P.rawListeners = function (type) { const l = this._events?.[type]; return l === undefined ? [] : typeof l === 'function' ? [l] : l.slice(); };
P.listeners = function (type) { return this.rawListeners(type).map((f) => f.listener ?? f); };
P.listenerCount = function (type, f) {
  const l = this._events?.[type];
  if (l === undefined) return 0;
  if (f !== undefined) return this.rawListeners(type).filter((x) => x === f || x.listener === f).length;
  return typeof l === 'function' ? 1 : l.length;
};
P.eventNames = function () { return this._eventsCount > 0 ? Reflect.ownKeys(this._events) : []; };

const targetMax = new WeakMap();
const targetListeners = native('inspect').listeners;
const listen = (target, type, f, once) => {
  if (typeof target.on === 'function') { if (once) target.once(type, f); else target.on(type, f); }
  else if (typeof target.addEventListener === 'function') target.addEventListener(type, f, { once });
  else throw invalidArgType('emitter', 'EventEmitter', target);
};
const unlisten = (target, type, f) => { if (typeof target.removeListener === 'function') target.removeListener(type, f); else target.removeEventListener(type, f); };

function once(target, type, { signal } = {}) {
  return new Promise((resolve, reject) => {
    checkSignal(signal);
    if (signal?.aborted) throw new AbortError(undefined, { cause: signal.reason });
    const done = () => {
      unlisten(target, type, onEvent);
      if (type !== 'error' && typeof target.once === 'function') target.removeListener('error', onError);
      signal?.removeEventListener('abort', onAbort);
    };
    const onEvent = (...args) => { done(); resolve(args); };
    const onError = (e) => { done(); reject(e); };
    const onAbort = () => { done(); reject(new AbortError(undefined, { cause: signal.reason })); };
    listen(target, type, onEvent, true);
    if (type !== 'error' && typeof target.once === 'function') target.once('error', onError);
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}
function on(target, type, { signal, close = [], highWaterMark, lowWaterMark = 1 } = {}) {
  checkSignal(signal);
  if (signal?.aborted) throw new AbortError(undefined, { cause: signal.reason });
  const values = [], waiting = [];
  let error = null, finished = false, paused = false;
  const onEvent = (...args) => {
    if (waiting.length) return waiting.shift().resolve({ value: args, done: false });
    values.push(args);
    if (highWaterMark && values.length > highWaterMark && !paused) { paused = true; target.pause?.(); }
  };
  const onError = (e) => { if (waiting.length) waiting.shift().reject(e); else error = e; it.return(); };
  const onAbort = () => onError(new AbortError(undefined, { cause: signal.reason }));
  const onClose = () => it.return();
  const it = {
    next() {
      if (values.length) {
        const value = values.shift();
        if (paused && values.length < lowWaterMark) { paused = false; target.resume?.(); }
        return Promise.resolve({ value, done: false });
      }
      if (error) { const e = error; error = null; return Promise.reject(e); }
      if (finished) return Promise.resolve({ value: undefined, done: true });
      return new Promise((resolve, reject) => waiting.push({ resolve, reject }));
    },
    return() {
      if (!finished) {
        finished = true;
        unlisten(target, type, onEvent);
        if (type !== 'error' && target.on) unlisten(target, 'error', onError);
        for (const c of close) unlisten(target, c, onClose);
        signal?.removeEventListener('abort', onAbort);
        for (const w of waiting.splice(0)) w.resolve({ value: undefined, done: true });
      }
      return Promise.resolve({ value: undefined, done: true });
    },
    throw(e) { onError(e); return Promise.resolve({ value: undefined, done: true }); },
    [Symbol.asyncIterator]() { return this; },
  };
  listen(target, type, onEvent);
  if (type !== 'error' && target.on) target.on('error', onError);
  for (const c of close) listen(target, c, onClose);
  signal?.addEventListener('abort', onAbort, { once: true });
  return it;
}
class EventEmitterAsyncResource extends EventEmitter {
  constructor(options) {
    super(options);
    const { AsyncResource } = require('async_hooks');
    Object.defineProperty(this, 'asyncResource', { value: new AsyncResource(options?.name ?? new.target.name) });
  }
  emit(...args) { return this.asyncResource.runInAsyncScope(super.emit, this, ...args); }
}
module.exports = EventEmitter;
Object.assign(EventEmitter, {
  EventEmitter, once, on, errorMonitor, captureRejectionSymbol: rejection, EventEmitterAsyncResource,
  usingDomains: false,
  listenerCount: (e, type) => (e.listenerCount ? e.listenerCount(type) : EventEmitter.getEventListeners(e, type).length),
  getEventListeners(e, type) {
    if (typeof e?.listeners === 'function') return e.listeners(type);
    if (e instanceof EventTarget) return targetListeners(e, type);
    throw invalidArgType('emitter', ['EventEmitter', 'EventTarget'], e);
  },
  getMaxListeners(e) {
    if (typeof e?.getMaxListeners === 'function') return e._maxListeners ?? defaultMax;
    if (e instanceof EventTarget) return targetMax.get(e) ?? (e instanceof AbortSignal ? 0 : defaultMax);
    throw invalidArgType('emitter', ['EventEmitter', 'EventTarget'], e);
  },
  setMaxListeners(n = defaultMax, ...targets) {
    count(n, 'setMaxListeners');
    if (!targets.length) defaultMax = n;
    for (const t of targets) {
      if (t instanceof EventTarget) targetMax.set(t, n);
      else if (typeof t?.setMaxListeners === 'function') t.setMaxListeners(n);
      else throw invalidArgType('eventTargets', ['EventEmitter', 'EventTarget'], t);
    }
  },
  addAbortListener(signal, f) {
    checkSignal(signal, 'signal');
    if (signal === undefined) throw invalidArgType('signal', 'AbortSignal', signal);
    checkFunction(f, 'listener');
    let gone = false;
    if (signal.aborted) queueMicrotask(() => { if (!gone) f({ type: 'abort', target: signal, currentTarget: signal, isTrusted: true }); });
    else signal.addEventListener('abort', f, { once: true });
    return { [Symbol.dispose]() { gone = true; signal.removeEventListener('abort', f); } };
  },
});
Object.defineProperty(EventEmitter, 'defaultMaxListeners', { enumerable: true, get: () => defaultMax, set: (n) => { defaultMax = count(n, 'defaultMaxListeners'); } });
