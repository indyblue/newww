'use strict';
// Contexts are realms of their own, whose global object has the properties of the object given
// to `createContext`.
const { Buffer } = require('buffer');
const n = native('vm');
const { codedError, invalidArgType, checkBoolean, checkInteger, checkObject, checkString } = require('internal/errors');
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
/** Checks the options of a script; `filename` may stand for all of them. */
function settings(o = {}) {
  if (typeof o === 'string') return { filename: o };
  checkObject(o, 'options');
  if (o.filename !== undefined) checkString(o.filename, 'options.filename');
  for (const k of ['lineOffset', 'columnOffset']) if (o[k] !== undefined) checkInteger(o[k], `options.${k}`, -(2 ** 31), 2 ** 31 - 1);
  if (o.cachedData !== undefined && !ArrayBuffer.isView(o.cachedData)) throw invalidArgType('options.cachedData', ['Buffer', 'TypedArray', 'DataView'], o.cachedData);
  if (o.produceCachedData !== undefined) checkBoolean(o.produceCachedData, 'options.produceCachedData');
  return o;
}
function timeout(o = {}) {
  if (typeof o === 'string') return 0;
  checkObject(o, 'options');
  if (o.timeout !== undefined) checkInteger(o.timeout, 'options.timeout', 1, 2 ** 32 - 1);
  for (const k of ['displayErrors', 'breakOnSigint']) if (o[k] !== undefined) checkBoolean(o[k], `options.${k}`);
  return o.timeout ?? 0;
}
class Script {
  #code; #name;
  constructor(code, options) {
    this.#code = `${code}`;
    this.#name = settings(options).filename ?? 'evalmachine.<anonymous>';
    n.check(this.#code);
    this.cachedDataRejected = undefined;
    this.sourceMapURL = /\/\/[#@] sourceMappingURL=(\S+)\s*$/.exec(this.#code)?.[1];
  }
  runInThisContext(o) { return n.run(this.#code, this.#name, undefined, timeout(o)); }
  runInContext(context, o) { return n.run(this.#code, this.#name, realmOf(context), timeout(o)); }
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
