'use strict';
const process = require('process');
const { checkFunction } = require('internal/errors');
const channels = new Map();
class Channel {
  _subscribers = []; #stores = new Map();
  constructor(name) { this.name = name; }
  get hasSubscribers() { return this._subscribers.length > 0 || this.#stores.size > 0; }
  subscribe(f) { checkFunction(f, 'subscription'); this._subscribers = [...this._subscribers, f]; }
  unsubscribe(f) { const i = this._subscribers.indexOf(f); if (i < 0) return false; this._subscribers = this._subscribers.toSpliced(i, 1); return true; }
  bindStore(store, transform) { this.#stores.set(store, transform); }
  unbindStore(store) { return this.#stores.delete(store); }
  publish(m) { for (const f of this._subscribers) try { f(m, this.name); } catch (e) { process.nextTick(() => { throw e; }); } }
  runStores(data, f, self, ...args) {
    let run = () => { this.publish(data); return Reflect.apply(f, self, args); };
    for (const [store, transform] of this.#stores) { const next = run; run = () => store.run(transform ? transform(data) : data, next); }
    return run();
  }
}
const channel = (name) => { let c = channels.get(name); if (!c) channels.set(name, c = new Channel(name)); return c; };
const EVENTS = ['start', 'end', 'asyncStart', 'asyncEnd', 'error'];
class TracingChannel {
  constructor(names) { for (const e of EVENTS) this[e] = typeof names === 'string' ? channel(`tracing:${names}:${e}`) : names[e]; }
  get hasSubscribers() { return EVENTS.some((e) => this[e].hasSubscribers); }
  subscribe(h) { for (const e of EVENTS) if (h[e]) this[e].subscribe(h[e]); }
  unsubscribe(h) { return EVENTS.every((e) => !h[e] || this[e].unsubscribe(h[e])); }
  traceSync(f, c = {}, self, ...args) {
    return this.start.runStores(c, () => {
      try { return (c.result = Reflect.apply(f, self, args)); } catch (e) { c.error = e; this.error.publish(c); throw e; } finally { this.end.publish(c); }
    });
  }
  tracePromise(f, c = {}, self, ...args) {
    const settle = (k, v) => { c[k] = v; if (k === 'error') this.error.publish(c); this.asyncStart.publish(c); this.asyncEnd.publish(c); };
    return this.start.runStores(c, () => {
      try { return Promise.resolve(Reflect.apply(f, self, args)).then((v) => { settle('result', v); return v; }, (e) => { settle('error', e); throw e; }); } catch (e) { c.error = e; this.error.publish(c); throw e; } finally { this.end.publish(c); }
    });
  }
  traceCallback(f, at = -1, c = {}, self, ...args) {
    const cb = args.at(at), me = this;
    args.splice(at, 1, function (e, r) { if (e) { c.error = e; me.error.publish(c); } else c.result = r; me.asyncStart.runStores(c, () => { try { return Reflect.apply(cb, this, [e, r]); } finally { me.asyncEnd.publish(c); } }); });
    return this.start.runStores(c, () => { try { return Reflect.apply(f, self, args); } catch (e) { c.error = e; this.error.publish(c); throw e; } finally { this.end.publish(c); } });
  }
}
module.exports = { Channel, channel, hasSubscribers: (n) => channels.get(n)?.hasSubscribers ?? false, subscribe: (n, f) => channel(n).subscribe(f), unsubscribe: (n, f) => channel(n).unsubscribe(f), tracingChannel: (n) => new TracingChannel(n) };
