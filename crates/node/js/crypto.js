'use strict';
const n = native('crypto');
const { Transform } = require('stream');
const { codedError, invalidArgType, invalidArgValue, outOfRange, checkFunction, checkInteger, checkString } = require('internal/errors');
const { Buffer } = require('buffer');
const adopt = (u8) => Buffer.from(u8.buffer, u8.byteOffset, u8.byteLength);
const encode = (b, enc) => (enc && enc !== 'buffer' ? b.toString(enc) : b);
const unsupported = (what) => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', `${what} is not supported`); };
const HASHES = ['md5', 'sha1', 'sha256', 'sha384', 'sha512'];
const algorithm = (a) => { const s = String(a).toLowerCase().replace(/^rsa-/, '').replace(/^sha-(\d)/, 'sha$1'); return s; };

function toBytes(v, name = 'data', enc = 'utf8') {
  if (typeof v === 'string') return Buffer.from(v, enc === 'buffer' ? 'utf8' : enc ?? 'utf8');
  if (v instanceof KeyObject) return v.export();
  if (ArrayBuffer.isView(v) || v instanceof ArrayBuffer) return v;
  throw invalidArgType(name, ['string', 'ArrayBuffer', 'Buffer', 'TypedArray', 'DataView'], v);
}

// ---------------------------------------------------------------- hashes

function hashClass(name) {
  const C = { [name]: function (handle, options) { this._h = handle; this._done = false; Transform.call(this, options); } }[name];
  Object.setPrototypeOf(C.prototype, Transform.prototype);
  Object.assign(C.prototype, {
    update(data, enc) {
      if (this._done) throw codedError(Error, 'ERR_CRYPTO_HASH_FINALIZED', 'Digest already called');
      // UTF-8 strings go straight to the binding.
      n.update(this._h, typeof data === 'string' && (!enc || enc === 'utf8' || enc === 'utf-8') ? data : toBytes(data, 'data', enc));
      return this;
    },
    digest(enc) {
      if (this._done) throw codedError(Error, 'ERR_CRYPTO_HASH_FINALIZED', 'Digest already called');
      this._done = true;
      return encode(adopt(n.digest(this._h)), enc);
    },
    _transform(chunk, enc, cb) { this.update(chunk, enc); cb(); },
    _flush(cb) { this.push(this.digest()); cb(); },
  });
  return C;
}
const Hash = hashClass('Hash'), Hmac = hashClass('Hmac');
Hash.prototype.copy = function (options) {
  if (this._done) throw codedError(Error, 'ERR_CRYPTO_HASH_FINALIZED', 'Digest already called');
  return new Hash(n.copyHash(this._h), options);
};
function createHash(name, options) {
  checkString(name, 'algorithm');
  const h = n.hash(algorithm(name));
  if (h === null) throw codedError(Error, 'ERR_OSSL_EVP_UNSUPPORTED', 'Digest method not supported');
  return new Hash(h, options);
}
function createHmac(name, key, options) {
  checkString(name, 'hmac');
  const h = n.hash(algorithm(name), toBytes(key, 'key'));
  if (h === null) throw codedError(Error, 'ERR_CRYPTO_INVALID_DIGEST', `Invalid digest: ${name}`);
  return new Hmac(h, options);
}
const hash = (name, data, enc = 'hex') => createHash(name).update(data).digest(enc);

// ---------------------------------------------------------------- random

function randomBytes(size, cb) {
  if (typeof size !== 'number') throw invalidArgType('size', 'number', size);
  if (!(size >= 0 && size <= 2 ** 31 - 1)) throw outOfRange('size', '>= 0 && <= 2147483647', size);
  if (cb !== undefined) checkFunction(cb);
  const b = n.randomFill(Buffer.alloc(size));
  if (!cb) return b;
  process.nextTick(cb, null, b);
  return undefined;
}
function randomFillSync(buf, offset = 0, size) {
  if (!ArrayBuffer.isView(buf) && !(buf instanceof ArrayBuffer)) throw invalidArgType('buf', ['ArrayBuffer', 'ArrayBufferView'], buf);
  const width = buf.BYTES_PER_ELEMENT ?? 1, start = (buf.byteOffset ?? 0) + offset * width;
  const max = buf.byteLength - offset * width;
  size = size === undefined ? max : size * width;
  if (offset < 0 || size < 0 || size > max) throw outOfRange('size + offset', `<= ${buf.byteLength}`, size + offset);
  n.randomFill(new Uint8Array(buf.buffer ?? buf, start, size));
  return buf;
}
function randomFill(buf, offset, size, cb) {
  if (typeof offset === 'function') { cb = offset; offset = size = undefined; } else if (typeof size === 'function') { cb = size; size = undefined; }
  checkFunction(cb);
  randomFillSync(buf, offset, size);
  process.nextTick(cb, null, buf);
}
function randomInt(min, max, cb) {
  if (max === undefined || typeof max === 'function') { cb = max; max = min; min = 0; }
  if (!Number.isSafeInteger(min)) throw invalidArgType('min', 'a safe integer', min);
  if (!Number.isSafeInteger(max)) throw invalidArgType('max', 'a safe integer', max);
  const range = max - min;
  if (range <= 0) throw outOfRange('max', `greater than the value of "min" (${min})`, max);
  if (range > 2 ** 48 - 1) throw outOfRange('max - min', '<= 281474976710655', range);
  const limit = 2 ** 48 - (2 ** 48 % range);
  let x;
  do x = randomBytes(6).readUIntBE(0, 6); while (x >= limit);
  const r = min + (x % range);
  if (!cb) return r;
  process.nextTick(cb, null, r);
  return undefined;
}
function timingSafeEqual(a, b) {
  const [x, y] = [toBytes(a, 'buf1'), toBytes(b, 'buf2')];
  if (typeof a === 'string' || typeof b === 'string') throw invalidArgType(typeof a === 'string' ? 'buf1' : 'buf2', ['ArrayBuffer', 'Buffer', 'TypedArray', 'DataView'], typeof a === 'string' ? a : b);
  if (x.byteLength !== y.byteLength) throw codedError(RangeError, 'ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH', 'Input buffers must have the same byte length');
  return n.timingSafeEqual(x, y);
}

// ---------------------------------------------------------------- key derivation

function pbkdf2Args(password, salt, iterations, length, digest) {
  checkInteger(iterations, 'iterations', 1, 2 ** 31 - 1);
  checkInteger(length, 'keylen', 0, 2 ** 31 - 1);
  checkString(digest, 'digest');
  if (!['sha1', 'sha256', 'sha384', 'sha512'].includes(algorithm(digest))) throw codedError(TypeError, 'ERR_CRYPTO_INVALID_DIGEST', `Invalid digest: ${digest}`);
  return [algorithm(digest), toBytes(password, 'password'), toBytes(salt, 'salt'), iterations, length];
}
const pbkdf2Sync = (...args) => adopt(n.pbkdf2(...pbkdf2Args(...args)));
function pbkdf2(password, salt, iterations, length, digest, cb) {
  checkFunction(cb);
  n.pbkdf2(...pbkdf2Args(password, salt, iterations, length, digest), (b) => cb(null, adopt(b)));
}
function hkdfSync(digest, key, salt, info, length) {
  digest = algorithm(digest);
  const mac = (k, ...parts) => { const h = createHmac(digest, k); for (const p of parts) h.update(p); return h.digest(); };
  const prk = mac(toBytes(salt, 'salt'), toBytes(key, 'key')), out = [];
  if (length > 255 * prk.length) throw codedError(RangeError, 'ERR_CRYPTO_INVALID_KEYLEN', 'Invalid key length');
  info = toBytes(info, 'info');
  for (let t = Buffer.alloc(0), i = 1, left = length; left > 0; i++, left -= prk.length) { t = mac(prk, t, info, Buffer.from([i])); out.push(t); }
  const all = Buffer.concat(out).subarray(0, length);
  return all.buffer.slice(all.byteOffset, all.byteOffset + length);
}
const hkdf = (digest, key, salt, info, length, cb) => { checkFunction(cb); const r = hkdfSync(digest, key, salt, info, length); process.nextTick(cb, null, r); };
function scryptArgs(password, salt, length, o = {}) {
  const N = o.N ?? o.cost ?? 16384, r = o.r ?? o.blockSize ?? 8, p = o.p ?? o.parallelization ?? 1, max = o.maxmem ?? 32 * 1024 * 1024;
  if (N < 2 || (N & (N - 1)) !== 0 || 128 * N * r > max) throw codedError(RangeError, 'ERR_CRYPTO_INVALID_SCRYPT_PARAMS', 'Invalid scrypt params: memory limit exceeded');
  return [toBytes(password, 'password'), toBytes(salt, 'salt'), N, r, p, length];
}
const scryptSync = (password, salt, length, o) => adopt(n.scrypt(...scryptArgs(password, salt, length, o)));
function scrypt(password, salt, length, o, cb) {
  if (typeof o === 'function') { cb = o; o = undefined; }
  checkFunction(cb);
  n.scrypt(...scryptArgs(password, salt, length, o), (b) => cb(null, adopt(b)));
}

// ---------------------------------------------------------------- ciphers

const CIPHERS = [128, 256].flatMap((bits) => ['cbc', 'ctr', 'ecb', 'gcm'].map((mode) => `aes-${bits}-${mode}`));
function cipherClass(name, encrypt) {
  const C = { [name]: function (alg, key, iv, options) {
    checkString(alg, 'cipher');
    this._alg = alg.toLowerCase().replace(/^id-aes(\d+)-/, 'aes-$1-');
    this._h = n.cipher(this._alg, toBytes(key, 'key'), iv === null ? new Uint8Array(0) : toBytes(iv, 'iv'), encrypt);
    this._tagLength = options?.authTagLength ?? 16;
    this._ended = false;
    Transform.call(this, options);
  } }[name];
  Object.setPrototypeOf(C.prototype, Transform.prototype);
  Object.assign(C.prototype, {
    update(data, inEnc, outEnc) { return encode(adopt(n.cipherUpdate(this._h, toBytes(data, 'data', inEnc))), outEnc); },
    final(enc) {
      if (this._ended) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Unsupported state or unable to authenticate data');
      this._ended = true;
      const [out, tag] = n.cipherFinal(this._h);
      if (encrypt && tag) this._tag = adopt(tag).subarray(0, this._tagLength);
      return encode(adopt(out), enc);
    },
    setAutoPadding(on = true) { n.cipherPadding(this._h, on); return this; },
    setAAD(b, options) { n.cipherAad(this._h, toBytes(b, 'buffer', options?.encoding)); return this; },
    _transform(chunk, enc, cb) { try { cb(null, this.update(chunk, enc)); } catch (e) { cb(e); } },
    _flush(cb) { try { cb(null, this.final()); } catch (e) { cb(e); } },
  });
  if (encrypt) C.prototype.getAuthTag = function () { if (!this._tag) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Invalid state for operation getAuthTag'); return this._tag; };
  else C.prototype.setAuthTag = function (tag, enc) { n.cipherTag(this._h, toBytes(tag, 'buffer', enc)); return this; };
  return C;
}
const Cipheriv = cipherClass('Cipheriv', true), Decipheriv = cipherClass('Decipheriv', false);
const createCipheriv = (alg, key, iv, options) => new Cipheriv(alg, key, iv, options);
const createDecipheriv = (alg, key, iv, options) => new Decipheriv(alg, key, iv, options);

class KeyObject {
  #bytes;
  constructor(type, bytes) { if (type !== 'secret') throw invalidArgValue('type', type); this.type = type; this.#bytes = bytes; }
  get symmetricKeySize() { return this.#bytes.length; }
  export(o) { return o?.format === 'jwk' ? { kty: 'oct', k: this.#bytes.toString('base64url') } : Buffer.from(this.#bytes); }
  equals(o) { return o instanceof KeyObject && this.#bytes.equals(o.export()); }
}
const createSecretKey = (key, enc) => new KeyObject('secret', Buffer.from(adoptAny(toBytes(key, 'key', enc))));
const adoptAny = (v) => (v instanceof ArrayBuffer ? Buffer.from(v) : Buffer.from(v.buffer, v.byteOffset, v.byteLength));

const web = globalThis.crypto;
module.exports = {
  Hash, Hmac, Cipheriv, Decipheriv, KeyObject, createHash, createHmac, hash, getHashes: () => HASHES.slice(), getCiphers: () => CIPHERS.slice(),
  randomBytes, pseudoRandomBytes: randomBytes, randomFill, randomFillSync, randomInt, randomUUID: () => n.randomUUID(), timingSafeEqual,
  pbkdf2, pbkdf2Sync, hkdf, hkdfSync, scrypt, scryptSync, createCipheriv, createDecipheriv, createSecretKey,
  getCipherInfo: (name) => { const m = /^aes-(128|256)-(cbc|ctr|ecb|gcm)$/i.exec(name); return m ? { mode: m[2].toLowerCase(), name: name.toLowerCase(), keyLength: m[1] / 8, ivLength: m[2] === 'gcm' ? 12 : 16, blockSize: 16 } : undefined; },
  webcrypto: web, subtle: web.subtle, getRandomValues: (a) => web.getRandomValues(a), constants: {}, getFips: () => 0,
};
for (const name of ['createSign', 'createVerify', 'sign', 'verify', 'generateKeyPair', 'generateKeyPairSync', 'createPrivateKey', 'createPublicKey', 'publicEncrypt', 'privateDecrypt', 'createDiffieHellman', 'createECDH', 'diffieHellman']) {
  module.exports[name] = () => unsupported(`crypto.${name}()`);
}
