'use strict';
// `mock` of node:test: functions that record their calls, and timers under the test's control.
const { codedError, invalidArgType, invalidArgValue, checkFunction, checkString, checkObject, checkBoolean } = require('internal/errors');
const { location } = require('internal/stack');

class MockFunctionContext {
  #calls = []; #implementation; #once = new Map(); #restore; #left;
  constructor(implementation, restore, times = Infinity) { this.#implementation = implementation; this.#restore = restore; this.#left = times; }
  get calls() { return this.#calls.slice(); }
  callCount() { return this.#calls.length; }
  mockImplementation(f) { checkFunction(f, 'implementation'); this.#implementation = f; }
  mockImplementationOnce(f, onCall = this.#calls.length) { checkFunction(f, 'implementation'); this.#once.set(onCall, f); }
  resetCalls() { this.#calls = []; }
  restore() { this.#restore?.(); this.#implementation = undefined; this.#once.clear(); }
  /** What to run now, instead of the original. */
  _next(original) {
    const n = this.#calls.length, once = this.#once.get(n);
    this.#once.delete(n);
    return once ?? (n < this.#left ? this.#implementation : undefined) ?? original;
  }
  _record(call) { this.#calls.push(call); }
}

/** A stand-in for `original` that records its calls. */
function wrap(original, implementation, restore, times) {
  const context = new MockFunctionContext(implementation, restore, times);
  const record = (args, target, self, run) => {
    const call = { arguments: args, error: undefined, result: undefined, stack: new Error(), target, this: self };
    try { return call.result = run(); } catch (e) { call.error = e; throw e; } finally { call.this ??= target && call.result; context._record(call); }
  };
  const f = new Proxy(original, {
    __proto__: null,
    apply: (_, self, args) => record(args, undefined, self, () => Reflect.apply(context._next(original), self, args)),
    construct: (_, args, target) => record(args, target, undefined, () => Reflect.construct(context._next(original), args, target === f ? original : target)),
    get: (t, key, self) => (key === 'mock' ? context : Reflect.get(t, key, self)),
  });
  return f;
}
const isObject = (v) => v !== null && (typeof v === 'object' || typeof v === 'function');
function checkTimes(times) {
  if (times !== undefined && !(Number.isInteger(times) && times > 0)) throw typeof times === 'number' ? invalidArgValue('options.times', times) : invalidArgType('options.times', 'number', times);
}

/** Stands in for a module. Its exports are made for each use, or once with `cache`. */
class MockedModule {
  static #count = 0;
  id = `mock:${++MockedModule.#count}:`;
  #options; #esm; #uses = 0; #required;
  constructor(options, esm) { this.#options = options; this.#esm = esm; }
  /** A name for the next `import`. */
  resolve() { return this.id + (this.#options.cache ? '' : ++this.#uses); }
  import() {
    if (this.#esm) return this.#exports();
    const value = this.require();
    return { ...value, default: value };
  }
  require() {
    if (this.#options.cache && this.#required) return this.#required.value;
    const { default: value = {}, ...named } = this.#exports();
    if (Object.keys(named).length && Object(value) !== value) throw codedError(Error, 'ERR_INVALID_STATE', 'Cannot create mock because named exports cannot be applied to the provided default export.');
    this.#required = { value: Object(value) === value ? Object.assign(value, named) : value };
    return this.#required.value;
  }
  #exports() {
    const all = { ...this.#options.exports, ...this.#options.namedExports };
    if ('defaultExport' in this.#options) all.default = this.#options.defaultExport;
    return all;
  }
}

class MockTracker {
  #mocks = []; #timers;
  get timers() { return this.#timers ??= new MockTimers(); }
  fn(original = function () {}, implementation = original, options = {}) {
    if (isObject(original) && typeof original !== 'function') { options = original; original = function () {}; implementation = original; }
    else if (isObject(implementation) && typeof implementation !== 'function') { options = implementation; implementation = original; }
    checkFunction(original, 'original');
    checkFunction(implementation, 'implementation');
    checkTimes(options.times);
    const f = wrap(original, implementation, undefined, options.times);
    this.#mocks.push(f.mock);
    return f;
  }
  method(object, name, implementation, options = {}) {
    if (!isObject(object)) throw invalidArgType('object', ['Object', 'Function'], object);
    if (isObject(implementation) && typeof implementation !== 'function') { options = implementation; implementation = undefined; }
    const { getter = false, setter = false, times } = options;
    if (getter && setter) throw invalidArgValue('options.setter', setter, "cannot be used with 'options.getter'");
    checkTimes(times);
    let owner = object;
    while (owner && !Object.hasOwn(owner, name)) owner = Object.getPrototypeOf(owner);
    const old = owner && Object.getOwnPropertyDescriptor(owner, name);
    const kind = getter ? 'get' : setter ? 'set' : 'value';
    const original = old?.[kind];
    if (typeof original !== 'function') throw invalidArgValue('methodName', original, 'must be a method');
    const restore = () => (owner === object ? Object.defineProperty(object, name, old) : delete object[name]);
    const f = wrap(original, implementation ?? original, restore, times);
    Object.defineProperty(object, name, { ...old, configurable: true, [kind]: f });
    this.#mocks.push(f.mock);
    return f;
  }
  getter(object, name, implementation, options) {
    if (isObject(implementation) && typeof implementation !== 'function') { options = implementation; implementation = undefined; }
    return this.method(object, name, implementation, { ...options, getter: true });
  }
  setter(object, name, implementation, options) {
    if (isObject(implementation) && typeof implementation !== 'function') { options = implementation; implementation = undefined; }
    return this.method(object, name, implementation, { ...options, setter: true });
  }
  /** Replaces the value of a property; `mock.accesses` lists its uses. */
  property(object, name, value) {
    if (!isObject(object)) throw invalidArgType('object', ['Object', 'Function'], object);
    const old = Object.getOwnPropertyDescriptor(object, name);
    if (!(name in object)) throw invalidArgValue('propertyName', name, 'is not a property of the object');
    const once = new Map();
    let accesses = [], current = arguments.length < 3 ? object[name] : value;
    const use = (type, v) => {
      const n = accesses.length;
      if (once.has(n)) { v = once.get(n); once.delete(n); }
      accesses.push({ type, value: v, stack: new Error() });
      return v;
    };
    Object.defineProperty(object, name, { configurable: true, enumerable: old?.enumerable ?? true, get: () => use('get', current), set(v) { current = use('set', v); } });
    const mock = {
      get accesses() { return accesses.slice(); },
      accessCount: () => accesses.length,
      mockImplementation(v) { current = v; },
      mockImplementationOnce(v, onAccess = accesses.length) { once.set(onAccess, v); },
      resetAccesses() { accesses = []; },
      restore() { if (old) Object.defineProperty(object, name, old); else delete object[name]; },
    };
    this.#mocks.push(mock);
    return new Proxy(object, { get: (t, key, self) => (key === 'mock' ? mock : Reflect.get(t, key, self)) });
  }
  /** Replaces a module for those who load it from now on. */
  module(specifier, options = {}) {
    if (specifier instanceof URL) specifier = specifier.href;
    checkString(specifier, 'specifier');
    checkObject(options, 'options');
    checkBoolean(options.cache ?? false, 'options.cache');
    for (const k of ['exports', 'namedExports']) if (options[k] !== undefined) checkObject(options[k], `options.${k}`);
    if (options.exports && ('namedExports' in options || 'defaultExport' in options)) throw invalidArgValue('options.exports', options.exports, 'cannot be used with namedExports or defaultExport');
    const restore = require('module')._mock(specifier, location().file, (esm) => new MockedModule(options, esm));
    this.#mocks.push({ restore });
    return { restore };
  }
  restoreAll() { for (const m of this.#mocks.toReversed()) m.restore(); }
  reset() { this.restoreAll(); this.#timers?.reset(); this.#mocks = []; }
}

// ---------------------------------------------------------------- timers

const APIS = ['setTimeout', 'setInterval', 'setImmediate', 'Date', 'scheduler.wait'];
const invalidState = (message) => codedError(Error, 'ERR_INVALID_STATE', `Invalid state: ${message}`);

class MockTimer {
  constructor(owner, id, at, every, run) { Object.assign(this, { id, at, every }); Object.defineProperties(this, { owner: { value: owner }, run: { value: run }, wait: { value: at - owner._now } }); }
  ref() { return this; }
  unref() { return this; }
  hasRef() { return true; }
  refresh() { this.at = this.owner._now + this.wait; this.owner._queue.add(this); return this; }
  close() { this.owner._queue.delete(this); return this; }
  [Symbol.toPrimitive]() { return this.id; }
  [Symbol.dispose]() { this.close(); }
}
class MockTimers {
  _now = 0; _queue = new Set(); #enabled = false; #ids = 0; #undo = [];
  enable({ apis = APIS, now = 0 } = {}) {
    if (this.#enabled) throw invalidState('MockTimers is already enabled!');
    if (!Array.isArray(apis)) throw invalidArgType('options.apis', 'Array', apis);
    for (const a of apis) if (!APIS.includes(a)) throw invalidArgValue('options.apis', a, `option ${a} is not supported`);
    this._now = +now;
    if (!(this._now >= 0)) throw invalidArgValue('now', now, 'epoch must be a positive integer received ' + now);
    this.#enabled = true;
    const timers = require('timers'), promises = require('timers/promises');
    const set = (target, name, value) => {
      const old = Object.getOwnPropertyDescriptor(target, name);
      const { get: _get, set: _set, ...rest } = old ?? { configurable: true, enumerable: true };
      Object.defineProperty(target, name, { ...rest, value, writable: true });
      this.#undo.push(() => (old ? Object.defineProperty(target, name, old) : delete target[name]));
    };
    const add = (f, ms, every, args) => {
      checkFunction(f);
      ms = Math.max(1, Math.trunc(+ms) || 1);
      const t = new MockTimer(this, ++this.#ids, this._now + ms, every ? ms : 0, () => f(...args));
      this._queue.add(t);
      return t;
    };
    const clear = (t) => { for (const x of this._queue) if (x === t || (t != null && x.id === +t)) this._queue.delete(x); };
    const after = (start) => (value, { signal } = {}) => new Promise((resolve, reject) => {
      const { AbortError } = require('internal/errors');
      const fail = () => { clear(t); reject(new AbortError(undefined, { cause: signal.reason })); };
      if (signal?.aborted) return reject(new AbortError(undefined, { cause: signal.reason }));
      const t = start(() => { signal?.removeEventListener('abort', fail); resolve(value); });
      signal?.addEventListener('abort', fail, { once: true });
    });
    for (const name of apis) {
      if (name === 'Date') set(globalThis, 'Date', this.#date());
      else if (name === 'scheduler.wait') set(promises.scheduler, 'wait', (ms, options) => after((f) => add(f, ms, false, []))(undefined, options));
      else {
        const [make, stop] = {
          setTimeout: [(f, ms, ...args) => add(f, ms, false, args), 'clearTimeout'],
          setInterval: [(f, ms, ...args) => add(f, ms, true, args), 'clearInterval'],
          // Runs at the next tick of the clock, before timers.
          setImmediate: [(f, ...args) => { const t = add(f, 1, false, args); t.at = this._now; return t; }, 'clearImmediate'],
        }[name];
        for (const target of [globalThis, timers]) { set(target, name, make); set(target, stop, clear); }
        if (name === 'setTimeout') set(promises, name, (ms, value, options) => after((f) => add(f, ms, false, []))(value, options));
        else if (name === 'setImmediate') set(promises, name, (value, options) => after((f) => make(f))(value, options));
        else set(promises, name, async function* (ms, value, { signal } = {}) {
          let due = 0, wake;
          const t = add(() => { due++; wake?.(); }, ms, true, []), abort = () => wake?.();
          signal?.addEventListener('abort', abort, { once: true });
          try {
            for (;;) {
              while (!due && !signal?.aborted) await new Promise((r) => { wake = r; });
              signal?.throwIfAborted();
              due--;
              yield value;
            }
          } finally { clear(t); signal?.removeEventListener('abort', abort); }
        });
      }
    }
  }
  #date() {
    const Real = Date, now = () => this._now;
    function MockDate(...args) {
      if (!new.target) return new Real(now()).toString();
      return Reflect.construct(Real, args.length ? args : [now()], new.target === MockDate ? Real : new.target);
    }
    Object.defineProperties(MockDate, Object.getOwnPropertyDescriptors(Real));
    MockDate.now = now;
    MockDate.isMock = true;
    return MockDate;
  }
  #check() { if (!this.#enabled) throw invalidState('You should enable MockTimers first by calling the .enable function'); }
  #runUntil(end) {
    for (;;) {
      let next;
      for (const t of this._queue) if (t.at <= end && (!next || t.at < next.at || (t.at === next.at && t.id < next.id))) next = t;
      if (!next) break;
      this._now = Math.max(this._now, next.at);
      if (next.every) next.at += next.every; else this._queue.delete(next);
      next.run();
    }
    this._now = end;
  }
  tick(ms = 1) {
    this.#check();
    if (!(ms >= 0)) throw invalidArgValue('time', ms, 'must be a positive integer');
    this.#runUntil(this._now + +ms);
  }
  runAll() { this.#check(); this.#runUntil(Math.max(this._now, ...[...this._queue].map((t) => t.at))); }
  setTime(ms = 0) { this.#check(); this._now = +ms; for (const t of this._queue) if (t.at <= this._now) { this.#runUntil(this._now); break; } }
  reset() {
    if (!this.#enabled) return;
    this.#enabled = false;
    for (const f of this.#undo.splice(0).toReversed()) f();
    this._queue.clear();
    this._now = 0;
  }
  [Symbol.dispose]() { this.reset(); }
}
module.exports = { MockTracker };
