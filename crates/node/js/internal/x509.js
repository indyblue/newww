'use strict';
// Certificates: reading their fields, and which names they are good for.
const { Buffer } = require('buffer');
const { codedError, invalidArgType, invalidArgValue, checkBoolean, checkObject, checkOneOf, checkString } = require('internal/errors');
const keys = require('internal/keys');
const { Reader } = keys;
const { isIP } = native('net');
const unreadable = () => codedError(Error, 'ERR_CRYPTO_OPERATION_FAILED', 'Operation failed');

const BOOL = 1, OCTETS = 4, OID = 6, SEQ = 0x30, UTC_TIME = 0x17;
const NAMES = {
  '2.5.4.3': 'CN', '2.5.4.4': 'SN', '2.5.4.5': 'serialNumber', '2.5.4.6': 'C', '2.5.4.7': 'L', '2.5.4.8': 'ST', '2.5.4.9': 'street', '2.5.4.10': 'O',
  '2.5.4.11': 'OU', '2.5.4.12': 'title', '2.5.4.13': 'description', '2.5.4.15': 'businessCategory', '2.5.4.17': 'postalCode', '2.5.4.41': 'name',
  '2.5.4.42': 'GN', '2.5.4.43': 'initials', '2.5.4.46': 'dnQualifier', '2.5.4.97': 'organizationIdentifier',
  '0.9.2342.19200300.100.1.1': 'UID', '0.9.2342.19200300.100.1.25': 'DC', '1.2.840.113549.1.9.1': 'emailAddress',
  '1.3.6.1.4.1.311.60.2.1.1': 'jurisdictionL', '1.3.6.1.4.1.311.60.2.1.2': 'jurisdictionST', '1.3.6.1.4.1.311.60.2.1.3': 'jurisdictionC',
};
const SIGNATURES = {
  '1.2.840.113549.1.1.5': ['sha1WithRSAEncryption', 'sha1'], '1.2.840.113549.1.1.11': ['sha256WithRSAEncryption', 'sha256'],
  '1.2.840.113549.1.1.12': ['sha384WithRSAEncryption', 'sha384'], '1.2.840.113549.1.1.13': ['sha512WithRSAEncryption', 'sha512'],
  '1.2.840.10045.4.3.2': ['ecdsa-with-SHA256', 'sha256'], '1.2.840.10045.4.3.3': ['ecdsa-with-SHA384', 'sha384'], '1.2.840.10045.4.3.4': ['ecdsa-with-SHA512', 'sha512'],
  '1.3.101.112': ['ED25519', null],
};
const ACCESS = { '1.3.6.1.5.5.7.48.1': 'OCSP', '1.3.6.1.5.5.7.48.2': 'CA Issuers' };
const OTHER_NAMES = { '1.3.6.1.5.5.7.8.5': 'XmppAddr', '1.3.6.1.5.5.7.8.7': 'SRVName', '1.3.6.1.4.1.311.20.2.3': 'UPN' };

function dotted(b) {
  const parts = [];
  let v = 0;
  for (const x of b) { v = v * 128 + (x & 127); if (x < 128) { parts.push(v); v = 0; } }
  const first = Math.min(2, Math.floor(parts[0] / 40));
  return [first, parts[0] - 40 * first, ...parts.slice(1)].join('.');
}
/** Text of any of the string types, or undefined for something else. */
function text(tag, b) {
  if (tag === 0x0C) return b.toString();
  if (tag === 0x1E) return Buffer.from(b.length % 2 ? [] : b).swap16().toString('utf16le');
  return tag === 0x12 || tag === 0x13 || tag === 0x14 || tag === 0x16 || tag === 0x1A ? b.toString('latin1') : undefined;
}
/** Reads the elements inside `r` one by one. */
function* each(r) { while (r.at < r.b.length) { const { tag } = r; yield [tag, r.read(tag)]; } }
const oidOf = (r) => dotted(r.read(OID));

/** A distinguished name: a list of sets of [name, text]. */
const readName = (b) => [...each(new Reader(b))].map(([, set]) => [...each(new Reader(set))].map(([, pair]) => {
  const r = new Reader(pair), id = oidOf(r);
  return [NAMES[id] ?? id, text(r.tag, r.read(r.tag))];
}));
const escaped = (s) => s.replace(/[,+"\\<>;]|^[ #]| $/g, '\\$&').replace(/[\0-\x1F\x7F]/g, (c) => `\\${c.charCodeAt(0).toString(16).toUpperCase().padStart(2, '0')}`);
const nameText = (name) => name.map((set) => set.map(([k, v]) => `${k}=${escaped(v ?? '')}`).join(' + ')).join('\n');
function nameObject(name) {
  const o = { __proto__: null };
  for (const [k, v] of name.flat()) if (v !== undefined) o[k] = k in o ? [o[k], v].flat() : v;
  return o;
}

/** Quoted when it could be taken for something else in a list of names. */
const quoted = (s, unicode) => (/["\\,'\0-\x1F\x7F]/.test(s) || (!unicode && /[^ -~]/.test(s))
  ? `"${s.replace(/["\\]/g, '\\$&').replace(unicode ? /[,\0-\x1F\x7F]/g : /,|[^ -~]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`)}"` : s);
function address(b) {
  if (b.length === 4) return b.join('.');
  if (b.length !== 16) return `<invalid length=${b.length}>`;
  return Array.from({ length: 8 }, (_, i) => b.readUInt16BE(i * 2).toString(16).toUpperCase()).join(':');
}
/** An alternative name, as [kind, value, whether the value may have any letters]. */
function generalName(tag, b) {
  switch (tag & 0x1F) {
    case 0: {
      const r = new Reader(b), kind = OTHER_NAMES[oidOf(r)], v = kind && r.in(0xA0), tag = v?.tag, s = v && text(tag, v.read(tag));
      // SRVName is for ASCII, the others for UTF-8.
      return ['othername', s === undefined || tag !== (kind === 'SRVName' ? 0x16 : 0x0C) ? '<unsupported>' : `${kind}:${s}`, true];
    }
    case 1: return ['email', b.toString('latin1')];
    case 2: return ['DNS', b.toString('latin1')];
    case 4: return ['DirName', readName(new Reader(b).read(SEQ)).map((set) => set.map(([k, v]) => `${k}=${(v ?? '').replace(/[,+"\\<>;]/g, '\\$&')}`).join('+')).reverse().join(','), true];
    case 6: return ['URI', b.toString('latin1')];
    case 7: return ['IP Address', address(b)];
    case 8: return ['Registered ID', dotted(b)];
    default: return [(tag & 0x1F) === 3 ? 'X400Name' : 'EdiPartyName', '<unsupported>'];
  }
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
function readDate(tag, b) {
  const [, y, m, d, h, min, s] = (tag === UTC_TIME ? /^(\d\d)(\d\d)(\d\d)(\d\d)(\d\d)(\d\d)Z$/ : /^(\d{4})(\d\d)(\d\d)(\d\d)(\d\d)(\d\d)Z$/).exec(b.toString('latin1')) ?? [];
  const date = new Date(Date.UTC(tag === UTC_TIME ? +y + (y < 50 ? 2000 : 1900) : y, m - 1, d, h, min, s));
  if (!(date.getUTCMonth() === m - 1)) throw unreadable();
  return date;
}
const two = (v) => String(v).padStart(2, '0');
const dateText = (d) => `${MONTHS[d.getUTCMonth()]} ${String(d.getUTCDate()).padStart(2)} ${two(d.getUTCHours())}:${two(d.getUTCMinutes())}:${two(d.getUTCSeconds())} ${d.getUTCFullYear()} GMT`;

/** The parts of a certificate; what is inside them is read when asked for. */
function parse(input) {
  const raw = Buffer.from(input), whole = new Reader(raw), r = whole.in(SEQ);
  const start = r.at, t = r.in(SEQ), signed = r.b.subarray(start, r.at), c = { raw: raw.subarray(0, whole.at), signed, extensions: new Map() };
  if (t.tag === 0xA0) t.skip();
  c.serial = t.int();
  c.issuer = t.skip().read(SEQ);
  const dates = t.in(SEQ);
  c.dates = [[dates.tag, dates.read(dates.tag)], [dates.tag, dates.read(dates.tag)]];
  c.subject = t.read(SEQ);
  const at = t.at;
  c.key = t.skip().b.subarray(at, t.at);
  while (t.at < t.b.length && t.tag !== 0xA3) t.skip();
  if (t.tag === 0xA3) {
    for (const [, b] of each(t.in(0xA3).in(SEQ))) {
      const e = new Reader(b), id = oidOf(e);
      if (e.tag === BOOL) e.skip();
      c.extensions.set(id, e.read(OCTETS));
    }
  }
  c.algorithm = oidOf(r.in(SEQ));
  c.signature = r.bits();
  return c;
}
function fromInput(v) {
  if (typeof v !== 'string' && !ArrayBuffer.isView(v) && !(v instanceof ArrayBuffer)) throw invalidArgType('buffer', ['string', 'Buffer', 'TypedArray', 'DataView'], v);
  const b = typeof v === 'string' ? Buffer.from(v) : Buffer.from(v.buffer ?? v, v.byteOffset, v.byteLength);
  const pem = /-----BEGIN (?:TRUSTED |X509 )?CERTIFICATE-----([^-]*)-----END/.exec(b[0] === SEQ ? '' : b.toString('latin1'));
  try { return parse(pem ? Buffer.from(pem[1], 'base64') : b); } catch { throw codedError(Error, 'ERR_OSSL_PEM_NO_START_LINE', 'error:0480006C:PEM routines::no start line'); }
}

const ALT_NAMES = '2.5.29.17', KEY_USAGE = '2.5.29.15', BASIC = '2.5.29.19', EXTENDED = '2.5.29.37', OWN_KEY = '2.5.29.14', ISSUER_KEY = '2.5.29.35', INFO = '1.3.6.1.5.5.7.1.1';

/** Whether `host` (in lower case) is meant by `pattern`, which may have a `*` in its first label. */
function matches(host, pattern, { wildcards = true, partialWildcards = true } = {}) {
  const [first, ...rest] = pattern.toLowerCase().split('.'), [label, ...domain] = host.split('.');
  if (!label || domain.includes('') || domain.join('.') !== rest.join('.') || /[^!-~]/.test(pattern)) return false;
  if (!first.includes('*')) return first === label;
  const [start, end, more] = first.split('*');
  if (!wildcards || more !== undefined || rest.length < 2 || first.includes('xn--') || (!partialWildcards && first !== '*')) return false;
  return label.length > start.length + end.length && label.startsWith(start) && label.endsWith(end);
}
const HOST_FLAGS = ['wildcards', 'partialWildcards', 'multiLabelWildcards', 'singleLabelSubdomains'];
function subjectOption(options) {
  if (options === undefined) return 'default';
  checkObject(options, 'options');
  if (options.subject === undefined) return 'default';
  checkString(options.subject, 'options.subject');
  checkOneOf(options.subject, 'options.subject', ['default', 'always', 'never']);
  return options.subject;
}
const withoutNul = (v, name) => { checkString(v, name); if (v.includes('\0')) throw invalidArgValue(name, v); };

class X509Certificate {
  #c;
  #key;
  constructor(input) { this.#c = fromInput(input); }
  #names() {
    const b = this.#c.extensions.get(ALT_NAMES);
    if (!b) return [];
    try {
      const list = [...each(new Reader(b).in(SEQ))].map(([tag, v]) => generalName(tag, v));
      if (list.length) return list;
    } catch { /* below */ }
    throw unreadable();
  }
  #access() {
    const b = this.#c.extensions.get(INFO);
    return b && [...each(new Reader(b).in(SEQ))].map(([, v]) => {
      const r = new Reader(v), id = oidOf(r), { tag } = r, [kind, value, unicode] = generalName(tag, r.read(tag));
      return [`${ACCESS[id] ?? id} - ${kind}`, value, unicode];
    });
  }
  #print(hash) { return require('crypto').createHash(hash).update(this.#c.raw).digest('hex').toUpperCase().match(/../g).join(':'); }
  /** Whether the key may be used for bit `n` of the KeyUsage extension. */
  #allows(n) {
    const b = this.#c.extensions.get(KEY_USAGE);
    return !b || !!(new Reader(b).bits()[0] & (0x80 >> n));
  }
  get subject() { return nameText(readName(this.#c.subject)) || undefined; }
  get issuer() { return nameText(readName(this.#c.issuer)) || undefined; }
  get subjectAltName() { return this.#names().map(([kind, v, unicode]) => `${kind}:${quoted(v, unicode)}`).join(', ') || undefined; }
  get infoAccess() { return this.#access()?.map(([kind, v, unicode]) => `${kind}:${quoted(v, unicode)}`).join('\n'); }
  get validFromDate() { return readDate(...this.#c.dates[0]); }
  get validToDate() { return readDate(...this.#c.dates[1]); }
  get validFrom() { return dateText(this.validFromDate); }
  get validTo() { return dateText(this.validToDate); }
  get fingerprint() { return this.#print('sha1'); }
  get fingerprint256() { return this.#print('sha256'); }
  get fingerprint512() { return this.#print('sha512'); }
  get serialNumber() { return this.#c.serial.toString('hex').toUpperCase(); }
  get signatureAlgorithm() { return SIGNATURES[this.#c.algorithm]?.[0]; }
  get signatureAlgorithmOid() { return this.#c.algorithm; }
  get raw() { return Buffer.from(this.#c.raw); }
  get publicKey() { return this.#key ??= keys.createPublicKey({ key: this.#c.key, format: 'der', type: 'spki' }); }
  /** The purposes of the ExtendedKeyUsage extension. */
  get keyUsage() {
    const b = this.#c.extensions.get(EXTENDED);
    return b && [...each(new Reader(b).in(SEQ))].map(([, v]) => dotted(v));
  }
  get ca() {
    const b = this.#c.extensions.get(BASIC), r = b && new Reader(b).in(SEQ);
    return r?.tag === BOOL && r.read(BOOL)[0] !== 0 && this.#allows(5);
  }
  checkHost(name, options) {
    withoutNul(name, 'name');
    const subject = subjectOption(options);
    for (const k of HOST_FLAGS) if (options?.[k] !== undefined) checkBoolean(options[k], `options.${k}`);
    const find = (list) => list.find((v) => v !== undefined && matches(name.toLowerCase(), v, options));
    const names = this.#names().filter(([kind]) => kind === 'DNS').map(([, v]) => v);
    return find(names) ?? (subject === 'always' || (subject === 'default' && !names.length) ? find(this.#subject('CN')) : undefined);
  }
  checkEmail(email, options) {
    withoutNul(email, 'email');
    const subject = subjectOption(options);
    // The case of a host does not matter, that of a user does.
    const same = (v) => { const [a, b] = [v, email].map((s) => s?.replace(/@.*$/, (h) => h.toLowerCase())); return a === b; };
    const names = this.#names().filter(([kind]) => kind === 'email').map(([, v]) => v);
    return names.find(same) ?? (subject === 'always' || (subject === 'default' && !names.length) ? this.#subject('emailAddress').find(same) : undefined);
  }
  checkIP(ip) {
    checkString(ip, 'ip');
    if (!isIP(ip) || ip.includes('%')) throw invalidArgValue('ip', ip);
    return this.#names().some(([kind, v]) => kind === 'IP Address' && canonical(v) === canonical(ip)) ? ip : undefined;
  }
  #subject(key) { return readName(this.#c.subject).flat().filter(([k]) => k === key).map(([, v]) => v); }
  /** Whether `other` looks like the issuer of this one. Only `verify` tells whether it is. */
  checkIssued(other) {
    if (!(other instanceof X509Certificate)) throw invalidArgType('otherCert', 'X509Certificate', other);
    if (!this.#c.issuer.equals(other.#c.subject) || !other.#allows(5)) return false;
    const wanted = this.#c.extensions.get(ISSUER_KEY), own = other.#c.extensions.get(OWN_KEY), r = wanted && new Reader(wanted).in(SEQ);
    return !own || r?.tag !== 0x80 || r.read(0x80).equals(new Reader(own).read(OCTETS));
  }
  checkPrivateKey(key) {
    if (!(key instanceof keys.KeyObject)) throw invalidArgType('pkey', 'KeyObject', key);
    if (key.type !== 'private') throw invalidArgValue('pkey', key);
    return keys.createPublicKey(key).equals(this.publicKey);
  }
  verify(key) {
    if (!(key instanceof keys.KeyObject)) throw invalidArgType('pkey', 'KeyObject', key);
    if (key.type !== 'public') throw invalidArgValue('pkey', key);
    const [name, hash] = SIGNATURES[this.#c.algorithm] ?? [], kind = key.asymmetricKeyType;
    if (!name || !(kind === 'rsa' ? name.endsWith('RSAEncryption') : kind === 'ec' ? name.startsWith('ecdsa') : kind === 'ed25519' && hash === null)) return false;
    return require('crypto').verify(hash, this.#c.signed, key, this.#c.signature);
  }
  /** What `tlsSocket.getPeerCertificate()` gives. */
  toLegacyObject() {
    const c = this.#c, o = { __proto__: null, subject: nameObject(readName(c.subject)), issuer: nameObject(readName(c.issuer)) };
    // One that cannot be read must not look as if there were none.
    if (c.extensions.has(ALT_NAMES)) try { o.subjectaltname = this.subjectAltName; } catch { o.subjectaltname = 'DNS:'; }
    const access = this.#access();
    if (access) {
      o.infoAccess = { __proto__: null };
      for (const [kind, v] of access) (o.infoAccess[kind] ??= []).push(v);
    }
    o.ca = this.ca;
    let key;
    try { key = this.publicKey; } catch { /* of a kind that is not supported */ }
    if (key?.asymmetricKeyType === 'rsa') {
      const { n, e } = key.export({ format: 'jwk' }), hex = (s) => Buffer.from(s, 'base64url').toString('hex');
      Object.assign(o, { modulus: hex(n).toUpperCase(), bits: key.asymmetricKeyDetails.modulusLength, exponent: `0x${hex(e).replace(/^0/, '')}`, pubkey: Buffer.from(c.key) });
    } else if (key?.asymmetricKeyType === 'ec') {
      const { crv } = key.export({ format: 'jwk' });
      Object.assign(o, { bits: +crv.slice(2), pubkey: Buffer.from(keys.material(key).pub), asn1Curve: key.asymmetricKeyDetails.namedCurve, nistCurve: crv });
    }
    Object.assign(o, { valid_from: this.validFrom, valid_to: this.validTo, fingerprint: this.fingerprint, fingerprint256: this.fingerprint256, fingerprint512: this.fingerprint512 });
    if (this.keyUsage) o.ext_key_usage = this.keyUsage;
    return Object.assign(o, { serialNumber: this.serialNumber, raw: this.raw });
  }
  toString() { return toPem(this.#c.raw); }
  toJSON() { return this.toString(); }
  [Symbol.for('nodejs.util.inspect.custom')](depth, options, inspect) {
    if (depth < 0) return this;
    const fields = ['subject', 'subjectAltName', 'infoAccess', 'validFrom', 'validTo', 'validFromDate', 'validToDate', 'fingerprint', 'fingerprint256', 'fingerprint512', 'keyUsage', 'serialNumber', 'signatureAlgorithm', 'signatureAlgorithmOid'];
    return `X509Certificate ${inspect(Object.fromEntries(fields.map((k) => [k, this[k]])), { ...options, depth: options.depth === null ? null : options.depth - 1 })}`;
  }
}
const toPem = (der) => `-----BEGIN CERTIFICATE-----\n${Buffer.from(der).toString('base64').replace(/.{1,64}/g, '$&\n')}-----END CERTIFICATE-----\n`;

// ---------------------------------------------------------------- the name of a server

/** One way of writing for each address. */
const canonical = (ip) => (isIP(ip) === 6 ? new URL(`http://[${ip}]`).hostname.slice(1, -1) : isIP(ip) ? ip : undefined);
/** The names of `subjectaltname`, whose values are JSON strings where they need quotes. */
function splitNames(s) {
  const out = [];
  while (s) {
    const [all, kind, value] = /^([^":,]*:)?("(?:[^"\\]|\\.)*"|[^",]*)(?:, |$)/s.exec(s) ?? [];
    try { out.push((kind ?? '') + (value[0] === '"' ? JSON.parse(value) : value)); } catch { throw codedError(SyntaxError, 'ERR_TLS_CERT_ALTNAME_FORMAT', 'Invalid subject alternative name string'); }

    s = s.slice(all.length);
  }
  return out;
}
/** An error if the certificate (as `getPeerCertificate` gives it) is not for this host. */
function checkServerIdentity(host, cert) {
  const { subject, subjectaltname: names } = cert;
  host = `${host}`.replace(/\.$/, '');
  const of = (kind) => (names ? splitNames(names) : []).filter((s) => s.startsWith(kind)).map((s) => s.slice(kind.length));
  const dns = of('DNS:'), ok = (pattern) => matches(host.toLowerCase(), pattern.replace(/\.$/, ''));
  const ip = canonical(host.replace(/^\[(.*)\]$/, '$1'));
  let valid = false, reason;
  if (ip) {
    const ips = of('IP Address:').map(canonical);
    valid = ips.includes(ip);
    reason = `IP: ${host} is not in the cert's list: ${ips.join(', ')}`;
  } else if (dns.length) {
    valid = dns.some(ok);
    reason = `Host: ${host}. is not in the cert's altnames: ${names}`;
  } else if (subject?.CN) {
    valid = [subject.CN].flat().some(ok);
    reason = `Host: ${host}. is not cert's CN: ${subject.CN}`;
  } else reason = 'Cert does not contain a DNS name';
  return valid ? undefined : Object.assign(codedError(Error, 'ERR_TLS_CERT_ALTNAME_INVALID', `Hostname/IP does not match certificate's altnames: ${reason}`), { reason, host, cert });
}
module.exports = { X509Certificate, checkServerIdentity, toPem };
