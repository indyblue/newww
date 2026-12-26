'use strict';
const n = native('encoding');
const { codedError, invalidArgType, invalidArgValue, outOfRange, checkInteger } = require('internal/errors');
const inspectSymbol = Symbol.for('nodejs.util.inspect.custom');
const MAX = 2 ** 31 - 1;
const ENCODINGS = { utf8: 'utf8', 'utf-8': 'utf8', hex: 'hex', base64: 'base64', base64url: 'base64url', latin1: 'latin1', binary: 'latin1', ascii: 'ascii', ucs2: 'utf16le', 'ucs-2': 'utf16le', utf16le: 'utf16le', 'utf-16le': 'utf16le' };
const normalize = (e) => (e === undefined || e === null || e === '' ? 'utf8' : ENCODINGS[e] ?? ENCODINGS[String(e).toLowerCase()]);
function encoding(e) {
  const r = normalize(e);
  if (r === undefined) throw codedError(TypeError, 'ERR_UNKNOWN_ENCODING', `Unknown encoding: ${e}`);
  return r;
}
const isBytes = (v) => ArrayBuffer.isView(v) || v instanceof ArrayBuffer;
const isAnyBuffer = (v) => v instanceof ArrayBuffer || (typeof SharedArrayBuffer !== 'undefined' && v instanceof SharedArrayBuffer);

class FastBuffer extends Uint8Array {}
/** Gives a native Uint8Array the Buffer prototype. */
const adopt = (u8) => Object.setPrototypeOf(u8, Buffer.prototype);
function checkSize(size) {
  if (typeof size !== 'number') throw invalidArgType('size', 'number', size);
  if (!(size >= 0 && size <= MAX)) throw outOfRange('size', `>= 0 && <= ${MAX}`, size);
}
function Buffer(v, enc, length) {
  if (typeof v === 'number') {
    if (typeof enc === 'string') throw invalidArgType('string', 'string', v);
    return Buffer.alloc(v);
  }
  return Buffer.from(v, enc, length);
}
Buffer.prototype = FastBuffer.prototype;
Object.setPrototypeOf(Buffer, Uint8Array);
Object.defineProperty(Buffer.prototype, 'constructor', { value: Buffer, writable: true, configurable: true });
Object.defineProperty(Buffer, Symbol.species, { configurable: true, get: () => FastBuffer });
Buffer.poolSize = 8192;

Buffer.from = function (v, enc, length) {
  if (typeof v === 'string') return adopt(n.fromString(v, encoding(enc)));
  if (typeof v === 'object' && v !== null) {
    if (isAnyBuffer(v)) {
      const offset = enc === undefined ? 0 : +enc || 0;
      if (offset > v.byteLength) throw codedError(RangeError, 'ERR_BUFFER_OUT_OF_BOUNDS', '"offset" is outside of buffer bounds');
      if (length !== undefined && offset + length > v.byteLength) throw codedError(RangeError, 'ERR_BUFFER_OUT_OF_BOUNDS', '"length" is outside of buffer bounds');
      return new FastBuffer(v, offset, length === undefined ? undefined : Math.max(0, length));
    }
    const p = v.valueOf?.();
    if (p != null && p !== v && (typeof p === 'string' || typeof p === 'object')) return Buffer.from(p, enc, length);
    if (v.length !== undefined || isAnyBuffer(v.buffer)) {
      if (typeof v.length !== 'number') return new FastBuffer(0);
      return adopt(new Uint8Array(Array.isArray(v) || ArrayBuffer.isView(v) ? v : Array.from(v)));
    }
    if (v.type === 'Buffer' && Array.isArray(v.data)) return adopt(new Uint8Array(v.data));
    if (typeof v[Symbol.toPrimitive] === 'function') {
      const s = v[Symbol.toPrimitive]('string');
      if (typeof s === 'string') return Buffer.from(s, enc);
    }
  }
  throw invalidArgType('first argument', ['string', 'Buffer', 'ArrayBuffer', 'Array', 'Array-like Object'], v);
};
Buffer.of = (...items) => adopt(new Uint8Array(items));
Buffer.alloc = function (size, fill, enc) {
  checkSize(size);
  const b = new FastBuffer(size);
  return fill !== undefined && fill !== 0 && size > 0 ? b.fill(fill, enc) : b;
};
Buffer.allocUnsafe = Buffer.allocUnsafeSlow = (size) => { checkSize(size); return new FastBuffer(size); };
Buffer.copyBytesFrom = (v, offset = 0, length = v.length - offset) => { const s = v.slice(offset, offset + length); return Buffer.from(s.buffer, s.byteOffset, s.byteLength); };
Buffer.isBuffer = (b) => b instanceof Buffer;
Buffer.isEncoding = (e) => typeof e === 'string' && e !== '' && normalize(e) !== undefined;
Buffer.byteLength = function (v, enc) {
  if (typeof v !== 'string') {
    if (isBytes(v) || isAnyBuffer(v)) return v.byteLength;
    throw invalidArgType('string', ['string', 'Buffer', 'ArrayBuffer'], v);
  }
  return n.byteLength(v, normalize(enc) ?? 'utf8');
};
const checkBytes = (v, name) => { if (!(v instanceof Uint8Array)) throw invalidArgType(name, ['Buffer', 'Uint8Array'], v); };
Buffer.compare = (a, b) => { checkBytes(a, 'buf1'); checkBytes(b, 'buf2'); return n.compare(a, b); };
Buffer.concat = function (list, length) {
  if (!Array.isArray(list)) throw invalidArgType('list', 'Array', list);
  if (length === undefined) length = list.reduce((s, b) => s + b.length, 0); else checkInteger(length, 'length', 0);
  const out = Buffer.allocUnsafe(length);
  let at = 0;
  list.forEach((b, i) => {
    checkBytes(b, `list[${i}]`);
    if (at + b.length > length) b = b.subarray(0, length - at);
    out.set(b, at);
    at += b.length;
  });
  return out;
};

const P = Buffer.prototype;
const clamp = (v, max, d) => { v = v === undefined ? d : Math.trunc(+v) || 0; return v < 0 ? 0 : Math.min(v, max); };
Object.defineProperties(P, {
  parent: { get() { return this instanceof Buffer ? this.buffer : undefined; } },
  offset: { get() { return this instanceof Buffer ? this.byteOffset : undefined; } },
});
const methods = {
  toString(enc, start, end) {
    if (arguments.length === 0) return n.toString(this, 'utf8', 0, this.length);
    start = clamp(start, this.length, 0);
    end = clamp(end, this.length, this.length);
    return end <= start ? '' : n.toString(this, encoding(enc), start, end);
  },
  toLocaleString(...a) { return this.toString(...a); },
  toJSON() { return { type: 'Buffer', data: Array.from(this) }; },
  equals(b) { checkBytes(b, 'otherBuffer'); return this === b || (this.length === b.length && n.compare(this, b) === 0); },
  compare(b, start = 0, end = b.length, from = 0, to = this.length) {
    checkBytes(b, 'target');
    checkInteger(start, 'targetStart', 0); checkInteger(end, 'targetEnd', 0, b.length);
    checkInteger(from, 'sourceStart', 0); checkInteger(to, 'sourceEnd', 0, this.length);
    return n.compare(this.subarray(from, Math.max(from, to)), b.subarray(start, Math.max(start, end)));
  },
  copy(target, to = 0, start = 0, end = this.length) {
    checkBytes(target, 'target');
    to = Math.trunc(+to) || 0; start = Math.trunc(+start) || 0; end = Math.trunc(+end) || 0;
    if (to < 0) throw outOfRange('targetStart', '>= 0', to);
    if (start < 0 || start > this.length) throw outOfRange('sourceStart', `>= 0 && <= ${this.length}`, start);
    if (end < 0) throw outOfRange('sourceEnd', '>= 0', end);
    if (to >= target.length || start >= end) return 0;
    const src = Uint8Array.prototype.subarray.call(this, start, Math.min(end, start + target.length - to));
    target.set(src, to);
    return src.length;
  },
  slice(start, end) { return this.subarray(start, end); },
  subarray(start, end) {
    const len = this.length, fix = (v, d) => { v = v === undefined ? d : Math.trunc(+v) || 0; return v < 0 ? Math.max(0, v + len) : Math.min(v, len); };
    start = fix(start, 0); end = Math.max(start, fix(end, len));
    return new FastBuffer(this.buffer, this.byteOffset + start, end - start);
  },
  fill(v, start, end, enc) {
    if (typeof v === 'string') {
      if (typeof start === 'string') { enc = start; start = undefined; } else if (typeof end === 'string') { enc = end; end = undefined; }
      const e = encoding(enc);
      const bytes = n.fromString(v, e);
      if (v.length && !bytes.length) throw invalidArgValue('value', v);
      v = v.length ? bytes : 0;
    } else if (typeof v === 'boolean') v = +v;
    if (start !== undefined) checkInteger(start, 'offset', 0, this.length);
    if (end !== undefined) checkInteger(end, 'end', 0, this.length);
    if (isBytes(v)) { if (!v.length) throw invalidArgValue('value', v); n.fill(this, v, start ?? 0, end ?? this.length); }
    else Uint8Array.prototype.fill.call(this, +v & 255, start, end);
    return this;
  },
  write(s, offset, length, enc) {
    if (typeof s !== 'string') throw invalidArgType('argument', 'string', s);
    if (typeof offset === 'string') { enc = offset; offset = length = undefined; }
    else if (typeof length === 'string') { enc = length; length = undefined; }
    if (offset !== undefined) checkInteger(offset, 'offset', 0, this.length); else offset = 0;
    const room = this.length - offset, max = length === undefined ? room : Math.min(length, room);
    const e = encoding(enc), b = n.fromString(s, e);
    let len = Math.min(b.length, max);
    // Never write half a character.
    if (len < b.length) len -= e === 'utf8' ? n.incompleteTail(b.subarray(0, len)) : e === 'utf16le' ? len % 2 : 0;
    this.set(b.subarray(0, len), offset);
    return len;
  },
  indexOf(v, from, enc) { return search(this, v, from, enc, false); },
  lastIndexOf(v, from, enc) { return search(this, v, from, enc, true); },
  includes(v, from, enc) { return search(this, v, from, enc, false) !== -1; },
  swap16() { return swap(this, 2); },
  swap32() { return swap(this, 4); },
  swap64() { return swap(this, 8); },
  [inspectSymbol](depth, opts) {
    const max = module.exports.INSPECT_MAX_BYTES, extra = this.length - max;
    let s = n.toString(this, 'hex', 0, Math.min(max, this.length)).replace(/(.{2})/g, '$1 ').trim();
    if (extra > 0) s += ` ... ${extra} more byte${extra > 1 ? 's' : ''}`;
    const props = Object.keys(this).slice(this.length);
    if (props.length) s += `${s ? ', ' : ''}${require('internal/inspect').inspect(Object.fromEntries(props.map((k) => [k, this[k]])), { ...opts, breakLength: Infinity, compact: true }).slice(2, -2)}`;
    return `<${this.constructor.name}${s ? ` ${s}` : ''}>`;
  },
};
function search(b, v, from, enc, last) {
  if (typeof from === 'string') { enc = from; from = undefined; }
  from = +from;
  if (Number.isNaN(from)) from = last ? b.length : 0;
  from = Math.trunc(from);
  if (from < 0) from += b.length;
  if (from < 0) { if (last) return -1; from = 0; }
  if (typeof v === 'number') v = new Uint8Array([v]);
  else if (typeof v === 'string') v = n.fromString(v, encoding(enc));
  else if (!(v instanceof Uint8Array)) throw invalidArgType('value', ['number', 'string', 'Buffer', 'Uint8Array'], v);
  return n.indexOf(b, v, Math.min(from, b.length), last);
}
function swap(b, size) {
  if (b.length % size) throw codedError(RangeError, 'ERR_INVALID_BUFFER_SIZE', `Buffer size must be a multiple of ${size * 8}-bits`);
  for (let i = 0; i < b.length; i += size) Uint8Array.prototype.subarray.call(b, i, i + size).reverse();
  return b;
}
const view = (b) => new DataView(b.buffer, b.byteOffset, b.byteLength);
const bounds = (b, offset, size) => {
  if (typeof offset !== 'number') throw invalidArgType('offset', 'number', offset);
  if (!Number.isInteger(offset)) throw outOfRange('offset', 'an integer', offset);
  if (b.length < size) throw codedError(RangeError, 'ERR_BUFFER_OUT_OF_BOUNDS', 'Attempt to access memory outside buffer bounds');
  if (offset < 0 || offset + size > b.length) throw outOfRange('offset', `>= 0 && <= ${b.length - size}`, offset);
};
const range = (v, min, max) => { if (v < min || v > max) throw outOfRange('value', `>= ${min} && <= ${max}`, v); };
for (const [name, size, get, min, max] of [
  ['UInt8', 1, 'Uint8', 0, 255], ['Int8', 1, 'Int8', -128, 127], ['UInt16', 2, 'Uint16', 0, 65535], ['Int16', 2, 'Int16', -32768, 32767],
  ['UInt32', 4, 'Uint32', 0, 2 ** 32 - 1], ['Int32', 4, 'Int32', -(2 ** 31), 2 ** 31 - 1], ['Float', 4, 'Float32'], ['Double', 8, 'Float64'],
  ['BigUInt64', 8, 'BigUint64', 0n, 2n ** 64n - 1n], ['BigInt64', 8, 'BigInt64', -(2n ** 63n), 2n ** 63n - 1n],
]) {
  for (const order of size === 1 ? [''] : ['LE', 'BE']) {
    const little = order === 'LE', aliases = name.includes('UInt') ? [name, name.replace('UInt', 'Uint')] : [name];
    const read = function (offset = 0) { bounds(this, offset, size); return view(this)[`get${get}`](offset, little); };
    const write = function (v, offset = 0) {
      if (min !== undefined) {
        if (typeof min === 'bigint' && typeof v !== 'bigint') throw invalidArgType('value', 'bigint', v);
        if (typeof min !== 'bigint') v = +v;
        range(v, min, max);
      }
      bounds(this, offset, size);
      view(this)[`set${get}`](offset, v, little);
      return offset + size;
    };
    for (const a of aliases) { methods[`read${a}${order}`] = read; methods[`write${a}${order}`] = write; }
  }
}
for (const [order, little] of [['LE', true], ['BE', false]]) {
  const checkLen = (len) => { if (typeof len !== 'number') throw invalidArgType('byteLength', 'number', len); if (!(len >= 1 && len <= 6 && Number.isInteger(len))) throw outOfRange('byteLength', '>= 1 && <= 6', len); };
  const readU = function (offset, len) {
    checkLen(len); bounds(this, offset, len);
    let v = 0;
    for (let i = 0; i < len; i++) v = v * 256 + this[offset + (little ? len - 1 - i : i)];
    return v;
  };
  const put = (b, v, offset, len) => {
    if (v < 0) v += 2 ** (8 * len);
    for (let i = 0; i < len; i++) { b[offset + (little ? i : len - 1 - i)] = v % 256; v = Math.floor(v / 256); }
    return offset + len;
  };
  const writeU = function (v, offset, len) { checkLen(len); range(+v, 0, 2 ** (8 * len) - 1); bounds(this, offset, len); return put(this, +v, offset, len); };
  for (const u of ['UInt', 'Uint']) { methods[`read${u}${order}`] = readU; methods[`write${u}${order}`] = writeU; }
  methods[`readInt${order}`] = function (offset, len) { const v = readU.call(this, offset, len); return v >= 2 ** (8 * len - 1) ? v - 2 ** (8 * len) : v; };
  methods[`writeInt${order}`] = function (v, offset, len) { checkLen(len); range(+v, -(2 ** (8 * len - 1)), 2 ** (8 * len - 1) - 1); bounds(this, offset, len); return put(this, +v, offset, len); };
}
for (const e of ['utf8', 'latin1', 'ascii', 'hex', 'base64', 'base64url', 'ucs2', 'utf16le']) {
  methods[`${e}Slice`] = function (s, end) { return this.toString(e, s, end); };
  methods[`${e}Write`] = function (s, offset, len) { return this.write(s, offset, len, e); };
}
for (const k of Reflect.ownKeys(methods)) Object.defineProperty(P, k, { value: methods[k], writable: true, configurable: true, enumerable: typeof k === 'string' });

function SlowBuffer(size) { return Buffer.allocUnsafe(size); }
module.exports = {
  Buffer, SlowBuffer, atob, btoa,
  INSPECT_MAX_BYTES: 50, kMaxLength: MAX, kStringMaxLength: 2 ** 30 - 1, constants: { MAX_LENGTH: MAX, MAX_STRING_LENGTH: 2 ** 30 - 1 },
  isUtf8: (b) => n.isUtf8(b),
  isAscii: (b) => new Uint8Array(b.buffer ?? b, b.byteOffset, b.byteLength).every((x) => x < 128),
  transcode: (b, from, to) => Buffer.from(b.toString(from), to),
};
for (const name of ['Blob', 'File', 'resolveObjectURL']) require('internal/lazy')(module.exports, name, () => require('internal/blob')[name]);
