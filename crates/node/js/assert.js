'use strict';
const { inspect } = require('internal/inspect');
const { equal: deep, partial } = require('internal/deep_equal');
const { codedError, invalidArgType, checkFunction, describe } = require('internal/errors');

const show = (v) => inspect(v, { depth: 1000, maxArrayLength: Infinity, maxStringLength: Infinity, sorted: true, breakLength: Infinity, compact: false, customInspect: false, getters: true });
/** Line diff in Node's style: `+` actual, `-` expected. */
function diff(actual, expected) {
  const a = show(actual).split('\n'), b = show(expected).split('\n');
  if (a.length * b.length > 4e6) return `${a.slice(0, 50).join('\n')}\n\nshould equal\n\n${b.slice(0, 50).join('\n')}`;
  const n = a.length, m = b.length, t = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) t[i][j] = a[i] === b[j] ? t[i + 1][j + 1] + 1 : Math.max(t[i + 1][j], t[i][j + 1]);
  const out = [];
  let i = 0, j = 0;
  while (i < n || j < m) {
    if (i < n && j < m && a[i] === b[j]) { out.push([' ', a[i++]]); j++; }
    else if (i < n && (j >= m || t[i + 1][j] >= t[i][j + 1])) out.push(['+', a[i++]]);
    else out.push(['-', b[j++]]);
  }
  // Keep a few lines of context around changes.
  const keep = out.map((_, k) => out.slice(Math.max(0, k - 2), k + 3).some((l) => l[0] !== ' '));
  const lines = [];
  out.forEach(([s, l], k) => { if (keep[k]) lines.push(`${s} ${l}`); else if (lines.at(-1) !== '...') lines.push('...'); });
  return `+ actual - expected\n\n${lines.join('\n')}\n`;
}
const oneLine = (v) => { const s = inspect(v); return s.length < 80 && !s.includes('\n'); };
const noText = (v) => (typeof v === 'string' ? undefined : invalidArgType('string', 'string', v).message);
const isObject = (v) => typeof v === 'object' && v !== null;
const unequal = (v) => { const s = show(v); return s.includes('\n') || s.length > 50 ? `\n\n${s}${s.includes('\n') ? '\n' : ''}` : ` ${s}`; };
const MESSAGES = {
  strictEqual(a, b) {
    if (isObject(a) && isObject(b) && show(a) === show(b)) return `Values have same structure but are not reference-equal:\n\n${show(a)}\n`;
    return `Expected values to be strictly equal:\n${isObject(a) || isObject(b) || !oneLine(a) || !oneLine(b) ? diff(a, b) : `\n${inspect(a)} !== ${inspect(b)}\n`}`;
  },
  deepStrictEqual: (a, b) => `Expected values to be strictly deep-equal:\n${diff(a, b)}`,
  partialDeepStrictEqual: (a, b) => `Expected values to be partially and strictly deep-equal:\n${diff(a, b)}`,
  deepEqual: (a, b) => `Expected values to be loosely deep-equal:\n\n${show(a)}\n\nshould loosely deep-equal\n\n${show(b)}`,
  notStrictEqual: (a) => `Expected "actual" to be ${isObject(a) || typeof a === 'function' ? 'not reference-equal to "expected"' : 'strictly unequal to'}:${unequal(a)}`,
  notDeepStrictEqual: (a) => `Expected "actual" not to be strictly deep-equal to:${unequal(a)}`,
  notDeepEqual: (a) => `Expected "actual" not to be loosely deep-equal to:${unequal(a)}`,
};
class AssertionError extends Error {
  constructor(options) {
    if (options === null || typeof options !== 'object') throw invalidArgType('options', 'Object', options);
    const { actual, expected, operator = 'fail', message, stackStartFn } = options;
    super(message !== undefined ? String(message) : MESSAGES[operator]?.(actual, expected) ?? `${inspect(actual)} ${operator} ${inspect(expected)}`);
    Object.defineProperty(this, 'name', { value: 'AssertionError', enumerable: false, writable: true, configurable: true });
    this.generatedMessage = message === undefined;
    this.code = 'ERR_ASSERTION';
    this.actual = actual;
    this.expected = expected;
    this.operator = operator;
    Error.captureStackTrace(this, stackStartFn);
    Object.defineProperty(this, 'stack', { value: this.stack.replace(/^AssertionError/, 'AssertionError [ERR_ASSERTION]'), enumerable: false, writable: true, configurable: true });
  }
  toString() { return `${this.name} [${this.code}]: ${this.message}`; }
}
const { isNativeError, isRegExp } = require('util/types');
const isError = (e) => isNativeError(e) || e instanceof Error;
/** The message that a caller gave: a text with values for `%s` and the like, or a function. */
function messageOf([message, ...values], actual, expected) {
  if (typeof message === 'function') {
    if (values.length) throw codedError(TypeError, 'ERR_AMBIGUOUS_ARGUMENT', 'The "message" argument is ambiguous. Only a text can have further values.');
    try { message = message(actual, expected); } catch { return undefined; }
    return typeof message === 'string' ? message : undefined;
  }
  if (message !== undefined && typeof message !== 'string' && !isError(message)) throw invalidArgType('message', ['string', 'function', 'Error'], message);
  if (isError(message) && values.length) throw codedError(TypeError, 'ERR_AMBIGUOUS_ARGUMENT', 'The "message" argument is ambiguous. An error cannot have further values.');
  return values.length ? require('internal/inspect').format(message, ...values) : message;
}
function fail(message, o) {
  if (isError(message)) throw message;
  throw new AssertionError({ ...o, message });
}

/** The source of the failed call to `fn`, as `assert.ok(a === b)` says more than `false`. */
function callText(e) {
  const m = /\(?((?:file:\/\/)?\/[^()]*?):(\d+):(\d+)\)?$/m.exec(String(e.stack).split('\n').find((l) => /^\s+at /.test(l) && !l.includes('node:')) ?? '');
  if (!m) return undefined;
  try {
    const text = require('fs').readFileSync(m[1].startsWith('file:') ? new URL(m[1]) : m[1], 'utf8').split('\n').slice(m[2] - 1).join('\n');
    // The place is that of the parenthesis, or of `ok` in `assert.ok()`.
    const from = text.slice(0, m[3] - 1).search(/[\w$.]+\s*$/);
    if (from < 0) return undefined;
    // Up to the matching parenthesis; those in strings and the like may mislead.
    for (let i = text.indexOf('(', from), depth = 0; i < Math.min(text.length, from + 500); i++) {
      if (text[i] === '(') depth++;
      else if (text[i] === ')' && --depth === 0) return text.slice(from, i + 1);
    }
  } catch { /* Not a file, or translated from TypeScript. */ }
  return undefined;
}

function assert(...args) { innerOk(assert, args); }
function innerOk(fn, args) {
  if (args[0]) return;
  let message = messageOf(args.slice(1), args[0], true);
  const given = message !== undefined;
  if (args.length === 0) message = 'No value argument passed to `assert.ok()`';
  if (isError(message)) throw message;
  const e = new AssertionError({ message: message ?? '', actual: args[0], expected: true, operator: '==', stackStartFn: fn });
  if (message == null) {
    const old = e.stack;
    e.message = `The expression evaluated to a falsy value:\n\n  ${callText(e) ?? `${fn === assert ? 'assert' : 'assert.ok'}(${inspect(args[0])})`}\n`;
    e.stack = old.replace(/^.*\n?/, (l) => `${l.trimEnd().replace(/:$/, '')}: ${e.message}\n`);
  }
  e.generatedMessage = !given;
  throw e;
}
function compare(name, test, loose) {
  const f = {
    [name](actual, expected, ...message) {
      if (arguments.length < 2) throw codedError(TypeError, 'ERR_MISSING_ARGS', 'The "actual" and "expected" arguments must be specified');
      if (!test(actual, expected)) fail(messageOf(message, actual, expected), { actual, expected, operator: loose ?? name, stackStartFn: f });
    },
  }[name];
  return f;
}
const isAsync = (v) => v !== null && typeof v === 'object' && typeof v.then === 'function';

/** Whether the thrown value `e` matches what the caller expects. */
function matchesError(e, expected, message, fn) {
  if (expected === undefined) return;
  if (typeof expected === 'function') {
    if (expected.prototype !== undefined && e instanceof expected) return;
    if (Error.isPrototypeOf(expected) || expected === Error) {
      fail(message ?? `The error is expected to be an instance of "${expected.name}". Received ${e instanceof Error ? `"${e.name}"\n\nError message:\n\n${e.message}` : `"${inspect(e)}"`}`, { actual: e, expected, operator: fn.name, stackStartFn: fn });
    }
    const r = Reflect.apply(expected, {}, [e]);
    if (r !== true) fail(message ?? `The ${expected.name ? `"${expected.name}" ` : ''}validation function is expected to return "true". Received ${inspect(r)}\n\nCaught error:\n\n${e}`, { actual: e, expected, operator: fn.name, stackStartFn: fn });
    return;
  }
  if (isRegExp(expected)) {
    if (expected.test(String(e))) return;
    fail(message ?? `The input did not match the regular expression ${inspect(expected)}. Input:\n\n${inspect(String(e))}\n`, { actual: e, expected, operator: fn.name, stackStartFn: fn });
  }
  if (e === null || typeof e !== 'object') {
    const err = new AssertionError({ message, actual: e, expected, operator: 'deepStrictEqual', stackStartFn: fn });
    err.operator = fn.name;
    throw err;
  }
  const keys = Object.keys(expected);
  if (expected instanceof Error) keys.push('name', 'message');
  else if (!keys.length) throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', "The argument 'error' may not be an empty object. Received {}");
  for (const k of keys) {
    if (typeof e[k] === 'string' && expected[k] instanceof RegExp && expected[k].test(e[k])) continue;
    if (!(k in e) || !deep(e[k], expected[k], true)) {
      const pick = (o) => Object.fromEntries(keys.filter((x) => x in o).map((x) => [x, o[x] instanceof RegExp && typeof e[x] === 'string' && o[x].test(e[x]) ? e[x] : o[x]]));
      const [a, b] = [pick(e), pick(expected)];
      if (message !== undefined) fail(message, { actual: e, expected, operator: fn.name, stackStartFn: fn });
      const err = new AssertionError({ message: `Expected values to be strictly deep-equal:\n${diff(a, b)}`, actual: e, expected, operator: fn.name, stackStartFn: fn });
      err.generatedMessage = true;
      throw err;
    }
  }
}
const NONE = Symbol('none');
function expectThrow(fn, e, expected, message) {
  if (typeof expected === 'string') { message = expected; expected = undefined; }
  if (e === NONE) {
    const kind = fn === assert.rejects ? 'rejection' : 'exception';
    fail(message instanceof Error ? message : `Missing expected ${kind}${expected?.name ? ` (${expected.name})` : ''}${message ? `: ${message}` : '.'}`, { actual: undefined, expected, operator: fn.name, stackStartFn: fn });
  }
  matchesError(e, expected, message, fn);
}
function expectNone(fn, e, expected, message) {
  if (typeof expected === 'string') { message = expected; expected = undefined; }
  if (expected && !(e instanceof expected)) throw e;
  fail(`Got unwanted ${fn === assert.doesNotReject ? 'rejection' : 'exception'}${message ? `: ${message}` : '.'}\nActual message: "${e?.message}"`, { actual: e, expected, operator: fn.name, stackStartFn: fn });
}
const caught = (f) => { checkFunction(f, 'fn'); try { f(); } catch (e) { return e; } return NONE; };
async function rejected(p) {
  if (typeof p === 'function') {
    p = p();
    if (!isAsync(p)) throw codedError(TypeError, 'ERR_INVALID_RETURN_VALUE', `Expected instance of Promise to be returned from the "promiseFn" function but got ${describe(p)}.`);
  } else if (!isAsync(p)) throw invalidArgType('promiseFn', ['function', 'Promise'], p);
  try { await p; } catch (e) { return e; }
  return NONE;
}
Object.assign(assert, {
  AssertionError,
  ok(...args) { innerOk(assert.ok, args); },
  fail(message = 'Failed') {
    if (isError(message)) throw message;
    const e = new AssertionError({ message, operator: 'fail', stackStartFn: assert.fail });
    e.generatedMessage = arguments.length === 0;
    throw e;
  },
  equal: compare('equal', (a, b) => a == b || (a !== a && b !== b), '=='),
  notEqual: compare('notEqual', (a, b) => !(a == b || (a !== a && b !== b)), '!='),
  strictEqual: compare('strictEqual', Object.is),
  notStrictEqual: compare('notStrictEqual', (a, b) => !Object.is(a, b)),
  deepEqual: compare('deepEqual', (a, b) => deep(a, b, false)),
  notDeepEqual: compare('notDeepEqual', (a, b) => !deep(a, b, false)),
  deepStrictEqual: compare('deepStrictEqual', (a, b) => deep(a, b, true)),
  notDeepStrictEqual: compare('notDeepStrictEqual', (a, b) => !deep(a, b, true)),
  partialDeepStrictEqual: compare('partialDeepStrictEqual', partial),
  throws(f, expected, message) { expectThrow(assert.throws, caught(f), expected, message); },
  async rejects(p, expected, message) { expectThrow(assert.rejects, await rejected(p), expected, message); },
  doesNotThrow(f, expected, message) { const e = caught(f); if (e !== NONE) expectNone(assert.doesNotThrow, e, expected, message); },
  async doesNotReject(p, expected, message) { const e = await rejected(p); if (e !== NONE) expectNone(assert.doesNotReject, e, expected, message); },
  ifError(e) {
    if (e === null || e === undefined) return;
    const err = new AssertionError({ actual: e, expected: null, operator: 'ifError', message: `ifError got unwanted exception: ${typeof e === 'object' && typeof e.message === 'string' ? e.message || e.constructor?.name || '' : inspect(e)}`, stackStartFn: assert.ifError });
    err.generatedMessage = true;
    throw err;
  },
  match(s, re, ...message) {
    if (!isRegExp(re)) throw invalidArgType('regexp', 'RegExp', re);
    if (typeof s !== 'string' || !re.test(s)) fail(messageOf(message, s, re) ?? noText(s) ?? `The input did not match the regular expression ${inspect(re)}. Input:\n\n${inspect(s)}\n`, { actual: s, expected: re, operator: 'match', stackStartFn: assert.match });
  },
  doesNotMatch(s, re, ...message) {
    if (!isRegExp(re)) throw invalidArgType('regexp', 'RegExp', re);
    if (typeof s !== 'string' || re.test(s)) fail(messageOf(message, s, re) ?? noText(s) ?? `The input was expected to not match the regular expression ${inspect(re)}. Input:\n\n${inspect(s)}\n`, { actual: s, expected: re, operator: 'doesNotMatch', stackStartFn: assert.doesNotMatch });
  },
});
function strict(...args) { innerOk(strict, args); }
assert.strict = Object.assign(strict, assert, { equal: assert.strictEqual, deepEqual: assert.deepStrictEqual, notEqual: assert.notStrictEqual, notDeepEqual: assert.notDeepStrictEqual });
strict.strict = strict;
module.exports = assert;
