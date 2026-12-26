'use strict';
// Asymmetric keys: their encodings (PEM, DER, JWK) and signatures.
// Inside, a key is { kind, curve?, pub, priv? }: PKCS#1 for RSA, point and scalar for EC, 32 bytes each for Ed25519 and X25519.
const process = require('process');
const n = native('crypto');
const { Buffer } = require('buffer');
const { codedError, invalidArgType, invalidArgValue } = require('internal/errors');
const view = (v) => (v instanceof ArrayBuffer ? Buffer.from(v) : Buffer.from(v.buffer, v.byteOffset, v.byteLength));
const isBytes = (v) => ArrayBuffer.isView(v) || v instanceof ArrayBuffer;
const undecodable = (why = 'unsupported') => codedError(Error, 'ERR_OSSL_UNSUPPORTED', `error:1E08010C:DECODER routines::${why}`);
const unsupported = (what) => codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', `${what} is not supported`);

// ---------------------------------------------------------------- DER

const SEQ = 0x30, INT = 2, BITS = 3, OCTETS = 4, NULL = 5, OID = 6;
function tlv(tag, ...parts) {
  const body = Buffer.concat(parts), size = [];
  for (let l = body.length; l > 0; l = Math.floor(l / 256)) size.unshift(l & 255);
  return Buffer.concat([Buffer.from(body.length < 128 ? [tag, body.length] : [tag, 0x80 | size.length, ...size]), body]);
}
const seq = (...parts) => tlv(SEQ, ...parts);
const trim = (b) => { let i = 0; while (i < b.length - 1 && b[i] === 0) i++; return b.subarray(i); };
const int = (v) => { const b = trim(typeof v === 'number' ? Buffer.from([v >> 24, v >> 16, v >> 8, v]) : v); return tlv(INT, Buffer.from(b[0] & 0x80 ? [0] : []), b); };
const oid = (hex) => tlv(OID, Buffer.from(hex, 'hex'));
const bits = (b) => tlv(BITS, Buffer.from([0]), b);
class Reader {
  constructor(b) { this.b = b; this.at = 0; }
  get tag() { return this.b[this.at]; }
  /** Contents of the next element, which must have this tag. */
  read(tag) {
    const { b } = this;
    let at = this.at + 1, size = b[at++];
    if (b[this.at] !== tag || size === undefined) throw undecodable();
    if (size & 0x80) {
      const count = size & 0x7F;
      if (count === 0 || count > 4 || at + count > b.length) throw undecodable();
      size = b.readUIntBE(at, count);
      at += count;
    }
    if (at + size > b.length) throw undecodable();
    this.at = at + size;
    return b.subarray(at, this.at);
  }
  in(tag) { return new Reader(this.read(tag)); }
  int() { return trim(this.read(INT)); }
  number() { const b = this.int(); if (b.length > 4) throw undecodable(); return b.readUIntBE(0, b.length); }
  oid() { return this.read(OID).toString('hex'); }
  bits() { return this.read(BITS).subarray(1); }
  skip() { this.read(this.tag); return this; }
}

// ---------------------------------------------------------------- encodings

const RSA = '2a864886f70d010101', EC = '2a8648ce3d0201', EDWARDS = { '2b6570': 'ed25519', '2b656e': 'x25519' };
const CURVES = { 'P-256': { oid: '2a8648ce3d030107', name: 'prime256v1', size: 32 }, 'P-384': { oid: '2b81040022', name: 'secp384r1', size: 48 } };
const PBES2 = '2a864886f70d01050d', PBKDF2 = '2a864886f70d01050c';
const PRFS = { '2a864886f70d0207': 'sha1', '2a864886f70d0209': 'sha256', '2a864886f70d020a': 'sha384', '2a864886f70d020b': 'sha512' };
const CBC = { '608648016503040102': 128, '608648016503040116': 192, '60864801650304012a': 256 };

function curveOf(id) {
  const curve = Object.keys(CURVES).find((c) => CURVES[c].oid === id || CURVES[c].name === id || c === id);
  if (!curve) throw unsupported('This elliptic curve');
  return curve;
}
const pad = (b, size) => { if (b.length > size) throw undecodable(); return Buffer.concat([Buffer.alloc(size - b.length), b]); };
function rsaParts(priv) {
  const r = new Reader(priv).in(SEQ);
  r.int();
  return Object.fromEntries(['n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'].map((k) => [k, r.int()]));
}
const rsaPrivate = (p) => seq(int(0), ...['n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'].map((k) => int(p[k])));
const rsaPublic = ({ n: modulus, e }) => seq(int(modulus), int(e));
const rsaKey = (priv) => { const p = rsaParts(priv); return { kind: 'rsa', pub: rsaPublic(p), priv: rsaPrivate(p) }; };
function ecKey(curve, priv, pub) {
  const { size } = CURVES[curve];
  priv &&= pad(trim(priv), size);
  // Also takes compressed points.
  pub = pub ? n.ecPoint(curve, pub) : n.ecPublic(curve, priv);
  if (!pub) throw undecodable('invalid key');
  return { kind: 'ec', curve, pub: view(pub), priv };
}
const edKey = (seed, kind) => { if (seed.length !== 32) throw undecodable(); return { kind, pub: view(kind === 'x25519' ? n.ecPublic('X25519', seed) : n.ed25519Public(seed)), priv: seed }; };

const decoders = {
  pkcs1: (b) => rsaKey(b),
  sec1(b, curve) {
    const r = new Reader(b).in(SEQ);
    let pub;
    r.int();
    const priv = r.read(OCTETS);
    while (r.at < r.b.length) {
      if (r.tag === 0xA0) curve ??= curveOf(r.in(0xA0).oid());
      else if (r.tag === 0xA1) pub = r.in(0xA1).bits();
      else r.skip();
    }
    if (!curve) throw undecodable();
    return ecKey(curve, priv, pub);
  },
  pkcs8(b, passphrase) {
    const r = new Reader(b).in(SEQ);
    if (r.tag === SEQ) return decoders.pkcs8(decrypt(r, passphrase));
    r.int();
    const alg = r.in(SEQ), kind = alg.oid(), key = r.read(OCTETS);
    if (kind === RSA) return rsaKey(key);
    if (kind === EC) return decoders.sec1(key, curveOf(alg.oid()));
    if (EDWARDS[kind]) return edKey(new Reader(key).read(OCTETS), EDWARDS[kind]);
    throw unsupported('This kind of key');
  },
  spki(b) {
    const r = new Reader(b).in(SEQ), alg = r.in(SEQ), kind = alg.oid(), key = r.bits();
    if (kind === RSA) return decoders.pkcs1Public(key);
    if (kind === EC) return ecKey(curveOf(alg.oid()), undefined, key);
    if (EDWARDS[kind] && key.length === 32) return { kind: EDWARDS[kind], pub: key };
    throw unsupported('This kind of key');
  },
  pkcs1Public(b) {
    const r = new Reader(b).in(SEQ);
    return { kind: 'rsa', pub: rsaPublic({ n: r.int(), e: r.int() }) };
  },
  certificate(b) {
    const r = new Reader(b).in(SEQ).in(SEQ);
    if (r.tag === 0xA0) r.skip();
    r.skip().skip().skip().skip().skip(); // serial, algorithm, issuer, validity, subject
    const start = r.at;
    r.skip();
    return decoders.spki(r.b.subarray(start, r.at));
  },
};
const algorithm = (key) => (key.kind === 'rsa' ? seq(oid(RSA), tlv(NULL)) : key.kind === 'ec' ? seq(oid(EC), oid(CURVES[key.curve].oid)) : seq(oid(Object.keys(EDWARDS).find((id) => EDWARDS[id] === key.kind))));
const encoders = {
  pkcs1: (key) => key.priv,
  pkcs1Public: (key) => key.pub,
  sec1: (key, inside) => seq(int(1), tlv(OCTETS, key.priv), ...(inside ? [] : [tlv(0xA0, oid(CURVES[key.curve].oid))]), tlv(0xA1, bits(key.pub))),
  pkcs8: (key) => seq(int(0), algorithm(key), tlv(OCTETS, key.kind === 'rsa' ? key.priv : key.kind === 'ec' ? encoders.sec1(key, true) : tlv(OCTETS, key.priv))),
  spki: (key) => seq(algorithm(key), bits(key.pub)),
};

/** The PKCS#8 key inside an encrypted one. `r` is at its algorithm. */
function decrypt(r, passphrase) {
  const { pbkdf2Sync, createDecipheriv } = require('crypto');
  if (passphrase === undefined || passphrase === null) throw codedError(TypeError, 'ERR_MISSING_PASSPHRASE', 'Passphrase required for encrypted key');
  const alg = r.in(SEQ), data = r.read(OCTETS);
  if (alg.oid() !== PBES2) throw unsupported('This key encryption');
  const methods = alg.in(SEQ), kdf = methods.in(SEQ), cipher = methods.in(SEQ);
  const size = kdf.oid() === PBKDF2 && CBC[cipher.oid()];
  if (!size) throw unsupported('This key encryption');
  const p = kdf.in(SEQ), salt = p.read(OCTETS), rounds = p.number();
  if (p.tag === INT) p.skip();
  const prf = p.tag === SEQ ? PRFS[p.in(SEQ).oid()] : 'sha1';
  if (!prf) throw unsupported('This key encryption');
  const d = createDecipheriv(`aes-${size}-cbc`, pbkdf2Sync(passphrase, salt, rounds, size / 8, prf), cipher.read(OCTETS));
  try { return Buffer.concat([d.update(data), d.final()]); } catch { throw codedError(Error, 'ERR_OSSL_BAD_DECRYPT', 'error:1C800064:Provider routines::bad decrypt'); }
}
function encrypt(der, name, passphrase) {
  const { pbkdf2Sync, createCipheriv, randomBytes } = require('crypto');
  const size = +/^aes-?(128|192|256)-cbc$/i.exec(name)?.[1];
  if (!size) throw unsupported(`Key encryption with ${name}`);
  if (passphrase === undefined) throw invalidArgValue('options.passphrase', passphrase);
  const salt = randomBytes(16), iv = randomBytes(16), rounds = 100_000;
  const c = createCipheriv(`aes-${size}-cbc`, pbkdf2Sync(passphrase, salt, rounds, size / 8, 'sha256'), iv);
  const prf = Object.keys(PRFS).find((k) => PRFS[k] === 'sha256'), cbc = Object.keys(CBC).find((k) => CBC[k] === size);
  const kdf = seq(oid(PBKDF2), seq(tlv(OCTETS, salt), int(rounds), seq(oid(prf), tlv(NULL))));
  return seq(seq(oid(PBES2), seq(kdf, seq(oid(cbc), tlv(OCTETS, iv)))), tlv(OCTETS, c.update(der), c.final()));
}

const LABELS = { 'PRIVATE KEY': 'pkcs8', 'ENCRYPTED PRIVATE KEY': 'pkcs8', 'RSA PRIVATE KEY': 'pkcs1', 'EC PRIVATE KEY': 'sec1', 'PUBLIC KEY': 'spki', 'RSA PUBLIC KEY': 'pkcs1Public', CERTIFICATE: 'certificate' };
function fromPem(text, passphrase) {
  for (const [, label, body] of text.matchAll(/-----BEGIN ([A-Z0-9 ]+)-----([^-]*)-----END \1-----/g)) {
    if (body.includes(':')) throw unsupported('This key encryption');
    if (Object.hasOwn(LABELS, label)) return decoders[LABELS[label]](Buffer.from(body, 'base64'), label.endsWith('PRIVATE KEY') && LABELS[label] === 'pkcs8' ? passphrase : undefined);
  }
  throw undecodable();
}
function toPem(der, label) {
  return `-----BEGIN ${label}-----\n${der.toString('base64').replace(/.{1,64}/g, '$&\n')}-----END ${label}-----\n`;
}
const fromUrl = (s) => { if (typeof s !== 'string') throw codedError(Error, 'ERR_CRYPTO_INVALID_JWK', 'Invalid JWK data'); return Buffer.from(s, 'base64url'); };
function fromJwk(k) {
  if (k.kty === 'RSA') {
    const p = Object.fromEntries(['n', 'e'].map((f) => [f, fromUrl(k[f])]));
    if (k.d === undefined) return { kind: 'rsa', pub: rsaPublic(p) };
    return rsaKey(rsaPrivate({ ...p, ...Object.fromEntries(['d', 'p', 'q', 'dp', 'dq', 'qi'].map((f) => [f, fromUrl(k[f])])) }));
  }
  if (k.kty === 'EC') {
    const curve = curveOf(k.crv), { size } = CURVES[curve];
    return ecKey(curve, k.d === undefined ? undefined : fromUrl(k.d), Buffer.concat([Buffer.from([4]), pad(fromUrl(k.x), size), pad(fromUrl(k.y), size)]));
  }
  if (k.kty === 'OKP' && (k.crv === 'Ed25519' || k.crv === 'X25519')) {
    const kind = k.crv.toLowerCase();
    if (k.d !== undefined) return edKey(fromUrl(k.d), kind);
    const pub = fromUrl(k.x);
    if (pub.length === 32) return { kind, pub };
  }
  throw codedError(Error, 'ERR_CRYPTO_INVALID_JWK', 'Invalid JWK data');
}
function toJwk({ kind, curve, pub, priv }) {
  const url = (b) => b.toString('base64url');
  if (kind === 'rsa') {
    if (priv) return { kty: 'RSA', ...Object.fromEntries(Object.entries(rsaParts(priv)).map(([k, v]) => [k, url(v)])) };
    const r = new Reader(pub).in(SEQ);
    return { kty: 'RSA', n: url(r.int()), e: url(r.int()) };
  }
  const d = priv ? { d: url(priv) } : {};
  if (kind !== 'ec') return { kty: 'OKP', crv: kind === 'x25519' ? 'X25519' : 'Ed25519', x: url(pub), ...d };
  const { size } = CURVES[curve];
  return { kty: 'EC', crv: curve, x: url(pub.subarray(1, 1 + size)), y: url(pub.subarray(1 + size)), ...d };
}

// ---------------------------------------------------------------- key objects

const make = Symbol('make');
let material;
class KeyObject {
  #k;
  constructor(token, type, k) {
    if (token !== make && !['secret', 'public', 'private'].includes(token)) throw invalidArgValue('type', token);
    if (token !== make) throw invalidArgType('handle', 'object', type);
    Object.defineProperty(this, 'type', { value: type, enumerable: true });
    this.#k = k;
  }
  static { material = (o) => o.#k; }
  static from(key) {
    const { raw } = require('internal/webcrypto');
    const k = raw(key);
    return new KeyObject(make, key.type, key.type === 'secret' ? Buffer.from(k) : k);
  }
  get symmetricKeySize() { return this.type === 'secret' ? this.#k.length : undefined; }
  get asymmetricKeyType() { return this.type === 'secret' ? undefined : this.#k.kind; }
  get asymmetricKeyDetails() {
    if (this.type === 'secret') return undefined;
    const { kind, curve, pub } = this.#k;
    if (kind === 'ec') return { namedCurve: CURVES[curve].name };
    if (kind !== 'rsa') return {};
    const r = new Reader(pub).in(SEQ), modulus = r.int();
    return { modulusLength: modulus.length * 8 - Math.clz32(modulus[0]) + 24, publicExponent: BigInt(`0x${r.int().toString('hex')}`) };
  }
  export(o) {
    if (this.type === 'secret') return o?.format === 'jwk' ? { kty: 'oct', k: this.#k.toString('base64url') } : Buffer.from(this.#k);
    if (o === null || typeof o !== 'object') throw invalidArgType('options', 'object', o);
    return encode(this, o);
  }
  equals(o) {
    if (!(o instanceof KeyObject)) throw invalidArgType('otherKeyObject', 'KeyObject', o);
    if (o.type !== this.type) return false;
    const [a, b] = this.type === 'secret' ? [this.#k, o.#k] : [this, o].map((k) => encode(k, { format: 'der', type: k.type === 'public' ? 'spki' : 'pkcs8' }));
    return a.length === b.length && n.timingSafeEqual(a, b);
  }
  get [Symbol.toStringTag]() { return 'KeyObject'; }
}
function encode(key, { type, format, cipher, passphrase }) {
  const k = material(key), isPublic = key.type === 'public';
  if (format === 'jwk') return toJwk(isPublic ? { ...k, priv: undefined } : k);
  if (format !== 'pem' && format !== 'der') throw invalidArgValue('options.format', format);
  if (isPublic ? type !== 'spki' && type !== 'pkcs1' : !['pkcs8', 'pkcs1', 'sec1'].includes(type)) throw invalidArgValue('options.type', type);
  if ((type === 'pkcs1' && k.kind !== 'rsa') || (type === 'sec1' && k.kind !== 'ec')) throw codedError(Error, 'ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS', `The selected key encoding ${type} ${type === 'pkcs1' ? 'can only be used for RSA keys' : 'can only be used for EC keys'}.`);
  let der = encoders[isPublic && type === 'pkcs1' ? 'pkcs1Public' : type](k);
  let label = { pkcs8: 'PRIVATE KEY', spki: 'PUBLIC KEY', sec1: 'EC PRIVATE KEY', pkcs1: isPublic ? 'RSA PUBLIC KEY' : 'RSA PRIVATE KEY' }[type];
  if (cipher) {
    if (type !== 'pkcs8') throw codedError(Error, 'ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS', `The selected key encoding ${type} does not support encryption.`);
    der = encrypt(der, cipher, passphrase);
    label = 'ENCRYPTED PRIVATE KEY';
  }
  return format === 'pem' ? toPem(der, label) : der;
}
const createSecretKey = (bytes) => new KeyObject(make, 'secret', Buffer.from(bytes));

/** Key material from anything Node takes as a key. */
function parse(input, wantPrivate) {
  if (input instanceof KeyObject) {
    if (input.type === 'secret') throw codedError(TypeError, 'ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE', `Invalid key object type secret, expected ${wantPrivate ? 'private' : 'private or public'}.`);
    return input.type === 'public' ? { ...material(input), priv: undefined } : material(input);
  }
  let { key, format = 'pem', type, passphrase } = typeof input === 'string' || isBytes(input) ? { key: input } : input ?? {};
  if (key instanceof KeyObject) return parse(key, wantPrivate);
  if (format === 'jwk') return fromJwk(key);
  if (typeof key !== 'string' && !isBytes(key)) throw invalidArgType('key', ['string', 'ArrayBuffer', 'Buffer', 'TypedArray', 'DataView', 'KeyObject'], key ?? input);
  if (format === 'pem') return fromPem(typeof key === 'string' ? key : view(key).toString('latin1'), passphrase);
  if (format !== 'der') throw invalidArgValue('options.format', format);
  if (typeof key === 'string') key = Buffer.from(key, input.encoding);
  if (!wantPrivate && type === 'pkcs1') { try { return decoders.pkcs1Public(view(key)); } catch { /* a private one, then */ } }
  if (!['pkcs1', 'pkcs8', 'sec1', 'spki'].includes(type)) throw invalidArgValue('options.type', type);
  return type === 'pkcs8' ? decoders.pkcs8(view(key), passphrase) : decoders[type](view(key));
}
function privateMaterial(input) {
  const k = parse(input, true);
  if (!k.priv) throw input instanceof KeyObject ? codedError(TypeError, 'ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE', 'Invalid key object type public, expected private.') : undecodable();
  return k;
}
const createPrivateKey = (input) => {
  if (input instanceof KeyObject) throw invalidArgType('key', ['string', 'ArrayBuffer', 'Buffer', 'TypedArray', 'DataView', 'object'], input);
  return new KeyObject(make, 'private', privateMaterial(input));
};
const createPublicKey = (input) => new KeyObject(make, 'public', { ...parse(input, false), priv: undefined });

// ---------------------------------------------------------------- signatures

const PSS = 6;
/** Name of the method for the binding. */
function method(k, digest, { padding, saltLength } = {}) {
  if (k.kind === 'ed25519') return 'ed25519';
  if (k.kind === 'x25519') throw unsupported('Signing with an X25519 key');
  if (!digest) throw unsupported('Signing without a digest');
  if (k.kind === 'ec') return `ecdsa-${k.curve}-${digest}`;
  if (padding !== PSS) return `rsa-pkcs1-${digest}`;
  if (saltLength !== undefined && saltLength !== -1 && saltLength !== -2 && saltLength !== digest.slice(3) / 8) throw unsupported('A PSS salt of another length than the digest');
  return `rsa-pss-${digest}`;
}
/** ECDSA signatures are DER for Node, and two plain numbers for the web and `ieee-p1363`. */
function toPlain(k, sig) {
  const r = new Reader(sig).in(SEQ), { size } = CURVES[k.curve];
  return Buffer.concat([pad(r.int(), size), pad(r.int(), size)]);
}
function fromPlain(k, sig) {
  const { size } = CURVES[k.curve];
  return sig.length === size * 2 ? seq(int(sig.subarray(0, size)), int(sig.subarray(size))) : null;
}
function sign(k, digest, data, options) {
  const name = method(k, digest, options), sig = n.sign(name, k.priv, k.pub, data);
  if (sig === null) throw unsupported(`Signing with ${name}`);
  return k.kind === 'ec' && options?.plain ? toPlain(k, view(sig)) : view(sig);
}
function verify(k, digest, data, sig, options) {
  if (k.kind === 'ec' && options?.plain && !(sig = fromPlain(k, view(sig)))) return false;
  const name = method(k, digest, options), ok = n.verify(name, k.pub, data, sig);
  if (ok === null) throw unsupported(`Verifying with ${name}`);
  return ok;
}

// ---------------------------------------------------------------- shared secrets and encryption

/** What the owners of both keys can calculate. */
function agree(own, other) {
  if (own.kind !== other.kind || own.curve !== other.curve || !['ec', 'x25519'].includes(own.kind)) throw codedError(Error, 'ERR_CRYPTO_INCOMPATIBLE_KEY', 'Incompatible keys for a shared secret');
  const secret = n.agree(own.curve ?? 'X25519', own.priv, other.pub);
  if (!secret) throw codedError(Error, 'ERR_CRYPTO_OPERATION_FAILED', 'Failed to derive a shared secret');
  return view(secret);
}

const PKCS1 = 1, OAEP = 4;
const badPadding = () => codedError(Error, 'ERR_OSSL_RSA_OAEP_DECODING_ERROR', 'error:02000079:rsa routines::oaep decoding error');
const digest = (hash, ...parts) => { const h = require('crypto').createHash(hash); for (const p of parts) h.update(p); return h.digest(); };
/** `data` mixed with a stream made from `seed` (MGF1). */
function mask(hash, seed, data) {
  const out = Buffer.from(data);
  for (let at = 0, i = 0; at < out.length; i++) for (const b of digest(hash, seed, Buffer.from([i >> 24, i >> 16, i >> 8, i]))) if (at < out.length) out[at++] ^= b;
  return out;
}
function rsaPower(k, block, isPrivate) {
  const { n: modulus, e, d } = isPrivate ? rsaParts(k.priv) : (([r]) => ({ n: r.int(), e: r.int() }))([new Reader(k.pub).in(SEQ)]);
  const out = n.rsaPower(block, modulus, e, d);
  if (!out) throw codedError(Error, 'ERR_OSSL_RSA_DATA_TOO_LARGE_FOR_MODULUS', 'error:02000084:rsa routines::data too large for modulus');
  return view(out);
}
function rsaSize(k) {
  if (k.kind !== 'rsa') throw unsupported(`Encryption with a key of type ${k.kind}`);
  return new Reader(k.pub).in(SEQ).int().length;
}
function rsaBlock(type, data, size) {
  const fill = size - 3 - data.length;
  if (fill < 8) throw codedError(Error, 'ERR_OSSL_RSA_DATA_TOO_LARGE_FOR_KEY_SIZE', 'error:0200006E:rsa routines::data too large for key size');
  const random = view(n.randomFill(new Uint8Array(fill)));
  return Buffer.concat([Buffer.from([0, type]), type === 1 ? Buffer.alloc(fill, 255) : random.map((b) => b || 1), Buffer.from([0]), data]);
}
/** With `isPrivate`, what only the owner of the private key can make and all can read. */
function rsaEncrypt(k, data, { padding = OAEP, hash = 'sha1', label = Buffer.alloc(0) } = {}, isPrivate = false) {
  const size = rsaSize(k);
  if (padding === PKCS1 || isPrivate) return rsaPower(k, rsaBlock(isPrivate ? 1 : 2, data, size), isPrivate);
  if (padding !== OAEP) throw unsupported(`RSA padding ${padding}`);
  const lHash = digest(hash, label), fill = size - data.length - 2 * lHash.length - 2;
  if (fill < 0) throw codedError(Error, 'ERR_OSSL_RSA_DATA_TOO_LARGE_FOR_KEY_SIZE', 'error:0200006E:rsa routines::data too large for key size');
  const seed = view(n.randomFill(new Uint8Array(lHash.length)));
  const db = mask(hash, seed, Buffer.concat([lHash, Buffer.alloc(fill), Buffer.from([1]), data]));
  return rsaPower(k, Buffer.concat([Buffer.from([0]), mask(hash, db, seed), db]), false);
}
function rsaDecrypt(k, data, { padding = OAEP, hash = 'sha1', label = Buffer.alloc(0) } = {}, isPrivate = true) {
  if (data.length !== rsaSize(k)) throw codedError(Error, 'ERR_OSSL_RSA_DATA_LEN_NOT_EQUAL_TO_MOD_LEN', 'error:0200006C:rsa routines::data greater than mod len');
  const block = rsaPower(k, data, isPrivate);
  if (!isPrivate) {
    const end = block.indexOf(0, 2);
    if (block[0] !== 0 || block[1] !== 1 || end < 10 || block.subarray(2, end).some((b) => b !== 255)) throw codedError(Error, 'ERR_OSSL_RSA_PADDING_CHECK_FAILED', 'error:02000072:rsa routines::padding check failed');
    return block.subarray(end + 1);
  }
  // Answers to it tell attackers too much (Bleichenbacher), so Node dropped it for a time too.
  if (padding !== OAEP) throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', 'RSA_PKCS1_PADDING is not supported for private decryption');
  const lHash = digest(hash, label), size = lHash.length, masked = block.subarray(1 + size);
  if (block.length < 2 * size + 2) throw badPadding();
  const db = mask(hash, mask(hash, masked, block.subarray(1, 1 + size)), masked);
  // One error for everything, found after looking at all of it.
  let bad = block[0] | !n.timingSafeEqual(db.subarray(0, size), lHash), start = 0;
  for (let i = size, found = 0; i < db.length; i++) {
    bad |= !found & (db[i] > 1);
    if (db[i] === 1 && !found) { found = 1; start = i + 1; }
  }
  if (bad || !start) throw badPadding();
  return db.subarray(start);
}

// ---------------------------------------------------------------- new keys

/** `then` gets the key later; without it the result comes back at once. */
function generate(kind, { curve, bits: size = 2048, exponent = 65537 }, then) {
  const give = (k) => (then ? process.nextTick(then, k) : k);
  if (kind === 'ed25519' || kind === 'x25519') return give(edKey(view(n.randomFill(new Uint8Array(32))), kind));
  if (kind === 'ec') return give(decoders.pkcs8(view(n.generateEc(curve))));
  if (size < 512 || size > 8192 || size % 16) throw unsupported(`An RSA key of ${size} bits`);
  if (exponent < 65537 || exponent > 0xFFFFFFFF || exponent % 2 === 0) throw unsupported(`The public exponent ${exponent}`);
  const names = ['n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'];
  const build = (parts) => rsaKey(rsaPrivate(Object.fromEntries(names.map((k, i) => [k, view(parts[i])]))));
  if (!then) return build(n.generateRsa(size, exponent));
  return n.generateRsa(size, exponent, (parts) => then(build(parts)));
}
const keyPair = (k) => ({ publicKey: new KeyObject(make, 'public', { ...k, priv: undefined }), privateKey: new KeyObject(make, 'private', k) });

module.exports = {
  KeyObject, createSecretKey, createPrivateKey, createPublicKey, parse, privateMaterial, encode, keyPair, generate, sign, verify, agree, rsaEncrypt, rsaDecrypt,
  Reader, decoders, encoders, fromJwk, toJwk, curveOf, ecKey, material: (o) => material(o),
};
