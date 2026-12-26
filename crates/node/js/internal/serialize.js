'use strict';
// `v8.serialize` and `deserialize`: structured clones as bytes, in V8's format (version 15).
const { Buffer } = require('buffer');
const types = require('util').types;
const VERSION = 15;
const VIEWS = ['Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array', 'Uint32Array', 'Float32Array', 'Float64Array', 'DataView', 'Buffer', 'BigInt64Array', 'BigUint64Array', 'Float16Array'];
const ERRORS = { E: 'EvalError', R: 'RangeError', F: 'ReferenceError', S: 'SyntaxError', T: 'TypeError', U: 'URIError' };
const FLAGS = 'gimyus dv'; // by bit, with 128 for d and 256 for v
const code = (c) => c.charCodeAt(0);
const failed = (v) => new DOMException(`${typeof v === 'function' ? String(v) : typeof v === 'symbol' ? String(v) : `#<${v?.constructor?.name ?? 'Object'}>`} could not be cloned.`, 'DataCloneError');

class Writer {
  #b = Buffer.allocUnsafe(256); #n = 0; #seen = new Map();
  #room(n) {
    if (this.#n + n > this.#b.length) { const b = Buffer.allocUnsafe(Math.max(this.#b.length * 2, this.#n + n)); this.#b.copy(b, 0, 0, this.#n); this.#b = b; }
    const at = this.#n;
    this.#n += n;
    return at;
  }
  byte(v) { const at = this.#room(1); this.#b[at] = v; }
  tag(c) { this.byte(code(c)); }
  varint(v) { while (v > 127) { this.byte((v % 128) | 128); v = Math.floor(v / 128); } this.byte(v); }
  bytes(b) { const at = this.#room(b.length); this.#b.set(b, at); }
  double(v) { const at = this.#room(8); this.#b.writeDoubleLE(v, at); }
  bigint(v) {
    const negative = v < 0n;
    let hex = (negative ? -v : v).toString(16);
    if (v === 0n) hex = '';
    hex = hex.padStart(Math.ceil(hex.length / 16) * 16, '0');
    this.varint((hex.length / 2) * 2 + +negative);
    this.bytes(Buffer.from(hex, 'hex').reverse());
  }
  string(s) {
    if (!/[^\0-\xff]/.test(s)) { this.tag('"'); this.varint(s.length); this.bytes(Buffer.from(s, 'latin1')); return; }
    // The characters have to start at an even position.
    let length = s.length * 2, digits = 1;
    while (length > 127) { length = Math.floor(length / 128); digits++; }
    if ((this.#n + 1 + digits) % 2) this.byte(0);
    this.tag('c');
    this.varint(s.length * 2);
    this.bytes(Buffer.from(s, 'utf16le'));
  }
  value(v) {
    switch (typeof v) {
      case 'undefined': return this.tag('_');
      case 'boolean': return this.tag(v ? 'T' : 'F');
      case 'number':
        if (Number.isInteger(v) && v >= -(2 ** 30) && v < 2 ** 30 && !Object.is(v, -0)) { this.tag('I'); this.varint(((v << 1) ^ (v >> 31)) >>> 0); } else { this.tag('N'); this.double(v); }
        return;
      case 'bigint': this.tag('Z'); return this.bigint(v);
      case 'string': return this.string(v);
      case 'object': return v === null ? this.tag('0') : this.#object(v);
      default: throw failed(v);
    }
  }
  /** Own enumerable properties, and how many. */
  #properties(o, keys) {
    let n = 0;
    for (const k of keys) {
      if (!Object.hasOwn(o, k)) continue;
      this.value(/^(?:0|[1-9]\d{0,8})$/.test(k) ? +k : k);
      this.value(o[k]);
      n++;
    }
    return n;
  }
  #object(o) {
    const known = this.#seen.get(o);
    if (known !== undefined) { this.tag('^'); this.varint(known); return; }
    this.#seen.set(o, this.#seen.size);
    if (Array.isArray(o)) {
      const { length } = o, keys = Object.keys(o);
      let dense = 0;
      while (dense < keys.length && keys[dense] === String(dense)) dense++;
      if (dense === length) {
        this.tag('A'); this.varint(length);
        for (let i = 0; i < length; i++) this.value(o[i]);
        const n = this.#properties(o, keys.slice(length));
        this.tag('$'); this.varint(n); this.varint(length);
      } else {
        this.tag('a'); this.varint(length);
        const n = this.#properties(o, keys);
        this.tag('@'); this.varint(n); this.varint(length);
      }
    } else if (types.isDate(o)) { this.tag('D'); this.double(o.getTime()); }
    else if (types.isRegExp(o)) {
      this.tag('R'); this.string(o.source);
      this.varint([...o.flags].reduce((bits, f) => bits | (1 << FLAGS.indexOf(f)), 0));
    } else if (types.isBooleanObject(o)) this.tag(o.valueOf() ? 'y' : 'x');
    else if (types.isNumberObject(o)) { this.tag('n'); this.double(o.valueOf()); }
    else if (types.isBigIntObject(o)) { this.tag('z'); this.bigint(o.valueOf()); }
    else if (types.isStringObject(o)) { this.tag('s'); this.string(o.valueOf()); }
    else if (types.isMap(o)) {
      const all = [...o].flat(1);
      this.tag(';'); all.forEach((v) => this.value(v)); this.tag(':'); this.varint(all.length);
    } else if (types.isSet(o)) {
      const all = [...o];
      this.tag("'"); all.forEach((v) => this.value(v)); this.tag(','); this.varint(all.length);
    } else if (types.isArrayBuffer(o)) { this.tag('B'); this.varint(o.byteLength); this.bytes(new Uint8Array(o)); }
    else if (ArrayBuffer.isView(o)) {
      // As an object of the host, like Node: only the part that the view shows.
      this.tag('\\');
      this.varint(VIEWS.indexOf(Buffer.isBuffer(o) ? 'Buffer' : types.isDataView(o) ? 'DataView' : o[Symbol.toStringTag]));
      this.varint(o.byteLength);
      this.bytes(new Uint8Array(o.buffer, o.byteOffset, o.byteLength));
    } else if (types.isNativeError(o)) this.#error(o);
    else if (types.isProxy(o) || types.isPromise(o) || types.isWeakMap(o) || types.isWeakSet(o) || types.isSharedArrayBuffer(o) || types.isExternal(o) || types.isGeneratorObject(o) || /^(?:MessagePort|WeakRef|Blob|KeyObject)$/.test(o[Symbol.toStringTag])) throw failed(o);
    else {
      this.tag('o');
      const n = this.#properties(o, Object.keys(o));
      this.tag('{'); this.varint(n);
    }
  }
  #error(e) {
    this.tag('r');
    const kind = Object.keys(ERRORS).find((k) => ERRORS[k] === e.name);
    if (kind) this.tag(kind);
    if (e.message !== undefined) { this.tag('m'); this.string(String(e.message)); }
    if (Object.hasOwn(e, 'cause')) { this.tag('c'); this.value(e.cause); }
    if (typeof e.stack === 'string') { this.tag('s'); this.string(e.stack); }
    this.tag('.');
  }
  done() { return this.#b.subarray(0, this.#n); }
}

class Reader {
  #b; #at = 0; #objects = [];
  constructor(b) { this.#b = b; }
  #bad() { return new Error('Unable to deserialize cloned data.'); }
  byte() { if (this.#at >= this.#b.length) throw this.#bad(); return this.#b[this.#at++]; }
  #tag() { let t; do t = this.byte(); while (t === 0); return String.fromCharCode(t); }
  #peek() { const at = this.#at, t = this.#tag(); this.#at = at; return t; }
  varint() { let v = 0, scale = 1, b; do { b = this.byte(); v += (b & 127) * scale; scale *= 128; } while (b & 128); return v; }
  bytes(n) { if (this.#at + n > this.#b.length) throw this.#bad(); this.#at += n; return this.#b.subarray(this.#at - n, this.#at); }
  double() { return this.bytes(8).readDoubleLE(0); }
  bigint() {
    const bits = this.varint(), n = Buffer.from(this.bytes(Math.floor(bits / 2) & ~7)).reverse().toString('hex');
    const v = n ? BigInt(`0x${n}`) : 0n;
    return bits & 1 ? -v : v;
  }
  header() { if (this.byte() !== 0xff || this.varint() > VERSION) throw this.#bad(); }
  #keep(o) { this.#objects.push(o); return o; }
  #string() { const v = this.value(); if (typeof v !== 'string') throw this.#bad(); return v; }
  #properties(o, end) {
    while (this.#peek() !== end) {
      const k = this.value();
      Object.defineProperty(o, k, { value: this.value(), writable: true, enumerable: true, configurable: true });
    }
    this.#tag();
    this.varint();
    return o;
  }
  value() {
    const t = this.#tag();
    switch (t) {
      case '_': case '-': return undefined;
      case '0': return null;
      case 'T': return true;
      case 'F': return false;
      case 'I': { const v = this.varint(); return (v >>> 1) ^ -(v & 1); }
      case 'U': return this.varint();
      case 'N': return this.double();
      case 'Z': return this.bigint();
      case '"': return this.bytes(this.varint()).toString('latin1');
      case 'c': return this.bytes(this.varint()).toString('utf16le');
      case 'S': return this.bytes(this.varint()).toString('utf8');
      case '^': { const i = this.varint(); if (i >= this.#objects.length) throw this.#bad(); return this.#objects[i]; }
      case 'o': return this.#properties(this.#keep({}), '{');
      case 'A': {
        const length = this.varint();
        if (length > this.#b.length) throw this.#bad();
        const a = this.#keep(new Array(length));
        for (let i = 0; i < length; i++) { if (this.#peek() === '-') this.#tag(); else a[i] = this.value(); }
        this.#properties(a, '$');
        this.varint();
        return a;
      }
      case 'a': {
        const a = this.#keep([]);
        a.length = this.varint();
        this.#properties(a, '@');
        this.varint();
        return a;
      }
      case 'D': return this.#keep(new Date(this.double()));
      case 'y': return this.#keep(Object(true));
      case 'x': return this.#keep(Object(false));
      case 'n': return this.#keep(Object(this.double()));
      case 'z': return this.#keep(Object(this.bigint()));
      case 's': return this.#keep(Object(this.#string()));
      case 'R': { const source = this.#string(), bits = this.varint(); return this.#keep(new RegExp(source, [...FLAGS].filter((_, i) => bits & (1 << i)).join(''))); }
      case ';': {
        const m = this.#keep(new Map());
        while (this.#peek() !== ':') { const k = this.value(); m.set(k, this.value()); }
        this.#tag(); this.varint();
        return m;
      }
      case "'": {
        const s = this.#keep(new Set());
        while (this.#peek() !== ',') s.add(this.value());
        this.#tag(); this.varint();
        return s;
      }
      case 'B': {
        const buffer = this.#keep(new Uint8Array(this.bytes(this.varint())).buffer);
        // V8's own form of a view, which follows its buffer.
        if (this.#at < this.#b.length && this.#peek() === 'V') return this.#view(buffer);
        return buffer;
      }
      case '\\': {
        const name = VIEWS[this.varint()];
        if (!name) throw this.#bad();
        const { buffer, byteLength } = new Uint8Array(this.bytes(this.varint()));
        if (name === 'Buffer') return this.#keep(Buffer.from(buffer));
        const C = globalThis[name];
        return this.#keep(new C(buffer, 0, byteLength / (C.BYTES_PER_ELEMENT ?? 1)));
      }
      case 'r': return this.#error();
      default: throw this.#bad();
    }
  }
  #view(buffer) {
    this.#tag();
    const kind = String.fromCharCode(this.byte()), offset = this.varint(), length = this.varint();
    this.varint();
    const name = { b: 'Int8Array', B: 'Uint8Array', C: 'Uint8ClampedArray', w: 'Int16Array', W: 'Uint16Array', d: 'Int32Array', D: 'Uint32Array', h: 'Float16Array', f: 'Float32Array', F: 'Float64Array', q: 'BigInt64Array', Q: 'BigUint64Array', '?': 'DataView' }[kind];
    if (!name) throw this.#bad();
    const C = globalThis[name];
    return this.#keep(new C(buffer, offset, length / (C.BYTES_PER_ELEMENT ?? 1)));
  }
  #error() {
    const at = this.#objects.push(undefined) - 1;
    let name = 'Error', message, stack, cause;
    for (;;) {
      const t = this.#tag();
      if (t === '.') break;
      else if (t === 'm') message = this.#string();
      else if (t === 's') stack = this.#string();
      else if (t === 'c') cause = [this.value()];
      else if (ERRORS[t]) name = ERRORS[t];
      else throw this.#bad();
    }
    const e = new globalThis[name](message, cause && { cause: cause[0] });
    Object.defineProperty(e, 'stack', { value: stack, writable: true, configurable: true });
    this.#objects[at] = e;
    return e;
  }
}

function serialize(value) {
  const w = new Writer();
  w.byte(0xff);
  w.varint(VERSION);
  w.value(value);
  return w.done();
}
function deserialize(data) {
  if (!ArrayBuffer.isView(data)) throw require('internal/errors').invalidArgType('buffer', ['Buffer', 'TypedArray', 'DataView'], data);
  const r = new Reader(Buffer.from(data.buffer, data.byteOffset, data.byteLength));
  r.header();
  return r.value();
}

/** The parts of `serialize` for formats of one's own. Views and buffers are always written as `serialize` does. */
class Serializer {
  #w = new Writer();
  writeHeader() { this.#w.byte(0xff); this.#w.varint(VERSION); }
  writeValue(v) { this.#w.value(v); return true; }
  writeUint32(v) { this.#w.varint(v >>> 0); }
  writeUint64(high, low) { this.#w.varint((high >>> 0) * 2 ** 32 + (low >>> 0)); }
  writeDouble(v) { this.#w.double(v); }
  writeRawBytes(b) { this.#w.bytes(new Uint8Array(b.buffer, b.byteOffset, b.byteLength)); }
  releaseBuffer() { const b = this.#w.done(); this.#w = new Writer(); return b; }
}
class Deserializer {
  #r;
  constructor(b) { this.buffer = b; this.#r = new Reader(Buffer.from(b.buffer, b.byteOffset, b.byteLength)); }
  readHeader() { this.#r.header(); return true; }
  readValue() { return this.#r.value(); }
  getWireFormatVersion() { return VERSION; }
  readUint32() { return this.#r.varint(); }
  readUint64() { const v = this.#r.varint(); return [Math.floor(v / 2 ** 32), v >>> 0]; }
  readDouble() { return this.#r.double(); }
  readRawBytes(n) { return Buffer.from(this.#r.bytes(n)); }
}
module.exports = { serialize, deserialize, Serializer, Deserializer, DefaultSerializer: class DefaultSerializer extends Serializer {}, DefaultDeserializer: class DefaultDeserializer extends Deserializer {} };
