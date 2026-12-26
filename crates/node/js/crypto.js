'use strict';
const process = require('process');
const n = native('crypto');
const { Transform, Writable } = require('stream');
const lazy = require('internal/lazy');
// Many programs only want random bytes and hashes.
const keys = () => require('internal/keys');
const { codedError, invalidArgType, invalidArgValue, outOfRange, checkFunction, checkInteger, checkObject, checkString } = require('internal/errors');
const { Buffer } = require('buffer');
const adopt = (u8) => Buffer.from(u8.buffer, u8.byteOffset, u8.byteLength);
const encode = (b, enc) => (enc && enc !== 'buffer' ? b.toString(enc) : b);
/** Several classes may be called without `new`. */
function callable(C) {
  const f = new Proxy(C, { apply: (_, self, args) => new C(...args) });
  C.prototype.constructor = f;
  return f;
}
const unsupported = (what) => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', `${what} is not supported`); };
const HASHES = ['md5', 'sha1', 'sha256', 'sha384', 'sha512'];
const algorithm = (a) => { const s = String(a).toLowerCase().replace(/^rsa-/, '').replace(/^sha-(\d)/, 'sha$1'); return s; };

function toBytes(v, name = 'data', enc = 'utf8') {
  if (typeof v === 'string') return Buffer.from(v, enc === 'buffer' ? 'utf8' : enc ?? 'utf8');
  if (ArrayBuffer.isView(v) || v instanceof ArrayBuffer) return v;
  if (v instanceof keys().KeyObject) return v.export();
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
      if (enc && !Buffer.isEncoding(enc = `${enc}`.toLowerCase()) && enc !== 'buffer') throw codedError(TypeError, 'ERR_UNKNOWN_ENCODING', `Unknown encoding: ${enc}`);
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
  if (!ArrayBuffer.isView(buf) && !(buf instanceof ArrayBuffer) && !(buf instanceof SharedArrayBuffer)) throw invalidArgType('buf', ['ArrayBuffer', 'ArrayBufferView'], buf);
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
  checkString(digest, 'digest');
  [password, salt] = [toBytes(password, 'password'), toBytes(salt, 'salt')];
  checkInteger(iterations, 'iterations', 1, 2 ** 31 - 1);
  checkInteger(length, 'keylen', 0, 2 ** 31 - 1);
  if (!['sha1', 'sha256', 'sha384', 'sha512'].includes(algorithm(digest))) throw codedError(TypeError, 'ERR_CRYPTO_INVALID_DIGEST', `Invalid digest: ${digest}`);
  return [algorithm(digest), password, salt, iterations, length];
}
const pbkdf2Sync = (...args) => adopt(n.pbkdf2(...pbkdf2Args(...args)));
function pbkdf2(password, salt, iterations, length, digest, cb) {
  if (typeof digest === 'function') { cb = digest; digest = undefined; }
  const args = pbkdf2Args(password, salt, iterations, length, digest);
  checkFunction(cb);
  n.pbkdf2(...args, (b) => cb(null, adopt(b)));
}
function hkdfSync(digest, key, salt, info, length) {
  checkString(digest, 'digest');
  [key, salt, info] = [toBytes(key, 'ikm'), toBytes(salt, 'salt'), toBytes(info, 'info')];
  checkInteger(length, 'length', 0, 2 ** 31 - 1);
  if (info.byteLength > 1024) throw outOfRange('info', 'must not contain more than 1024 bytes', info.byteLength);
  digest = algorithm(digest);
  const mac = (k, ...parts) => { const h = createHmac(digest, k); for (const p of parts) h.update(p); return h.digest(); };
  const prk = mac(salt, key), out = [];
  if (length > 255 * prk.length) throw codedError(RangeError, 'ERR_CRYPTO_INVALID_KEYLEN', 'Invalid key length');
  for (let t = Buffer.alloc(0), i = 1, left = length; left > 0; i++, left -= prk.length) { t = mac(prk, t, info, Buffer.from([i])); out.push(t); }
  const all = Buffer.concat(out).subarray(0, length);
  return all.buffer.slice(all.byteOffset, all.byteOffset + length);
}
const hkdf = (digest, key, salt, info, length, cb) => { const r = hkdfSync(digest, key, salt, info, length); checkFunction(cb); process.nextTick(cb, null, r); };
function scryptArgs(password, salt, length, o = {}) {
  [password, salt] = [toBytes(password, 'password'), toBytes(salt, 'salt')];
  checkInteger(length, 'keylen', 0, 2 ** 31 - 1);
  for (const [short, long] of [['N', 'cost'], ['r', 'blockSize'], ['p', 'parallelization']]) {
    if (o[short] !== undefined && o[long] !== undefined) throw codedError(TypeError, 'ERR_INCOMPATIBLE_OPTION_PAIR', `Option "${short}" cannot be used in combination with option "${long}"`);
    for (const k of [short, long]) if (o[k] !== undefined) checkInteger(o[k], k, 0, 2 ** 32 - 1);
  }
  if (o.maxmem !== undefined) checkInteger(o.maxmem, 'maxmem', 0);
  const N = (o.N ?? o.cost) || 16384, r = (o.r ?? o.blockSize) || 8, p = (o.p ?? o.parallelization) || 1, max = o.maxmem || 32 * 1024 * 1024;
  if (N < 2 || (N & (N - 1)) !== 0 || 128 * N * r > max) throw codedError(RangeError, 'ERR_CRYPTO_INVALID_SCRYPT_PARAMS', 'Invalid scrypt params: memory limit exceeded');
  return [password, salt, N, r, p, length];
}
const scryptSync = (password, salt, length, o) => adopt(n.scrypt(...scryptArgs(password, salt, length, o)));
function scrypt(password, salt, length, o, cb) {
  if (typeof o === 'function') { cb = o; o = undefined; }
  const args = scryptArgs(password, salt, length, o);
  checkFunction(cb);
  n.scrypt(...args, (b) => cb(null, adopt(b)));
}

// ---------------------------------------------------------------- ciphers

const badTag = (size) => codedError(TypeError, 'ERR_CRYPTO_INVALID_AUTH_TAG', `Invalid authentication tag length: ${size}`);
const OPENSSL = { 'bad decrypt': '1C800064', 'wrong final block length': '1C80006B' };
/** Errors of the native side as OpenSSL gives them. */
function openssl(e) {
  const reason = e.message, number = OPENSSL[reason];
  return number ? Object.assign(codedError(Error, `ERR_OSSL_${reason.toUpperCase().replaceAll(' ', '_')}`, `error:${number}:Provider routines::${reason}`), { library: 'Provider routines', reason }) : e;
}
const isTagLength = (size) => size === 4 || size === 8 || (size >= 12 && size <= 16);
const CIPHERS = [128, 256].flatMap((bits) => ['cbc', 'ctr', 'ecb', 'gcm'].map((mode) => `aes-${bits}-${mode}`));
function cipherClass(name, encrypt) {
  const C = { [name]: function (alg, key, iv, options) {
    checkString(alg, 'cipher');
    this._alg = alg.toLowerCase().replace(/^id-aes(\d+)-/, 'aes-$1-');
    this._h = n.cipher(this._alg, toBytes(key, 'key'), iv === null ? new Uint8Array(0) : toBytes(iv, 'iv'), encrypt);
    this._tagLength = options?.authTagLength;
    if (this._tagLength !== undefined) {
      checkInteger(this._tagLength, 'options.authTagLength', 0, 2 ** 31 - 1);
      if (this._alg.endsWith('gcm') && !isTagLength(this._tagLength)) throw badTag(this._tagLength);
    }
    this._ended = false;
    this._decoder = null;
    Transform.call(this, options);
  } }[name];
  Object.setPrototypeOf(C.prototype, Transform.prototype);
  Object.assign(C.prototype, {
    /** Text may end within a character here, and go on in the next piece. */
    _text(b, enc, last) {
      if (!enc || enc === 'buffer') return b;
      this._decoder ??= new (require('string_decoder').StringDecoder)(enc);
      const { encoding } = this._decoder;
      if (new (require('string_decoder').StringDecoder)(enc).encoding !== encoding) throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', `The argument 'outputEncoding' cannot be changed from '${encoding}'. Received '${enc}'`);
      return last ? this._decoder.end(b) : this._decoder.write(b);
    },
    update(data, inEnc, outEnc) {
      if (this._ended) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Trying to add data in unsupported state');
      return this._text(adopt(n.cipherUpdate(this._h, toBytes(data, 'data', inEnc))), outEnc, false);
    },
    final(enc) {
      if (this._ended) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Unsupported state or unable to authenticate data');
      this._ended = true;
      let out, tag;
      try { [out, tag] = n.cipherFinal(this._h); } catch (e) { throw openssl(e); }
      if (encrypt && tag) this._tag = adopt(tag).subarray(0, this._tagLength);
      return this._text(adopt(out), enc, true);
    },
    setAutoPadding(on = true) {
      if (this._ended) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Invalid state for operation setAutoPadding');
      n.cipherPadding(this._h, on);
      return this;
    },
    setAAD(b, options) {
      if (this._ended || !this._alg.endsWith('gcm')) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Invalid state for operation setAAD');
      n.cipherAad(this._h, toBytes(b, 'buffer', options?.encoding));
      return this;
    },
    _transform(chunk, enc, cb) { try { cb(null, this.update(chunk, enc)); } catch (e) { cb(e); } },
    _flush(cb) { try { cb(null, this.final()); } catch (e) { cb(e); } },
  });
  if (encrypt) C.prototype.getAuthTag = function () { if (!this._tag) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Invalid state for operation getAuthTag'); return this._tag; };
  else {
    C.prototype.setAuthTag = function (tag, enc) {
      tag = toBytes(tag, 'buffer', enc);
      if (this._ended || this._given || !this._alg.endsWith('gcm')) throw codedError(Error, 'ERR_CRYPTO_INVALID_STATE', 'Invalid state for operation setAuthTag');
      if (this._tagLength === undefined ? !isTagLength(tag.byteLength) : tag.byteLength !== this._tagLength) throw badTag(tag.byteLength);
      this._given = true;
      n.cipherTag(this._h, tag);
      return this;
    };
  }
  return callable(C);
}
const Cipheriv = cipherClass('Cipheriv', true), Decipheriv = cipherClass('Decipheriv', false);
const createCipheriv = (alg, key, iv, options) => new Cipheriv(alg, key, iv, options);
const createDecipheriv = (alg, key, iv, options) => new Decipheriv(alg, key, iv, options);

// ---------------------------------------------------------------- keys and signatures

const adoptAny = (v) => (v instanceof ArrayBuffer ? Buffer.from(v) : Buffer.from(v.buffer, v.byteOffset, v.byteLength));
const createSecretKey = (key, enc) => keys().createSecretKey(adoptAny(toBytes(key, 'key', enc)));
/** `sha256` from names such as `RSA-SHA256` or `sha256WithRSAEncryption`. */
function digestName(name) {
  const m = /sha-?(1|224|256|384|512)(?!\d)/i.exec(name);
  if (!m) throw codedError(Error, 'ERR_CRYPTO_INVALID_DIGEST', `Invalid digest: ${name}`);
  return `sha${m[1]}`;
}
function signOptions(key) {
  const { padding, saltLength, dsaEncoding = 'der' } = key ?? {};
  if (dsaEncoding !== 'der' && dsaEncoding !== 'ieee-p1363') throw invalidArgValue('options.dsaEncoding', dsaEncoding);
  return { padding, saltLength, plain: dsaEncoding === 'ieee-p1363' };
}
function sign(alg, data, key, cb) {
  if (cb !== undefined) checkFunction(cb);
  const digest = alg === null || alg === undefined ? undefined : digestName(alg);
  const out = keys().sign(keys().privateMaterial(key), digest, toBytes(data), signOptions(key));
  if (!cb) return out;
  process.nextTick(cb, null, out);
  return undefined;
}
function verify(alg, data, key, signature, cb) {
  if (cb !== undefined) checkFunction(cb);
  const digest = alg === null || alg === undefined ? undefined : digestName(alg);
  const ok = keys().verify(keys().parse(key, false), digest, toBytes(data), toBytes(signature, 'signature'), signOptions(key));
  if (!cb) return ok;
  process.nextTick(cb, null, ok);
  return undefined;
}
/** Collects the message, as the methods below want it whole. */
class Message extends Writable {
  _parts = [];
  constructor(alg, options) {
    checkString(alg, 'algorithm');
    super(options);
    this._alg = digestName(alg);
  }
  update(data, enc) { this._parts.push(Buffer.from(adoptAny(toBytes(data, 'data', enc)))); return this; }
  _write(chunk, enc, cb) { this.update(chunk, enc); cb(); }
}
const Sign = callable(class Sign extends Message {
  sign(key, enc) {
    if (!key) throw codedError(Error, 'ERR_CRYPTO_SIGN_KEY_REQUIRED', 'No key provided to sign');
    return encode(sign(this._alg, Buffer.concat(this._parts), key), enc);
  }
});
const Verify = callable(class Verify extends Message {
  verify(key, signature, enc) { return verify(this._alg, Buffer.concat(this._parts), key, toBytes(signature, 'signature', enc)); }
});

function pairOptions(type, o = {}) {
  checkString(type, 'type');
  if (type === 'rsa') {
    checkInteger(o.modulusLength, 'options.modulusLength', 0);
    return { bits: o.modulusLength, exponent: o.publicExponent };
  }
  if (type === 'ec') { checkString(o.namedCurve, 'options.namedCurve'); return { curve: keys().curveOf(o.namedCurve) }; }
  if (type !== 'ed25519' && type !== 'x25519') unsupported(`A key pair of type '${type}'`);
  return {};
}
function encodePair(k, { publicKeyEncoding: pub, privateKeyEncoding: priv } = {}) {
  const pair = keys().keyPair(k);
  return { publicKey: pub ? keys().encode(pair.publicKey, pub) : pair.publicKey, privateKey: priv ? keys().encode(pair.privateKey, priv) : pair.privateKey };
}
const generateKeyPairSync = (type, options) => encodePair(keys().generate(type, pairOptions(type, options)), options);
function generateKeyPair(type, options, cb) {
  if (typeof options === 'function') { cb = options; options = undefined; }
  checkFunction(cb);
  keys().generate(type, pairOptions(type, options), (k) => {
    let pair;
    try { pair = encodePair(k, options); } catch (e) { cb(e); return; }
    cb(null, pair.publicKey, pair.privateKey);
  });
}
Object.defineProperty(generateKeyPair, require('util').promisify.args, { value: ['publicKey', 'privateKey'] });
function generateKeySync(type, { length } = {}) {
  checkString(type, 'type');
  if (type !== 'hmac' && type !== 'aes') throw invalidArgValue('type', type, 'must be a supported key type');
  checkInteger(length, 'options.length', 8, 2 ** 31 - 1);
  if (type === 'aes' && ![128, 192, 256].includes(length)) throw invalidArgValue('options.length', length);
  return keys().createSecretKey(randomBytes(length >> 3));
}
function generateKey(type, options, cb) {
  checkFunction(cb);
  const k = generateKeySync(type, options);
  process.nextTick(cb, null, k);
}

// ---------------------------------------------------------------- shared secrets and encryption

const bufferOr = (v, enc) => (typeof v === 'string' ? Buffer.from(v, enc) : adoptAny(toBytes(v, 'key')));
/** A point in the form with one coordinate, or with both. */
function encodePoint(pub, format = 'uncompressed') {
  if (format === 'compressed') return Buffer.concat([Buffer.from([2 + (pub.at(-1) & 1)]), pub.subarray(1, (pub.length + 1) / 2)]);
  if (format !== 'uncompressed') throw codedError(TypeError, 'ERR_CRYPTO_ECDH_INVALID_FORMAT', `Invalid ECDH format: ${format}`);
  return Buffer.from(pub);
}
const ECDH = callable(class ECDH {
  #curve; #key = null;
  constructor(curve) {
    checkString(curve, 'curve');
    this.#curve = keys().curveOf(curve);
  }
  generateKeys(enc, format) { this.#key = keys().generate('ec', { curve: this.#curve }); return this.getPublicKey(enc, format); }
  #own() { if (!this.#key) throw codedError(Error, 'ERR_CRYPTO_ECDH_INVALID_PUBLIC_KEY', 'Failed to get ECDH key: there is none yet'); return this.#key; }
  getPublicKey(enc, format) { return encode(encodePoint(this.#own().pub, format ?? undefined), enc); }
  getPrivateKey(enc) { return encode(Buffer.from(this.#own().priv), enc); }
  setPrivateKey(key, enc) {
    try { this.#key = keys().ecKey(this.#curve, bufferOr(key, enc)); } catch { throw codedError(Error, 'ERR_CRYPTO_INVALID_KEYTYPE', 'Private key is not valid for specified curve.'); }
  }
  computeSecret(other, enc, outEnc) {
    let k;
    try { k = keys().ecKey(this.#curve, undefined, bufferOr(other, enc)); } catch { throw codedError(Error, 'ERR_CRYPTO_ECDH_INVALID_PUBLIC_KEY', 'Public key is not valid for specified curve'); }
    return encode(keys().agree(this.#own(), k), outEnc);
  }
  static convertKey(key, curve, enc, outEnc, format) { return encode(encodePoint(keys().ecKey(keys().curveOf(curve), undefined, bufferOr(key, enc)).pub, format), outEnc); }
});
const createECDH = (curve) => new ECDH(curve);
function diffieHellman({ privateKey, publicKey } = {}, cb) {
  const secret = keys().agree(keys().privateMaterial(privateKey), keys().parse(publicKey, false));
  if (!cb) return secret;
  process.nextTick(cb, null, secret);
  return undefined;
}
const rsaOptions = (key) => ({ padding: key?.padding, hash: key?.oaepHash && digestName(key.oaepHash), label: key?.oaepLabel && adoptAny(toBytes(key.oaepLabel)) });
const publicEncrypt = (key, data) => keys().rsaEncrypt(keys().parse(key, false), adoptAny(toBytes(data, 'buffer')), rsaOptions(key));
const privateDecrypt = (key, data) => Buffer.from(keys().rsaDecrypt(keys().privateMaterial(key), adoptAny(toBytes(data, 'buffer')), rsaOptions(key)));
const privateEncrypt = (key, data) => keys().rsaEncrypt(keys().privateMaterial(key), adoptAny(toBytes(data, 'buffer')), {}, true);
const publicDecrypt = (key, data) => Buffer.from(keys().rsaDecrypt(keys().parse(key, false), adoptAny(toBytes(data, 'buffer')), {}, false));

function getCipherInfo(name, options) {
  if (typeof name !== 'string' && typeof name !== 'number') throw invalidArgType('nameOrNid', ['string', 'number'], name);
  if (options !== undefined) checkObject(options, 'options');
  const { keyLength, ivLength } = options ?? {};
  if (keyLength !== undefined) checkInteger(keyLength, 'options.keyLength');
  if (ivLength !== undefined) checkInteger(ivLength, 'options.ivLength');
  const [, bits, mode] = /^aes-(128|256)-(cbc|ctr|ecb|gcm)$/i.exec(name)?.map((s) => s.toLowerCase()) ?? [];
  if (!mode) return undefined;
  const info = { mode, name: `aes-${bits}-${mode}`, nid: { 128: { ecb: 418, cbc: 419, ctr: 904, gcm: 895 }, 256: { ecb: 426, cbc: 427, ctr: 906, gcm: 901 } }[bits][mode] };
  if (mode === 'cbc' || mode === 'ecb') info.blockSize = 16;
  if (mode !== 'ecb') info.ivLength = mode === 'gcm' ? ivLength ?? 12 : 16;
  info.keyLength = bits / 8;
  if ((keyLength !== undefined && keyLength !== info.keyLength) || (ivLength !== undefined && (ivLength < 1 || ivLength !== info.ivLength))) return undefined;
  return info;
}

module.exports = {
  Hash, Hmac, Cipheriv, Decipheriv, createHash, createHmac, hash, getHashes: () => HASHES.slice(), getCiphers: () => CIPHERS.slice(),
  randomBytes, pseudoRandomBytes: randomBytes, randomFill, randomFillSync, randomInt, randomUUID: () => n.randomUUID(), timingSafeEqual,
  pbkdf2, pbkdf2Sync, hkdf, hkdfSync, scrypt, scryptSync, createCipheriv, createDecipheriv, createSecretKey,
  getCipherInfo,
  getRandomValues: (a) => crypto.getRandomValues(a), getFips: () => 0,
  Sign, Verify, createSign: (alg, options) => new Sign(alg, options), createVerify: (alg, options) => new Verify(alg, options), sign, verify,
  generateKeyPair, generateKeyPairSync, generateKey, generateKeySync,
  getCurves: () => ['prime256v1', 'secp384r1'],
  ECDH, createECDH, diffieHellman, publicEncrypt, privateDecrypt, privateEncrypt, publicDecrypt,
  constants: { RSA_PKCS1_PADDING: 1, RSA_NO_PADDING: 3, RSA_PKCS1_OAEP_PADDING: 4, RSA_PKCS1_PSS_PADDING: 6, RSA_PSS_SALTLEN_DIGEST: -1, RSA_PSS_SALTLEN_MAX_SIGN: -2, RSA_PSS_SALTLEN_AUTO: -2 },
};
for (const name of ['KeyObject', 'createPrivateKey', 'createPublicKey']) lazy(module.exports, name, () => keys()[name]);
lazy(module.exports, 'X509Certificate', () => require('internal/x509').X509Certificate);
lazy(module.exports, 'webcrypto', () => globalThis.crypto);
lazy(module.exports, 'subtle', () => globalThis.crypto.subtle);
for (const name of ['createDiffieHellman', 'getDiffieHellman']) {
  module.exports[name] = () => unsupported(`crypto.${name}()`);
}
