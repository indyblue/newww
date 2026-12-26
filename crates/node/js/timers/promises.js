'use strict';
const timers = require('timers');
const { AbortError, illegalConstructor, invalidThis, checkSignal } = require('internal/errors');
function wait(start, clear, value, { signal, ref = true } = {}) {
  return new Promise((resolve, reject) => {
    checkSignal(signal);
    if (signal?.aborted) throw new AbortError(undefined, { cause: signal.reason });
    const onAbort = () => { clear(timer); reject(new AbortError(undefined, { cause: signal.reason })); };
    const timer = start(() => { signal?.removeEventListener('abort', onAbort); resolve(value); });
    if (!ref) timer.unref();
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}
const setTimeout = (ms, value, options) => wait((f) => timers.setTimeout(f, ms), timers.clearTimeout, value, options);
const setImmediate = (value, options) => wait(timers.setImmediate, timers.clearImmediate, value, options);
async function* setInterval(ms, value, { signal, ref = true } = {}) {
  checkSignal(signal);
  signal?.throwIfAborted();
  let pending = 0, wake, aborted = false;
  const timer = timers.setInterval(() => { pending++; wake?.(); }, ms);
  if (!ref) timer.unref();
  const onAbort = () => { aborted = true; wake?.(); };
  signal?.addEventListener('abort', onAbort, { once: true });
  try {
    for (;;) {
      if (!pending && !aborted) await new Promise((r) => { wake = r; });
      if (aborted) throw new AbortError(undefined, { cause: signal.reason });
      for (; pending > 0; pending--) yield value;
    }
  } finally {
    timers.clearInterval(timer);
    signal?.removeEventListener('abort', onAbort);
  }
}
const make = Symbol('make');
class Scheduler {
  #own = true;
  constructor(token) { if (token !== make) throw illegalConstructor(); }
  static #check(o) { if (!(#own in o)) throw invalidThis('Scheduler'); }
  wait(ms, options) { Scheduler.#check(this); return setTimeout(ms, undefined, options); }
  yield() { Scheduler.#check(this); return setImmediate(); }
}
module.exports = { setTimeout, setImmediate, setInterval, scheduler: new Scheduler(make) };
