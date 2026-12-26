'use strict';
// Errors with Node's `code` property.
function codedError(Base, code, message, extra) {
  const e = new Base(message);
  e.code = code;
  Object.defineProperty(e, 'toString', { value() { return `${this.name} [${code}]: ${this.message}`; }, writable: true, configurable: true });
  // `TypeError [CODE]: message` in the stack, as Node prints it.
  Object.defineProperty(e, 'stack', { value: String(e.stack).replace(e.name, `${e.name} [${code}]`), writable: true, configurable: true });
  return extra ? Object.assign(e, extra) : e;
}
const inspect = (v, options) => require('internal/inspect').inspect(v, options);
function describe(v) {
  if (v === null || v === undefined) return String(v);
  if (typeof v === 'function') return `function ${v.name}`;
  if (typeof v === 'object') return v.constructor?.name ? `an instance of ${v.constructor.name}` : inspect(v, { depth: -1 });
  const s = inspect(v, { colors: false });
  return `type ${typeof v} (${s.length > 28 ? `${s.slice(0, 25)}...` : s})`;
}
const list = (l) => (l.length < 3 ? l.join(' or ') : `${l.slice(0, -1).join(', ')}, or ${l.at(-1)}`);
/** `"name" argument`, `"some.name" property`, or as it is for `first argument`. */
const subject = (name) => (name.endsWith(' argument') ? name : `"${name}" ${name.includes('.') ? 'property' : 'argument'}`);
const TYPES = ['string', 'number', 'function', 'object', 'boolean', 'bigint', 'symbol', 'Function', 'Object'];
/** `expected`: types, classes, or other words such as `Array-like Object`. */
function invalidArgType(name, expected, v) {
  expected = [].concat(expected);
  const types = expected.filter((t) => TYPES.includes(t)).map((t) => t.toLowerCase());
  const classes = expected.filter((t) => !TYPES.includes(t) && /^[A-Z]\w*$/.test(t)), others = expected.filter((t) => !TYPES.includes(t) && !/^[A-Z]\w*$/.test(t));
  if (classes.length && types.includes('object')) { types.splice(types.indexOf('object'), 1); classes.push('Object'); }
  const parts = [];
  if (types.length) parts.push(`${types.length > 1 ? 'one of' : 'of'} type ${list(types)}`);
  if (classes.length) parts.push(`an instance of ${list(classes)}`);
  if (others.length) parts.push(others.length > 1 ? `one of ${list(others)}` : `${/[A-Z]/.test(others[0]) ? 'an ' : ''}${others[0]}`);
  return codedError(TypeError, 'ERR_INVALID_ARG_TYPE', `The ${subject(name)} must be ${parts.join(' or ')}. Received ${describe(v)}`);
}
function outOfRange(name, range, v) {
  let s = inspect(v);
  // Large numbers are easier to read like this: 4_294_967_296
  if ((Number.isInteger(v) && Math.abs(v) > 2 ** 32) || (typeof v === 'bigint' && (v > 2n ** 32n || v < -(2n ** 32n)))) s = s.replace(/\B(?=(?:\d{3})+n?$)/g, '_');
  return codedError(RangeError, 'ERR_OUT_OF_RANGE', `The value of "${name}" is out of range. It must be ${range}. Received ${s}`);
}
function invalidArgValue(name, v, why = 'is invalid') {
  const s = inspect(v);
  return codedError(TypeError, 'ERR_INVALID_ARG_VALUE', `The ${name.includes('.') ? 'property' : 'argument'} '${name}' ${why}. Received ${s.length > 128 ? `${s.slice(0, 128)}...` : s}`);
}
class AbortError extends Error {
  constructor(message = 'The operation was aborted', options) {
    if (options !== undefined && typeof options !== 'object') throw invalidArgType('options', 'Object', options);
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
const checkBoolean = (v, name) => { if (typeof v !== 'boolean') throw invalidArgType(name, 'boolean', v); };
const checkObject = (v, name) => { if (v === null || typeof v !== 'object' || Array.isArray(v)) throw invalidArgType(name, 'Object', v); };
/** A number, whole or not. */
function checkNumber(n, name, min, max) {
  if (typeof n !== 'number') throw invalidArgType(name, 'number', n);
  if (n < min || n > max || ((min !== undefined || max !== undefined) && Number.isNaN(n))) throw outOfRange(name, [min !== undefined && `>= ${min}`, max !== undefined && `<= ${max}`].filter(Boolean).join(' && '), n);
}
const checkOneOf = (v, name, all) => { if (!all.includes(v)) throw invalidArgValue(name, v, `must be one of: ${all.map((x) => (typeof x === 'string' ? `'${x}'` : String(x))).join(', ')}`); };
const illegalConstructor = () => codedError(TypeError, 'ERR_ILLEGAL_CONSTRUCTOR', 'Illegal constructor');
const invalidThis = (name) => codedError(TypeError, 'ERR_INVALID_THIS', `Value of "this" must be of type ${name}`);
/** Throws unless there are as many arguments as names. */
function checkCount(args, ...names) {
  if (args.length >= names.length) return;
  const all = names.map((n) => `"${n}"`), last = all.pop();
  throw codedError(TypeError, 'ERR_MISSING_ARGS', `The ${all.length ? `${all.join(', ')}${all.length > 1 ? ',' : ''} and ` : ''}${last} argument${all.length ? 's' : ''} must be specified`);
}
module.exports = { illegalConstructor, invalidThis, checkCount, describe, checkBoolean, checkObject, checkNumber, checkOneOf, codedError, invalidArgType, invalidArgValue, outOfRange, AbortError, checkFunction, checkString, checkInteger, checkSignal };
