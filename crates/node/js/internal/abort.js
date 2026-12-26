'use strict';
const { fire, defineHandlers } = native('events');
const timers = native('timers');
const make = Symbol('make');

class AbortSignal extends EventTarget {
  #aborted = false;
  #reason = undefined;
  #dependents = [];
  constructor(token) {
    if (token !== make) throw require('internal/errors').illegalConstructor();
    super();
  }
  get aborted() { return this.#aborted; }
  get reason() { return this.#reason; }
  throwIfAborted() { if (this.#aborted) throw this.#reason; }
  static [make](signal, reason) {
    if (signal.#aborted) return;
    signal.#aborted = true;
    signal.#reason = reason === undefined ? new DOMException('This operation was aborted', 'AbortError') : reason;
    for (const d of signal.#dependents) AbortSignal[make](d, signal.#reason);
    signal.#dependents = [];
    fire(signal, 'Event', 'abort');
  }
  static abort(reason) {
    const s = new AbortSignal(make);
    AbortSignal[make](s, reason);
    return s;
  }
  static timeout(ms) {
    const s = new AbortSignal(make);
    const id = timers.setTimeout(() => AbortSignal[make](s, new DOMException('The operation was aborted due to timeout', 'TimeoutError')), ms);
    timers.setRef(id, false);
    return s;
  }
  static any(signals) {
    const s = new AbortSignal(make);
    signals = [...signals];
    const done = signals.find((x) => x.aborted);
    if (done) AbortSignal[make](s, done.reason);
    else for (const x of signals) x.#dependents.push(s);
    return s;
  }
  get [Symbol.toStringTag]() { return 'AbortSignal'; }
}
defineHandlers(AbortSignal.prototype, ['abort']);

class AbortController {
  #signal = new AbortSignal(make);
  get signal() { return this.#signal; }
  abort(reason) { AbortSignal[make](this.#signal, reason); }
  get [Symbol.toStringTag]() { return 'AbortController'; }
}
Object.assign(exports, { AbortSignal, AbortController });
