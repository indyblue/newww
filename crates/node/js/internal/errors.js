'use strict';
// Errors with Node's `code` property.
function codedError(Base, code, message, extra) {
  const e = new Base(message);
  e.code = code;
  // `TypeError [CODE]: message` in the stack, as Node prints it.
  Object.defineProperty(e, 'stack', { value: String(e.stack).replace(e.name, `${e.name} [${code}]`), writable: true, configurable: true });
  return extra ? Object.assign(e, extra) : e;
}
function describe(v) {
  if (v === null || v === undefined) return ` Received ${v}`;
  if (typeof v === 'function') return ` Received function ${v.name}`;
  if (typeof v === 'object') return v.constructor?.name ? ` Received an instance of ${v.constructor.name}` : ' Received an object';
  let s = typeof v === 'string' ? `'${v}'` : String(v);
  if (s.length > 28) s = `${s.slice(0, 25)}...`;
  return ` Received type ${typeof v} (${s})`;
}
const list = (l) => (l.length < 3 ? l.join(' or ') : `${l.slice(0, -1).join(', ')}, or ${l.at(-1)}`);
function invalidArgType(name, expected, v) {
  const kinds = ['string', 'number', 'function', 'object', 'boolean', 'bigint', 'Object'];
  expected = [].concat(expected);
  const types = expected.filter((t) => kinds.includes(t)), classes = expected.filter((t) => !kinds.includes(t));
  const parts = [];
  if (types.length) parts.push(`of type ${list(types)}`);
  if (classes.length) parts.push(`an instance of ${list(classes)}`);
  const what = name.includes('.') ? 'property' : 'argument';
  return codedError(TypeError, 'ERR_INVALID_ARG_TYPE', `The "${name}" ${what} must be ${parts.join(' or ')}.${describe(v)}`);
}
const outOfRange = (name, range, v) =>
  codedError(RangeError, 'ERR_OUT_OF_RANGE', `The value of "${name}" is out of range. It must be ${range}. Received ${typeof v === 'string' ? `'${v}'` : String(v)}`);
const invalidArgValue = (name, v, why = 'is invalid') =>
  codedError(TypeError, 'ERR_INVALID_ARG_VALUE', `The ${name.includes('.') ? 'property' : 'argument'} '${name}' ${why}. Received ${require('internal/inspect').inspect(v)}`);
class AbortError extends Error {
  constructor(message = 'The operation was aborted', options) {
    super(message, options);
    this.name = 'AbortError';
    this.code = 'ABORT_ERR';
  }
}
const checkFunction = (f, name = 'callback') => { if (typeof f !== 'function') throw invalidArgType(name, 'function', f); };
const checkString = (s, name) => { if (typeof s !== 'string') throw invalidArgType(name, 'string', s); };
function checkInteger(n, name, min = Number.MIN_SAFE_INTEGER, max = Number.MAX_SAFE_INTEGER) {
  if (typeof n !== 'number') throw invalidArgType(name, 'number', n);
  if (!Number.isInteger(n)) throw outOfRange(name, 'an integer', n);
  if (n < min || n > max) throw outOfRange(name, `>= ${min} && <= ${max}`, n);
}
function checkSignal(s, name = 'options.signal') {
  if (s !== undefined && (s === null || typeof s !== 'object' || !('aborted' in s))) throw invalidArgType(name, 'AbortSignal', s);
}
module.exports = { codedError, invalidArgType, invalidArgValue, outOfRange, AbortError, checkFunction, checkString, checkInteger, checkSignal };
