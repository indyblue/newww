'use strict';
const { Buffer } = require('buffer');
const process = require('process');
const { codedError, invalidArgType, invalidArgValue, outOfRange, checkBoolean, checkFunction, checkObject, checkString } = require('internal/errors');
const types = require('util/types');
const custom = Symbol.for('nodejs.util.promisify.custom');

function promisify(f) {
  checkFunction(f, 'original');
  if (f[custom]) {
    checkFunction(f[custom], 'util.promisify.custom');
    return Object.defineProperty(f[custom], custom, { value: f[custom], configurable: true });
  }
  const names = f[promisify.args];
  const g = function (...args) {
    return new Promise((resolve, reject) => {
      Reflect.apply(f, this, [...args, (e, ...values) => {
        if (e) reject(e);
        else resolve(names && values.length > 1 ? Object.fromEntries(names.map((n, i) => [n, values[i]])) : values[0]);
      }]);
    });
  };
  Object.setPrototypeOf(g, Object.getPrototypeOf(f));
  Object.defineProperty(g, custom, { value: g, configurable: true });
  return Object.defineProperties(g, Object.getOwnPropertyDescriptors(f));
}
promisify.custom = custom;
/** Names for callbacks with several results. */
promisify.args = Symbol('customPromisifyArgs');

function callbackify(f) {
  checkFunction(f, 'original');
  const g = function (...args) {
    const cb = args.pop();
    checkFunction(cb, 'last argument');
    const back = cb.bind(this);
    Reflect.apply(f, this, args).then((v) => process.nextTick(back, null, v), (e) => {
      process.nextTick(back, e || codedError(Error, 'ERR_FALSY_VALUE_REJECTION', 'Promise was rejected with falsy value', { reason: e }));
    });
  };
  const own = Object.getOwnPropertyDescriptors(f);
  // Both could be replaced by anything.
  if (typeof own.length?.value === 'number') own.length.value++;
  if (typeof own.name?.value === 'string') own.name.value += 'Callbackified';
  return Object.defineProperties(g, own);
}
function inherits(C, Super) {
  if (typeof C !== 'function') throw invalidArgType('ctor', 'function', C);
  if (Super === null || Super === undefined) throw invalidArgType('superCtor', 'function', Super);
  if (Super.prototype === undefined) throw invalidArgType('superCtor.prototype', 'Object', undefined);
  Object.defineProperty(C, 'super_', { value: Super, writable: true, configurable: true });
  Object.setPrototypeOf(C.prototype, Super.prototype);
}
const warned = new Set();
function deprecate(f, msg, code) {
  if (code !== undefined) checkString(code, 'code');
  let done = false;
  const g = function (...args) {
    if (!done && !process.noDeprecation) {
      done = true;
      if (!code || !warned.has(code)) { warned.add(code); process.emitWarning(msg, 'DeprecationWarning', code); }
    }
    return new.target ? Reflect.construct(f, args, new.target) : Reflect.apply(f, this, args);
  };
  Object.setPrototypeOf(g, f);
  if (f.prototype) g.prototype = f.prototype;
  return g;
}
const sections = () => (process.env.NODE_DEBUG ?? '').split(',').filter(Boolean).map((s) => new RegExp(`^${s.replace(/[.+?^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*')}$`, 'i'));
function debuglog(name, cb) {
  const enabled = sections().some((r) => r.test(name));
  const log = (...args) => { if (enabled) process.stderr.write(`${name.toUpperCase()} ${process.pid}: ${module.exports.format(...args)}\n`); };
  Object.defineProperty(log, 'enabled', { get: () => enabled });
  cb?.(log);
  return log;
}
/** The codes that switch a style on and off. */
function styleCodes(s) {
  if (typeof s === 'string' && s[0] === '#') {
    if (!/^#([\da-f]{3}){1,2}$/i.test(s)) throw invalidArgValue('format', s, 'must be a valid hex color (#RGB or #RRGGBB)');
    const hex = s.length === 4 ? s.replace(/[^#]/g, '$&$&') : s;
    return [`38;2;${[1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)).join(';')}`, 39];
  }
  const { codes } = require('internal/inspect');
  if (typeof s !== 'string' || !codes[s]) throw invalidArgValue('format', s, `must be one of: ${Object.keys(codes).map((k) => `'${k}'`).join(', ')}`);
  return codes[s];
}
function wantsColors(stream) {
  const { FORCE_COLOR, NO_COLOR, NODE_DISABLE_COLORS } = process.env;
  if (FORCE_COLOR !== undefined) return FORCE_COLOR !== '0' && FORCE_COLOR !== 'false';
  return stream.isTTY && !NO_COLOR && !NODE_DISABLE_COLORS;
}
function styleText(style, text, options = {}) {
  checkString(text, 'text');
  checkObject(options, 'options');
  const { validateStream = true, stream = process.stdout } = options;
  checkBoolean(validateStream, 'options.validateStream');
  if (validateStream && typeof stream?.write !== 'function') throw invalidArgType('stream', ['ReadableStream', 'WritableStream', 'Stream'], stream);
  const all = [].concat(style).filter((s) => s !== 'none').map(styleCodes);
  if (validateStream && !wantsColors(stream)) return text;
  return all.reduceRight((text, [on, off]) => {
    // A style that ends inside goes back to this one; bold and dim share their end, which has to stay.
    const open = `\x1b[${on}m`, close = `\x1b[${off}m`;
    const inner = text.replaceAll(close, (_, at) => (at + close.length === text.length ? close : off === 22 ? close + open : open));
    return open + inner + close;
  }, text);
}

function convertProcessSignalToExitCode(signal) {
  const { signals } = require('os').constants;
  if (typeof signal !== 'string' || !Object.hasOwn(signals, signal)) throw invalidArgValue('signalCode', signal, `must be one of: ${Object.keys(signals).map((s) => `'${s}'`).join(', ')}`);
  return 128 + signals[signal];
}
function getSystemErrorMap() {
  return new Map(Object.entries(require('os').constants.errno).map(([name, n]) => {
    const [code, text] = native('os').errno(n);
    return [-n, [name, code === name ? text : name]];
  }));
}
/** The code and the text of a (negative) error number of the system. */
function systemError(err) {
  if (typeof err !== 'number') throw invalidArgType('err', 'number', err);
  if (!(Number.isInteger(err) && err < 0)) throw outOfRange('err', 'a negative integer', err);
  return getSystemErrorMap().get(err) ?? [`Unknown system error ${err}`, `Unknown system error ${err}`];
}
function _errnoException(err, syscall, detail) {
  const [code] = systemError(err);
  const e = Object.assign(new Error(`${syscall} ${code}${detail ? ` ${detail}` : ''}`), { errno: err, code, syscall });
  Error.captureStackTrace(e, _errnoException);
  return e;
}
function _exceptionWithHostPort(err, syscall, address, port, local) {
  const e = _errnoException(err, syscall, `${port > 0 ? `${address}:${port}` : address ?? ''}${local ? ` - Local (${local})` : ''}`);
  Error.captureStackTrace(e, _exceptionWithHostPort);
  e.address = address;
  if (port) e.port = port;
  return e;
}
function parseArgs({ args = process.argv.slice(2), options = {}, strict = true, allowPositionals = !strict, allowNegative = false, tokens: wantTokens = false } = {}) {
  const values = Object.create(null), positionals = [], tokens = [];
  const byShort = (c) => Object.keys(options).find((k) => options[k].short === c);
  const fail = (code, msg) => { throw codedError(TypeError, code, msg); };
  const store = (name, rawName, value, index, inlineValue) => {
    let o = options[name];
    if (!o && allowNegative && name.startsWith('no-') && options[name.slice(3)]?.type === 'boolean') { name = name.slice(3); o = options[name]; value = false; }
    tokens.push({ kind: 'option', name, rawName, index, value: value === false || value === true ? undefined : value, inlineValue });
    if (strict) {
      if (!o) fail('ERR_PARSE_ARGS_UNKNOWN_OPTION', `Unknown option '${rawName}'`);
      if (o.type === 'string' && typeof value !== 'string') fail('ERR_PARSE_ARGS_INVALID_OPTION_VALUE', `Option '${rawName} <value>' argument missing`);
      if (o.type === 'boolean' && typeof value === 'string') fail('ERR_PARSE_ARGS_INVALID_OPTION_VALUE', `Option '${rawName}' does not take an argument`);
    }
    if (o?.multiple) (values[name] ??= []).push(value); else values[name] = value;
  };
  for (let i = 0; i < args.length; i++) {
    const a = args[i], start = i;
    const next = (name) => (options[name]?.type === 'string' && args[i + 1] !== undefined && !(strict && /^-./.test(args[i + 1])) ? args[++i] : undefined);
    if (a === '--') {
      tokens.push({ kind: 'option-terminator', index: i });
      for (let j = i + 1; j < args.length; j++) { tokens.push({ kind: 'positional', index: j, value: args[j] }); positionals.push(args[j]); }
      if (args.length > i + 1 && !allowPositionals) fail('ERR_PARSE_ARGS_UNEXPECTED_POSITIONAL', `Unexpected argument '${args[i + 1]}'`);
      break;
    }
    if (a.startsWith('--')) {
      const eq = a.indexOf('=');
      if (eq > 0) store(a.slice(2, eq), a.slice(0, eq), a.slice(eq + 1), start, true);
      else { const v = next(a.slice(2)); store(a.slice(2), a, v ?? true, start, v === undefined ? undefined : false); }
    } else if (/^-./.test(a)) {
      for (let j = 1; j < a.length; j++) {
        const name = byShort(a[j]) ?? a[j];
        if (options[name]?.type === 'string') {
          const inline = a.slice(j + 1), v = inline || next(name);
          store(name, `-${a[j]}`, v ?? true, start, v === undefined ? undefined : !!inline);
          break;
        }
        store(name, `-${a[j]}`, true, start);
      }
    } else {
      if (!allowPositionals) fail('ERR_PARSE_ARGS_UNEXPECTED_POSITIONAL', `Unexpected argument '${a}'. This command does not take positional arguments`);
      tokens.push({ kind: 'positional', index: i, value: a });
      positionals.push(a);
    }
  }
  for (const [k, o] of Object.entries(options)) if (o.default !== undefined && values[k] === undefined) values[k] = o.default;
  return wantTokens ? { values, positionals, tokens } : { values, positionals };
}
function parseEnv(text) {
  checkString(text, 'content');
  const out = { __proto__: null };
  const re = /^\s*(?:export\s+)?([\w.-]+)\s*=[^\S\n]*("(?:\\"|[^"])*"|'[^']*'|`[^`]*`|[^#\n]*)?.*$/gm;
  for (const [, k, raw = ''] of text.replace(/\r\n?/g, '\n').matchAll(re)) {
    let v = raw.trim();
    const q = v[0];
    if (/^(["'`])[\s\S]*\1$/.test(v) && v.length > 1) v = v.slice(1, -1);
    out[k] = q === '"' ? v.replaceAll('\\n', '\n') : v;
  }
  return out;
}
module.exports = {
  types, promisify, callbackify, inherits, deprecate, debuglog, debug: debuglog, styleText, parseArgs, parseEnv,
  TextEncoder, TextDecoder,
  isDeepStrictEqual: (a, b) => require('internal/deep_equal').equal(a, b, true),
  // Deprecated, but Node 22 has them, and packages from before the types of `util.types` use them.
  isArray: Array.isArray, isBuffer: Buffer.isBuffer, isDate: types.isDate, isError: (v) => types.isNativeError(v) || v instanceof Error, isRegExp: types.isRegExp,
  isBoolean: (v) => typeof v === 'boolean', isFunction: (v) => typeof v === 'function', isNull: (v) => v === null, isNullOrUndefined: (v) => v == null,
  isNumber: (v) => typeof v === 'number', isObject: (v) => v !== null && typeof v === 'object', isPrimitive: (v) => Object(v) !== v, isString: (v) => typeof v === 'string',
  isSymbol: (v) => typeof v === 'symbol', isUndefined: (v) => v === undefined,
  log: (...args) => console.log('%s - %s', new Date().toUTCString().slice(5, 25), module.exports.format(...args)),
  toUSVString: (s) => String(s).toWellFormed(),
  isPartialDeepStrictEqual: (a, b) => require('internal/deep_equal').partial(a, b),
  getSystemErrorName: (err) => systemError(err)[0], getSystemErrorMessage: (err) => systemError(err)[1],
  getSystemErrorMap, _errnoException, _exceptionWithHostPort, convertProcessSignalToExitCode,
  _extend(target, source) {
    return source !== null && typeof source === 'object' ? Object.assign(target, source) : target;
  },
  aborted(signal, resource) {
    return signal.aborted ? Promise.resolve() : new Promise((r) => signal.addEventListener('abort', () => r(), { once: true }));
  },
  getCallSites(n = 8) {
    return native('console').stack().split('\n').slice(2, 2 + n).map((l) => {
      const m = /at (?:(.*) \()?(.*):(\d+):(\d+)\)?$/.exec(l) ?? [];
      return { functionName: m[1] ?? '', scriptName: m[2] ?? '', lineNumber: +m[3], columnNumber: +m[4], column: +m[4] };
    });
  },
};
const lazy = require('internal/lazy');
for (const name of ['inspect', 'format', 'formatWithOptions', 'stripVTControlCharacters']) lazy(module.exports, name, () => require('internal/inspect')[name]);
lazy(module.exports, 'MIMEType', () => require('internal/mime').MIMEType);
