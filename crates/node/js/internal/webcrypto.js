'use strict';
const { Buffer } = require('buffer');
const c = native('crypto');
const { toBytes, concat } = require('internal/blob');
const HASHES = ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512'];
const bytes = (v) => {
  if (!(v instanceof ArrayBuffer) && !ArrayBuffer.isView(v)) throw new TypeError('The provided value is not of type BufferSource');
  return toBytes(v);
};
const unsupported = (what) => new DOMException(`${what} is not supported`, 'NotSupportedError');
const hashName = (h) => {
  const name = String(typeof h === 'object' && h !== null ? h.name : h).toUpperCase();
  if (!HASHES.includes(name)) throw unsupported(name);
  return name;
};
const make = Symbol('make');
class CryptoKey {
  #k;
  constructor(token, type, extractable, algorithm, usages, raw) {
    if (token !== make) throw require('internal/errors').illegalConstructor();
    this.#k = { type, extractable, algorithm, usages, raw };
  }
  get type() { return this.#k.type; }
  get extractable() { return this.#k.extractable; }
  get algorithm() { return this.#k.algorithm; }
  get usages() { return this.#k.usages; }
  static raw(key, usage) {
    if (!(key instanceof CryptoKey)) throw new TypeError('key is not a CryptoKey');
    if (usage && !key.#k.usages.includes(usage)) throw new DOMException(`Unable to use this key to ${usage}`, 'InvalidAccessError');
    return key.#k.raw;
  }
  get [Symbol.toStringTag]() { return 'CryptoKey'; }
}
const { raw } = CryptoKey;
delete CryptoKey.raw;
const algName = (a) => String(typeof a === 'string' ? a : a?.name).toUpperCase();

const operationError = () => new DOMException('The operation failed for an operation-specific reason', 'OperationError');
function aes(alg, key, data, usage) {
  const name = algName(alg), k = raw(key, usage), encrypt = usage === 'encrypt' || usage === 'wrapKey';
  if (key.algorithm.name !== name) throw new DOMException('Key algorithm mismatch', 'InvalidAccessError');
  if (name === 'AES-CTR' && alg.length !== 128) throw unsupported('AES-CTR with a counter shorter than 128 bits');
  const h = c.cipher(`aes-${k.length * 8}-${name.slice(4).toLowerCase()}`, k, bytes(name === 'AES-CTR' ? alg.counter : alg.iv), encrypt);
  data = bytes(data);
  const tag = name === 'AES-GCM' ? (alg.tagLength ?? 128) / 8 : 0;
  if (tag) {
    if (alg.additionalData) c.cipherAad(h, bytes(alg.additionalData));
    if (!encrypt) {
      if (data.length < tag) throw operationError();
      c.cipherTag(h, data.slice(-tag));
      data = data.slice(0, -tag);
    }
  }
  try {
    const out = c.cipherUpdate(h, data), [rest, t] = c.cipherFinal(h);
    return concat(tag && encrypt ? [out, t.slice(0, tag)] : [out, rest]).buffer;
  } catch { throw operationError(); }
}
function hmac(alg, key, data, usage) {
  const h = c.hash(key.algorithm.hash.name, raw(key, usage));
  c.update(h, bytes(data));
  return c.digest(h);
}

// ---------------------------------------------------------------- key pairs

const PAIRS = { ECDSA: 'ec', ECDH: 'ec', ED25519: 'ed25519', X25519: 'x25519', 'RSASSA-PKCS1-V1_5': 'rsa', 'RSA-PSS': 'rsa', 'RSA-OAEP': 'rsa' };
const DERIVING = ['deriveKey', 'deriveBits'];
/** What private and public keys are for. */
const PAIR_USAGES = { ECDH: [DERIVING, []], X25519: [DERIVING, []], 'RSA-OAEP': [['decrypt', 'unwrapKey'], ['encrypt', 'wrapKey']] };
const pairUsages = (name) => PAIR_USAGES[name] ?? [['sign'], ['verify']];
const PAIR_NAMES = { ED25519: 'Ed25519', 'RSASSA-PKCS1-V1_5': 'RSASSA-PKCS1-v1_5' };
const lib = () => require('internal/keys');
/** Errors of the key code, as the web wants them. */
function dataError(fn) {
  try { return fn(); } catch (e) { throw new DOMException(e.message, e.code === 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM' ? 'NotSupportedError' : 'DataError'); }
}
function pairKey(alg, k, type, extractable, usages) {
  const name = algName(alg), algorithm = { name: PAIR_NAMES[name] ?? name };
  const allowed = pairUsages(name)[type === 'private' ? 0 : 1];
  if (usages.some((u) => !allowed.includes(u))) throw usageError(`Unsupported key usage for a ${algorithm.name} key`);
  if (type === 'private' && !usages.length) throw usageError('Usages cannot be empty when importing a private key.');
  if (k.kind === 'ec') algorithm.namedCurve = k.curve;
  if (k.kind === 'rsa') {
    const { n, e } = lib().toJwk({ ...k, priv: undefined }), { fromString } = native('encoding');
    const modulus = fromString(n, 'base64url');
    Object.assign(algorithm, { modulusLength: modulus.length * 8 - Math.clz32(modulus[0]) + 24, publicExponent: fromString(e, 'base64url'), hash: { name: hashName(alg.hash) } });
  }
  return new CryptoKey(make, type, type === 'public' || !!extractable, algorithm, [...usages], type === 'public' ? { ...k, priv: undefined } : k);
}
const usageError = (message) => new DOMException(message, 'SyntaxError');
function importPair(format, data, alg, extractable, usages) {
  const { decoders, fromJwk, ecKey, curveOf } = lib(), kind = PAIRS[algName(alg)];
  const k = dataError(() => {
    if (format === 'jwk') return fromJwk(data);
    data = Buffer.from(bytes(data));
    if (format === 'spki') return decoders.spki(data);
    if (format === 'pkcs8') return decoders.pkcs8(data);
    if (format !== 'raw' || kind === 'rsa') throw unsupported(`Key format ${format}`);
    if (kind !== 'ec' && data.length !== 32) throw new Error('Invalid key length');
    return kind === 'ec' ? ecKey(curveOf(alg.namedCurve), undefined, data) : { kind, pub: data };
  });
  if (k.kind !== kind || (kind === 'ec' && k.curve !== alg.namedCurve)) throw new DOMException('Key type mismatch', 'DataError');
  return pairKey(alg, k, k.priv ? 'private' : 'public', extractable, usages);
}
function exportPair(format, key, k) {
  const { encoders, toJwk } = lib(), wanted = { spki: 'public', raw: 'public', pkcs8: 'private' }[format];
  if (format === 'jwk') return { ...toJwk(k), key_ops: key.usages, ext: key.extractable };
  if (!wanted || (format === 'raw' && k.kind === 'rsa')) throw unsupported(`Key format ${format}`);
  if (wanted !== key.type) throw new DOMException(`Unable to export a ${key.type} key as ${format}`, 'InvalidAccessError');
  return toBytes(format === 'raw' ? k.pub : encoders[format](k)).slice().buffer;
}
async function generatePair(alg, extractable, usages) {
  const kind = PAIRS[algName(alg)], options = {};
  if (kind === 'ec') options.curve = dataError(() => lib().curveOf(alg.namedCurve));
  if (kind === 'rsa') Object.assign(options, { bits: alg.modulusLength, exponent: bytes(alg.publicExponent).reduce((a, b) => a * 256 + b, 0) });
  const [forPrivate, forPublic] = pairUsages(algName(alg));
  if (!usages.some((u) => forPrivate.includes(u))) throw usageError('Usages cannot be empty when creating a key.');
  const k = await new Promise((ok, no) => { try { dataError(() => lib().generate(kind, options, ok)); } catch (e) { no(e); } });
  return {
    publicKey: pairKey(alg, k, 'public', true, usages.filter((u) => forPublic.includes(u))),
    privateKey: pairKey(alg, k, 'private', extractable, usages.filter((u) => !forPublic.includes(u))),
  };
}
/** Arguments for `sign` and `verify` of the key code, before the data. */
function pairMethod(alg, key, usage) {
  const name = algName(alg), k = raw(key, usage);
  if (key.algorithm.name.toUpperCase() !== name) throw new DOMException('Key algorithm mismatch', 'InvalidAccessError');
  const hash = name === 'ECDSA' ? hashName(alg.hash) : key.algorithm.hash?.name;
  return [k, hash?.toLowerCase().replace('-', ''), { plain: true, padding: name === 'RSA-PSS' ? 6 : 1, saltLength: alg.saltLength }];
}

function rsa(alg, key, data, usage) {
  if (key.algorithm.name !== 'RSA-OAEP') throw new DOMException('Key algorithm mismatch', 'InvalidAccessError');
  const k = raw(key, usage), options = { hash: key.algorithm.hash.name.toLowerCase().replace('-', ''), label: alg.label && Buffer.from(bytes(alg.label)) };
  try { return toBytes(lib()[key.type === 'public' ? 'rsaEncrypt' : 'rsaDecrypt'](k, Buffer.from(bytes(data)), options)).slice().buffer; } catch { throw operationError(); }
}
const crypt = (alg, key, data, usage) => (algName(alg) === 'RSA-OAEP' ? rsa : aes)(alg, key, data, usage);
/** The key a secret is for: how many bits it takes. */
function bitsFor({ name, length, hash }) {
  name = String(name).toUpperCase();
  if (name === 'HKDF' || name === 'PBKDF2') return null;
  return length ?? (name === 'HMAC' ? (/SHA-(384|512)/.test(hashName(hash)) ? 1024 : 512) : 0);
}

class SubtleCrypto {
  async digest(alg, data) {
    const h = c.hash(hashName(alg));
    c.update(h, bytes(data));
    return c.digest(h).buffer;
  }
  async importKey(format, data, alg, extractable, usages) {
    const name = algName(alg);
    if (Object.hasOwn(PAIRS, name)) return importPair(format, data, alg, extractable, usages);
    let k;
    if (format === 'raw') k = bytes(data);
    else if (format === 'jwk' && data.kty === 'oct') k = native('encoding').fromString(data.k, 'base64url');
    else throw unsupported(`Key format ${format}`);
    const algorithm = { name };
    if (name === 'HMAC') Object.assign(algorithm, { hash: { name: hashName(alg.hash) }, length: k.length * 8 });
    else if (/^AES-(GCM|CBC|CTR)$/.test(name)) {
      if (![16, 24, 32].includes(k.length)) throw new DOMException('Invalid key length', 'DataError');
      algorithm.length = k.length * 8;
    } else if (name !== 'PBKDF2' && name !== 'HKDF') throw unsupported(name);
    return new CryptoKey(make, 'secret', !!extractable, algorithm, [...usages], k);
  }
  async exportKey(format, key) {
    const k = raw(key);
    if (!key.extractable) throw new DOMException('key is not extractable', 'InvalidAccessError');
    if (key.type !== 'secret') return exportPair(format, key, k);
    if (format === 'raw') return k.slice().buffer;
    if (format === 'jwk') return { kty: 'oct', k: native('encoding').toString(k, 'base64url'), ext: true, key_ops: key.usages };
    throw unsupported(`Key format ${format}`);
  }
  async generateKey(alg, extractable, usages) {
    const name = algName(alg);
    if (Object.hasOwn(PAIRS, name)) return generatePair(alg, extractable, usages);
    const bits = name === 'HMAC' ? alg.length ?? (/SHA-(384|512)/.test(hashName(alg.hash)) ? 1024 : 512) : alg.length;
    return this.importKey('raw', c.randomFill(new Uint8Array(bits / 8)), alg, extractable, usages);
  }
  async sign(alg, key, data) {
    if (Object.hasOwn(PAIRS, algName(alg))) {
      const [k, hash, options] = pairMethod(alg, key, 'sign');
      return dataError(() => toBytes(lib().sign(k, hash, bytes(data), options)).slice().buffer);
    }
    if (algName(alg) !== 'HMAC') throw unsupported(algName(alg));
    return hmac(alg, key, data, 'sign').buffer;
  }
  async verify(alg, key, signature, data) {
    if (Object.hasOwn(PAIRS, algName(alg))) {
      const [k, hash, options] = pairMethod(alg, key, 'verify');
      return dataError(() => lib().verify(k, hash, bytes(data), bytes(signature), options));
    }
    if (algName(alg) !== 'HMAC') throw unsupported(algName(alg));
    return c.timingSafeEqual(hmac(alg, key, data, 'verify'), bytes(signature));
  }
  async encrypt(alg, key, data) { return crypt(alg, key, data, 'encrypt'); }
  async decrypt(alg, key, data) { return crypt(alg, key, data, 'decrypt'); }
  async wrapKey(format, key, wrapping, alg) {
    const data = await this.exportKey(format, key);
    return crypt(alg, wrapping, format === 'jwk' ? toBytes(JSON.stringify(data)) : data, 'wrapKey');
  }
  async unwrapKey(format, data, wrapping, alg, keyAlg, extractable, usages) {
    data = crypt(alg, wrapping, data, 'unwrapKey');
    return this.importKey(format, format === 'jwk' ? JSON.parse(new TextDecoder().decode(data)) : data, keyAlg, extractable, usages);
  }
  async deriveBits(alg, key, length = null) {
    const name = algName(alg);
    if (key.algorithm.name.toUpperCase() !== name) throw new DOMException('Key algorithm mismatch', 'InvalidAccessError');
    if (!DERIVING.some((u) => key.usages.includes(u))) throw new DOMException('Unable to use this key to deriveBits', 'InvalidAccessError');
    if (name === 'ECDH' || name === 'X25519') {
      if (alg.public?.type !== 'public' || alg.public.algorithm.name !== key.algorithm.name) throw new DOMException('Key algorithm mismatch', 'InvalidAccessError');
      let secret;
      try { secret = lib().agree(raw(key), raw(alg.public)); } catch { throw operationError(); }
      if (length > secret.length * 8) throw operationError();
      const out = new Uint8Array(secret.subarray(0, length === null ? undefined : Math.ceil(length / 8)));
      if (length % 8) out[out.length - 1] &= 0xFF00 >> length % 8;
      return out.buffer;
    }
    if (length === null || length % 8) throw operationError();
    if (name === 'HKDF') {
      try { return require('crypto').hkdfSync(hashName(alg.hash).replace('-', ''), raw(key), bytes(alg.salt), bytes(alg.info), length / 8); } catch { throw operationError(); }
    }
    if (name !== 'PBKDF2') throw unsupported(name);
    const k = raw(key), salt = bytes(alg.salt), hash = hashName(alg.hash);
    return new Promise((ok, no) => c.pbkdf2(hash, k, salt, alg.iterations, length / 8, (r) => (r ? ok(r.buffer) : no(operationError()))));
  }
  async deriveKey(alg, key, derived, extractable, usages) {
    return this.importKey('raw', await this.deriveBits(alg, key, bitsFor(typeof derived === 'string' ? { name: derived } : derived)), derived, extractable, usages);
  }
  get [Symbol.toStringTag]() { return 'SubtleCrypto'; }
}
class Crypto {
  #subtle = new SubtleCrypto();
  get subtle() { return this.#subtle; }
  getRandomValues(v) {
    if (!ArrayBuffer.isView(v) || v instanceof DataView || /Float/.test(v.constructor.name)) throw new DOMException('The data argument must be an integer-type TypedArray', 'TypeMismatchError');
    if (v.byteLength > 65536) throw new DOMException(`The requested length (${v.byteLength}) exceeds 65,536 bytes`, 'QuotaExceededError');
    return c.randomFill(v);
  }
  randomUUID() { return c.randomUUID(); }
  get [Symbol.toStringTag]() { return 'Crypto'; }
}
module.exports = { crypto: new Crypto(), Crypto, CryptoKey, SubtleCrypto, raw };
