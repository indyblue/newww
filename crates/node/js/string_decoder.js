'use strict';
const { Buffer } = require('buffer');
const { incompleteTail } = native('encoding');
const { codedError, invalidArgType } = require('internal/errors');
const kRest = Symbol('kRest');
const EMPTY = Buffer.alloc(0);
const names = { __proto__: null, 'utf-8': 'utf8', ucs2: 'utf16le', 'ucs-2': 'utf16le', 'utf-16le': 'utf16le', binary: 'latin1' };

// A function and not a class: older code calls it without `new`.
function StringDecoder(enc) {
  if (enc !== undefined && enc !== null && !Buffer.isEncoding(enc)) throw codedError(TypeError, 'ERR_UNKNOWN_ENCODING', `Unknown encoding: ${enc}`);
  enc = String(enc ?? 'utf8').toLowerCase();
  this.encoding = names[enc] ?? enc;
  this[kRest] = EMPTY;
}
/** Bytes at the end that need more input. */
function tail(b, encoding) {
  switch (encoding) {
    case 'utf8': return incompleteTail(b);
    case 'utf16le': {
      const odd = b.length % 2, high = b.length - odd >= 2 && (b[b.length - odd - 1] & 0xfc) === 0xd8;
      return odd + (high ? 2 : 0);
    }
    case 'base64': case 'base64url': return b.length % 3;
    default: return 0;
  }
}
const P = StringDecoder.prototype;
P.write = function write(b) {
  if (typeof b === 'string') return b;
  if (!ArrayBuffer.isView(b)) throw invalidArgType('buf', ['Buffer', 'TypedArray', 'DataView'], b);
  b = Buffer.from(b.buffer, b.byteOffset, b.byteLength);
  if (this[kRest].length) b = Buffer.concat([this[kRest], b]);
  const n = tail(b, this.encoding);
  this[kRest] = n ? Buffer.from(b.subarray(b.length - n)) : EMPTY;
  return b.toString(this.encoding, 0, b.length - n);
};
P.end = function end(b) {
  let s = b === undefined ? '' : this.write(b);
  const rest = this[kRest];
  if (rest.length) s += this.encoding === 'utf8' ? '\ufffd' : rest.toString(this.encoding);
  this[kRest] = EMPTY;
  return s;
};
P.text = function text(b, i) {
  this[kRest] = EMPTY;
  return this.write(b.slice(i));
};
Object.defineProperties(P, {
  lastChar: { enumerable: true, configurable: true, get() { return Buffer.concat([this[kRest]], 4); } },
  lastTotal: { enumerable: true, configurable: true, get() {
    const [first] = this[kRest];
    if (first === undefined) return 0;
    return this.encoding === 'utf8' ? (first >= 0xf0 ? 4 : first >= 0xe0 ? 3 : 2) : this.encoding === 'utf16le' ? (this[kRest].length > 1 ? 4 : 2) : 3;
  } },
  lastNeed: { enumerable: true, configurable: true, get() { return this.lastTotal - this[kRest].length; } },
});
module.exports = { StringDecoder };
