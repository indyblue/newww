'use strict';
const t = native('timers');
const inspect = Symbol.for('nodejs.util.inspect.custom');
const { promisify } = { promisify: Symbol.for('nodejs.util.promisify.custom') };

class Timeout {
  constructor(id, ms, repeat) { this._id = id; this._idleTimeout = ms; this._repeat = repeat; this._refed = true; this._destroyed = false; }
  ref() { this._refed = true; t.setRef(this._id, true); return this; }
  unref() { this._refed = false; t.setRef(this._id, false); return this; }
  hasRef() { return this._refed; }
  refresh() {
    // A timer that already fired starts over.
    if (!this._destroyed && !t.refresh(this._id)) { this._id = t.setTimeout(...this._args); if (!this._refed) this.unref(); }
    return this;
  }
  close() { clearTimeout(this); return this; }
  [Symbol.toPrimitive]() { return this._id; }
  [Symbol.dispose]() { clearTimeout(this); }
  [inspect](d, opts, f) { const { _idleTimeout, _repeat, _destroyed } = this; return `Timeout ${f({ _idleTimeout, _repeat, _destroyed }, opts)}`; }
}
class Immediate {
  constructor(id) { this._id = id; }
  ref() { return this; }
  unref() { return this; }
  hasRef() { return true; }
  [Symbol.toPrimitive]() { return this._id; }
  [Symbol.dispose]() { clearImmediate(this); }
}
function setTimeout(f, ms, ...args) {
  const timer = new Timeout(t.setTimeout(f, ms, ...args), ms, null);
  Object.defineProperty(timer, '_args', { value: [f, ms, ...args] });
  return timer;
}
function setInterval(f, ms, ...args) {
  const timer = new Timeout(t.setInterval(f, ms, ...args), ms, ms);
  Object.defineProperty(timer, '_args', { value: [f, ms, ...args] });
  return timer;
}
const setImmediate = (f, ...args) => new Immediate(t.setImmediate(f, ...args));
function clearTimeout(timer) {
  if (timer === null || timer === undefined) return;
  if (timer instanceof Timeout) timer._destroyed = true;
  t.clear(timer);
}
function clearImmediate(i) { if (i instanceof Immediate) t.clearImmediate(i); }
Object.defineProperty(setTimeout, promisify, { enumerable: true, get: () => module.exports.promises.setTimeout });
Object.defineProperty(setImmediate, promisify, { enumerable: true, get: () => module.exports.promises.setImmediate });
module.exports = { setTimeout, setInterval, setImmediate, clearTimeout, clearInterval: clearTimeout, clearImmediate, Timeout, Immediate };
Object.defineProperty(module.exports, 'promises', { enumerable: true, configurable: true, get: () => require('timers/promises') });
