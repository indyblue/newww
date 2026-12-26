'use strict';
// The engine carries one value, the async context, along promises and callbacks. Here it is an
// immutable Map from storage to store.
const { asyncContext, setAsyncContext } = native('inspect');
const { checkFunction, checkString } = require('internal/errors');

function runWith(context, f, self, args) {
  const outer = asyncContext();
  setAsyncContext(context);
  try { return Reflect.apply(f, self, args); } finally { setAsyncContext(outer); }
}
class AsyncLocalStorage {
  #default; #enabled = true;
  constructor({ defaultValue, name = '' } = {}) { this.#default = defaultValue; this.name = name; }
  static bind(f) { return AsyncResource.bind(f); }
  static snapshot() {
    const context = asyncContext();
    return (f, ...args) => runWith(context, f, undefined, args);
  }
  #with(store) { return new Map(asyncContext()).set(this, store); }
  run(store, f, ...args) { this.#enabled = true; return runWith(this.#with(store), f, undefined, args); }
  exit(f, ...args) {
    const m = new Map(asyncContext());
    m.delete(this);
    return runWith(m, f, undefined, args);
  }
  enterWith(store) { this.#enabled = true; setAsyncContext(this.#with(store)); }
  getStore() { const m = asyncContext(); return this.#enabled && m?.has(this) ? m.get(this) : this.#default; }
  disable() { this.#enabled = false; }
}
let lastId = 1;
class AsyncResource {
  #context = asyncContext(); #id = ++lastId;
  constructor(type) { checkString(type, 'type'); this.type = type; }
  asyncId() { return this.#id; }
  triggerAsyncId() { return 1; }
  emitDestroy() { return this; }
  runInAsyncScope(f, self, ...args) { return runWith(this.#context, f, self, args); }
  bind(f, self) {
    checkFunction(f, 'fn');
    const resource = this;
    return Object.defineProperty(function (...args) { return resource.runInAsyncScope(f, self ?? this, ...args); }, 'length', { value: f.length, configurable: true });
  }
  static bind(f, type, self) { return new AsyncResource(type || f.name || 'bound-anonymous-fn').bind(f, self); }
}
module.exports = {
  AsyncLocalStorage, AsyncResource,
  // Hooks are never called; resource tracking would slow everything down.
  createHook: () => ({ enable() { return this; }, disable() { return this; } }),
  executionAsyncId: () => 1, triggerAsyncId: () => 0, executionAsyncResource: () => ({}),
  asyncWrapProviders: Object.freeze({ __proto__: null }),
};
