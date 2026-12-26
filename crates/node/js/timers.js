'use strict';
const process = require('process');
const t = native('timers');
const inspect = Symbol.for('nodejs.util.inspect.custom');
const { checkFunction } = require('internal/errors');
const promisify = Symbol.for('nodejs.util.promisify.custom');

const LONGEST = 2 ** 31 - 1;
const warned = new Set();
/** Milliseconds as timers take them, with a warning about those that make no sense. */
function duration(ms) {
  if (ms === undefined) return 1;
  ms *= 1;
  if (ms >= 1 && ms <= LONGEST) return Math.trunc(ms);
  const [name, what] = ms > LONGEST ? ['TimeoutOverflowWarning', 'does not fit into a 32-bit signed integer'] : ms < 0 ? ['TimeoutNegativeWarning', 'is a negative number'] : ms !== ms ? ['TimeoutNaNWarning', 'is not a number'] : [];
  if (name && !warned.has(name)) {
    if (ms <= LONGEST || ms !== ms) warned.add(name);
    process.emitWarning(`${ms} ${what}.\nTimeout duration was set to 1.`, name);
  }
  return 1;
}
function fire(timer) {
  const id = timer._id;
  try {
    Reflect.apply(timer._onTimeout, timer, timer._timerArgs);
  } finally {
    // It may have been started again meanwhile.
    if (timer._id === id && (!timer._repeat || !timer._onTimeout || timer._idleTimeout === -1)) {
      timer._destroyed = true;
      t.clear(id);
    }
  }
}
class Timeout {
  constructor(f, ms, repeat, args) {
    checkFunction(f, 'callback');
    this._idleTimeout = duration(ms);
    this._repeat = repeat ? this._idleTimeout : null;
    this._refed = true;
    this._onTimeout = f;
    Object.defineProperty(this, '_timerArgs', { value: args });
    this._start();
  }
  _start() {
    this._id = (this._repeat ? t.setInterval : t.setTimeout)(fire, this._idleTimeout, this);
    this._destroyed = false;
    if (!this._refed) this.unref();
  }
  ref() { this._refed = true; t.setRef(this._id, true); return this; }
  unref() { this._refed = false; t.setRef(this._id, false); return this; }
  hasRef() { return this._refed; }
  refresh() {
    // A timer that already fired starts over.
    if (this._idleTimeout !== -1 && !t.refresh(this._id)) this._start();
    return this;
  }
  close() { clearTimeout(this); return this; }
  [Symbol.toPrimitive]() { return this._id; }
  [Symbol.dispose]() { clearTimeout(this); }
  [inspect](d, opts, f) { const { _idleTimeout, _repeat, _destroyed } = this; return `Timeout ${f({ _idleTimeout, _repeat, _destroyed }, opts)}`; }
}
function fireImmediate(i) {
  i._destroyed = true;
  Reflect.apply(i._onImmediate, i, i._argv);
}
class Immediate {
  constructor(f, args) {
    checkFunction(f, 'callback');
    this._onImmediate = f;
    this._argv = args;
    this._destroyed = false;
    this._refed = true;
    this._id = t.setImmediate(fireImmediate, this);
  }
  ref() { if (!this._destroyed) { this._refed = true; t.setImmediateRef(this._id, true); } return this; }
  unref() { if (!this._destroyed) { this._refed = false; t.setImmediateRef(this._id, false); } return this; }
  hasRef() { return this._refed && !this._destroyed; }
  [Symbol.toPrimitive]() { return this._id; }
  [Symbol.dispose]() { clearImmediate(this); }
}
function setTimeout(f, ms, ...args) { return new Timeout(f, ms, false, args); }
function setInterval(f, ms, ...args) { return new Timeout(f, ms, true, args); }
function setImmediate(f, ...args) { return new Immediate(f, args); }
function clearTimeout(timer) {
  if (timer instanceof Timeout) { timer._destroyed = true; timer._idleTimeout = -1; t.clear(timer._id); }
  else if (typeof timer === 'number' || typeof timer === 'string') t.clear(timer);
}
function clearImmediate(i) { if (i instanceof Immediate) { i._destroyed = true; t.clearImmediate(i._id); } }
Object.defineProperty(setTimeout, promisify, { enumerable: true, get: () => module.exports.promises.setTimeout });
Object.defineProperty(setImmediate, promisify, { enumerable: true, get: () => module.exports.promises.setImmediate });
module.exports = { setTimeout, setInterval, setImmediate, clearTimeout, clearInterval: clearTimeout, clearImmediate, Timeout, Immediate };
Object.defineProperty(module.exports, 'promises', { enumerable: true, configurable: true, get: () => require('timers/promises') });
