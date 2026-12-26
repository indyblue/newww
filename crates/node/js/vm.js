'use strict';
// Contexts are realms of their own, whose global object has the properties of the object given
// to `createContext`.
const n = native('vm');
const { codedError, invalidArgType } = require('internal/errors');
const contexts = new WeakMap();
const constants = Object.freeze({ __proto__: null, USE_MAIN_CONTEXT_DEFAULT_LOADER: Symbol('vm_dynamic_import_main_context_default'), DONT_CONTEXTIFY: Symbol('vm_context_no_contextify') });
const isContext = (o) => { if (o === null || typeof o !== 'object') throw invalidArgType('object', 'Object', o); return contexts.has(o); };
function createContext(o = {}) {
  if (o === constants.DONT_CONTEXTIFY) {
    const realm = n.newRealm(), global = n.global(realm);
    contexts.set(global, realm);
    return global;
  }
  if (o === null || typeof o !== 'object') throw invalidArgType('contextObject', 'Object', o);
  if (!contexts.has(o)) contexts.set(o, n.newRealm(o));
  return o;
}
const realmOf = (o, name = 'contextifiedObject') => { if (!isContext(o)) throw invalidArgType(name, 'vm.Context', o); return contexts.get(o); };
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
  runInContext(context, o) { return n.run(this.#code, this.#name, realmOf(context), settings(o).timeout ?? 0); }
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
    if (o.contextExtensions?.length) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'contextExtensions are not supported');
    return n.compileFunction(params, `${code}`, o.filename ?? '', o.parsingContext && realmOf(o.parsingContext, 'options.parsingContext'));
  },
  measureMemory: () => Promise.reject(codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Not supported')),
  constants,
};
