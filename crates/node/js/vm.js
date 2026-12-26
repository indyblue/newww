'use strict';
// Contexts are realms of their own. The object given to `createContext` is not the global
// object of its realm: its properties are copied there before a script runs, and back after.
const n = native('vm');
const { codedError, invalidArgType } = require('internal/errors');
const contexts = new WeakMap();
const isContext = (o) => { if (o === null || typeof o !== 'object') throw invalidArgType('object', 'Object', o); return contexts.has(o); };
function createContext(o = {}) {
  if (o === null || (typeof o !== 'object' && typeof o !== 'symbol')) throw invalidArgType('contextObject', 'Object', o);
  if (typeof o === 'symbol') o = {};
  if (contexts.has(o)) return o;
  const realm = n.newRealm(), global = n.global(realm);
  contexts.set(o, { realm, global, own: new Set(Reflect.ownKeys(global)) });
  return o;
}
const same = (a, b) => a && b && Object.is(a.value, b.value) && a.get === b.get && a.set === b.set;
function runIn(code, sandbox, name, timeout) {
  const { realm, global, own } = contexts.get(sandbox), given = new Map();
  for (const k of Reflect.ownKeys(global)) if (!own.has(k) && !Object.hasOwn(sandbox, k)) delete global[k];
  for (const k of Reflect.ownKeys(sandbox)) {
    // References to the sandbox itself mean the global object inside.
    const d = Reflect.getOwnPropertyDescriptor(sandbox, k);
    if (d.value === sandbox) d.value = global;
    d.configurable = true;
    Reflect.defineProperty(global, k, d);
    given.set(k, d);
  }
  try {
    const r = n.run(code, name, realm, timeout);
    return r === global ? sandbox : r;
  } finally {
    for (const k of new Set([...Reflect.ownKeys(global), ...given.keys()])) {
      const now = Reflect.getOwnPropertyDescriptor(global, k), before = given.get(k);
      if (!now) delete sandbox[k];
      else if (before ? !same(now, before) : !own.has(k)) { if (now.value === global) now.value = sandbox; Reflect.defineProperty(sandbox, k, now); }
    }
  }
}
const settings = (o) => (typeof o === 'string' ? { filename: o } : o ?? {});
class Script {
  #code; #name;
  constructor(code, options) {
    this.#code = `${code}`;
    this.#name = settings(options).filename ?? 'evalmachine.<anonymous>';
    n.check(this.#code);
    this.cachedDataRejected = undefined;
    this.sourceMapURL = /\/\/[#@] sourceMappingURL=(\S+)\s*$/.exec(this.#code)?.[1];
  }
  runInThisContext(o) { return n.run(this.#code, this.#name, undefined, settings(o).timeout ?? 0); }
  runInContext(context, o) { if (!isContext(context)) throw invalidArgType('contextifiedObject', 'vm.Context', context); return runIn(this.#code, context, this.#name, settings(o).timeout ?? 0); }
  runInNewContext(o, options) { return this.runInContext(createContext(o), options); }
  createCachedData() { return Buffer.alloc(0); }
}
module.exports = {
  Script, createContext, isContext,
  createScript: (code, o) => new Script(code, o),
  runInThisContext: (code, o) => new Script(code, o).runInThisContext(o),
  runInContext: (code, context, o) => new Script(code, o).runInContext(context, o),
  runInNewContext: (code, sandbox, o) => new Script(code, o).runInNewContext(sandbox, o),
  compileFunction(code, params = [], o = {}) {
    if (o.parsingContext || o.contextExtensions?.length) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'parsingContext and contextExtensions are not supported');
    return n.compileFunction(params, `${code}`, o.filename ?? '');
  },
  measureMemory: () => Promise.reject(codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Not supported')),
  constants: { __proto__: null, USE_MAIN_CONTEXT_DEFAULT_LOADER: Symbol('vm_dynamic_import_main_context_default'), DONT_CONTEXTIFY: Symbol('vm_context_no_contextify') },
};
