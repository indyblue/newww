'use strict';
// Reading stacks, and V8's `Error.prepareStackTrace`, which is installed when a script first sets it.
const process = require('process');
class CallSite {
  #s;
  constructor(s) { this.#s = s; }
  getFileName() { return this.#s.file; }
  getScriptNameOrSourceURL() { return this.#s.file; }
  getLineNumber() { return this.#s.line; }
  getColumnNumber() { return this.#s.column; }
  getFunctionName() { return this.#s.name; }
  getMethodName() { return this.#s.name; }
  getTypeName() { return null; }
  getThis() { return undefined; }
  getFunction() { return undefined; }
  getEvalOrigin() { return undefined; }
  getScriptHash() { return ''; }
  getEnclosingLineNumber() { return this.#s.line; }
  getEnclosingColumnNumber() { return this.#s.column; }
  getPosition() { return 0; }
  getPromiseIndex() { return null; }
  isNative() { return false; }
  isToplevel() { return true; }
  isEval() { return false; }
  isConstructor() { return false; }
  isAsync() { return false; }
  isPromiseAll() { return false; }
  toString() { const { name, file, line, column } = this.#s; return name ? `${name} (${file}:${line}:${column})` : `${file}:${line}:${column}`; }
}
/** Text of a stack as call sites. */
function sites(stack) {
  const out = [];
  for (const l of stack.split('\n')) {
    const m = /^ {4}at (?:(.*) \()?(.*):(\d+):(\d+)\)?$/.exec(l);
    if (m) out.push(new CallSite({ name: m[1] ?? null, file: m[2], line: +m[3], column: +m[4] }));
  }
  return out;
}
exports.sites = sites;
/** The place outside of our own modules that called us. */
exports.location = () => {
  for (const line of String(new Error().stack).split('\n')) {
    const m = line.includes('node:') ? null : /\(?((?:file:\/\/)?\/[^()]*?):(\d+):(\d+)\)?$/.exec(line);
    if (m) return { file: m[1].startsWith('file:') ? require('url').fileURLToPath(m[1]) : m[1], line: +m[2], column: +m[3] };
  }
  return { file: process.argv[1] ?? `${process.cwd()}/[eval]`, line: 1, column: 1 };
};
exports.install = (prepare) => {
  Object.defineProperty(Error, 'prepareStackTrace', { value: prepare, writable: true, configurable: true });
  const { captureStackTrace: capture } = Error, prepared = new WeakMap();
  const { get, set } = Object.getOwnPropertyDescriptor(Error.prototype, 'stack');
  Object.defineProperty(Error, 'captureStackTrace', { writable: true, configurable: true, value: function captureStackTrace(o, above) {
    capture(o, above ?? captureStackTrace);
    if (typeof Error.prepareStackTrace === 'function') Object.defineProperty(o, 'stack', { value: Error.prepareStackTrace(o, sites(o.stack)), writable: true, configurable: true });
  } });
  Object.defineProperty(Error.prototype, 'stack', { configurable: true, set, get() {
    if (prepared.has(this)) return prepared.get(this);
    const s = Reflect.apply(get, this, []);
    if (typeof Error.prepareStackTrace !== 'function' || typeof s !== 'string') return s;
    // Errors made while preparing get their plain stack.
    prepared.set(this, s);
    const r = Error.prepareStackTrace(this, sites(s));
    prepared.set(this, r);
    return r;
  } });
};
