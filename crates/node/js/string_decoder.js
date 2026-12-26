'use strict';
const { incompleteTail } = native('encoding');
const { codedError, invalidArgType } = require('internal/errors');
class StringDecoder {
  #rest = Buffer.alloc(0);
  constructor(enc) {
    if (enc !== undefined && enc !== null && !Buffer.isEncoding(enc)) throw codedError(TypeError, 'ERR_UNKNOWN_ENCODING', `Unknown encoding: ${enc}`);
    enc = String(enc ?? 'utf8').toLowerCase();
    this.encoding = { 'utf-8': 'utf8', ucs2: 'utf16le', 'ucs-2': 'utf16le', 'utf-16le': 'utf16le', binary: 'latin1' }[enc] ?? enc;
  }
  /** Bytes at the end that need more input. */
  #tail(b) {
    switch (this.encoding) {
      case 'utf8': return incompleteTail(b);
      case 'utf16le': {
        const odd = b.length % 2, high = b.length - odd >= 2 && (b[b.length - odd - 1] & 0xfc) === 0xd8;
        return odd + (high ? 2 : 0);
      }
      case 'base64': case 'base64url': return b.length % 3;
      default: return 0;
    }
  }
  write(b) {
    if (typeof b === 'string') return b;
    if (!ArrayBuffer.isView(b)) throw invalidArgType('buf', ['Buffer', 'TypedArray', 'DataView'], b);
    b = Buffer.from(b.buffer, b.byteOffset, b.byteLength);
    if (this.#rest.length) b = Buffer.concat([this.#rest, b]);
    const n = this.#tail(b);
    this.#rest = n ? Buffer.from(b.subarray(b.length - n)) : b.subarray(0, 0);
    return b.toString(this.encoding, 0, b.length - n);
  }
  end(b) {
    let s = b === undefined ? '' : this.write(b);
    if (this.#rest.length) { s += this.encoding === 'utf8' ? '\ufffd' : this.#rest.toString(this.encoding); this.#rest = Buffer.alloc(0); }
    return s;
  }
  get lastNeed() { return this.#rest.length ? 1 : 0; }
  get lastTotal() { return this.#rest.length; }
}
// Some code calls `StringDecoder.call(this)`-free constructors without `new`.
exports.StringDecoder = new Proxy(StringDecoder, { apply: (t, _, args) => new t(...args) });
