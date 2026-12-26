'use strict';
// TLS sockets: `net` sockets whose native side encrypts, with rustls.
const { Buffer } = require('buffer');
const process = require('process');
const n = native('net');
const net = require('net');
const { codedError, invalidArgType, checkFunction, checkNumber, checkObject, checkString } = require('internal/errors');
const { X509Certificate, checkServerIdentity, toPem } = require('internal/x509');
const { nextTick } = native('timers');
const unsupported = (what) => codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', `${what} not supported`);
function inherit(C, Base) {
  Object.setPrototypeOf(C.prototype, Base.prototype);
  Object.setPrototypeOf(C, Base);
}

// ---------------------------------------------------------------- settings

const isBytes = (v) => ArrayBuffer.isView(v) || v instanceof ArrayBuffer;
const VERSIONS = ['TLSv1', 'TLSv1.1', 'TLSv1.2', 'TLSv1.3'];
const METHODS = { TLSv1_2_method: 'TLSv1.2', TLSv1_2_client_method: 'TLSv1.2', TLSv1_2_server_method: 'TLSv1.2', TLS_method: undefined, TLS_client_method: undefined, TLS_server_method: undefined, SSLv23_method: undefined, SSLv23_client_method: undefined, SSLv23_server_method: undefined };
// `--tls-min-v1.3` and `--tls-max-v1.2`; the loosest one counts.
const flagged = (kind, from) => from.map((v) => `TLSv${v}`).find((v) => process.execArgv.includes(`--tls-${kind}-${v.slice(3)}`));
const DEFAULT_MIN_VERSION = flagged('min', ['1.0', '1.1', '1.2', '1.3'])?.replace('v1.0', 'v1') ?? 'TLSv1.2', DEFAULT_MAX_VERSION = flagged('max', ['1.3', '1.2']) ?? 'TLSv1.3';
if (DEFAULT_MIN_VERSION > DEFAULT_MAX_VERSION) throw new Error('either --tls-min-v1.3 or --tls-max-v1.2 can be used, not both');
/** The only version of TLS to use, if not both. */
function onlyVersion({ minVersion, maxVersion, secureProtocol }) {
  if (secureProtocol) {
    checkString(secureProtocol, 'options.secureProtocol');
    if (minVersion != null || maxVersion != null) throw codedError(TypeError, 'ERR_TLS_PROTOCOL_VERSION_CONFLICT', `TLS protocol version ${JSON.stringify(minVersion ?? maxVersion)} conflicts with secureProtocol ${JSON.stringify(secureProtocol)}`);
    if (!Object.hasOwn(METHODS, secureProtocol)) throw codedError(TypeError, 'ERR_TLS_INVALID_PROTOCOL_METHOD', `Unknown method: ${secureProtocol}`);
    return METHODS[secureProtocol];
  }
  for (const [v, which] of [[minVersion, 'minimum'], [maxVersion, 'maximum']]) if (v != null && !VERSIONS.includes(v)) throw codedError(TypeError, 'ERR_TLS_INVALID_PROTOCOL_VERSION', `${JSON.stringify(v)} is not a valid ${which} TLS protocol version`);
  if (maxVersion != null && VERSIONS.indexOf(maxVersion) < 2) throw unsupported(`${maxVersion} is`);
  minVersion ??= DEFAULT_MIN_VERSION;
  maxVersion ??= DEFAULT_MAX_VERSION;
  return minVersion === 'TLSv1.3' ? 'TLSv1.3' : maxVersion === 'TLSv1.2' ? 'TLSv1.2' : undefined;
}
function checkPem(v, name) {
  for (const p of Array.isArray(v) ? v : [v]) if (p && typeof p !== 'string' && !isBytes(p)) throw invalidArgType(name, ['string', 'Buffer', 'TypedArray', 'DataView'], p);
  return v || undefined;
}
class SecureContext { constructor(o) { this.context = o; } }
function createSecureContext(options = {}) {
  const { ca, cert, passphrase, pfx } = options;
  let { key } = options;
  if (pfx) throw unsupported('PKCS#12 files are');
  for (const k of ['ciphers', 'passphrase', 'ecdhCurve']) if (options[k] !== undefined && options[k] !== null) checkString(options[k], `options.${k}`);
  if (Array.isArray(key)) key = key[0];
  const secret = key?.passphrase ?? passphrase;
  key = checkPem(key?.pem ?? key, 'options.key');
  if (key && secret != null) key = require('crypto').createPrivateKey({ key, passphrase: secret }).export({ type: 'pkcs8', format: 'pem' });
  return new SecureContext({ ca: checkPem(ca, 'options.ca'), cert: checkPem(cert, 'options.cert'), key, only: onlyVersion(options) });
}
/** Protocols as bytes: each after its length, as in TLS itself. */
function convertALPNProtocols(protocols, out) {
  if (Array.isArray(protocols)) {
    out.ALPNProtocols = Buffer.concat(protocols.map((p, i) => {
      const b = Buffer.from(p);
      if (!b.length) throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', `The argument 'protocols[${i}]' is invalid. Received ''`);
      if (b.length > 255) throw codedError(RangeError, 'ERR_OUT_OF_RANGE', `The byte length of the protocol at index ${i} exceeds the maximum length. It must be <= 255. Received ${b.length}`);
      return Buffer.concat([Buffer.from([b.length]), b]);
    }));
  } else if (isBytes(protocols)) {
    const b = Buffer.from(protocols.buffer ? Buffer.from(protocols.buffer, protocols.byteOffset, protocols.byteLength) : protocols);
    for (let i = 0; i < b.length; i += 1 + b[i]) if (!b[i] || i + b[i] >= b.length) throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', "The argument 'protocols' is invalid. Must be a list of names, each after its length");
    out.ALPNProtocols = b;
  }
}
function alpnList(protocols) {
  const o = {}, list = [];
  convertALPNProtocols(protocols, o);
  for (let b = o.ALPNProtocols; b?.length; b = b.subarray(1 + b[0])) list.push(b.subarray(1, 1 + b[0]));
  return list;
}
/** Settings for the native side. With the name of the server for a client. */
function configure(o, name) {
  const { context } = o.secureContext ?? createSecureContext(o);
  return n.tlsConfig({ ...context, ALPNProtocols: alpnList(o.ALPNProtocols), requestCert: !!o.requestCert }, name);
}
let warned = false;
function checksPeers(o) {
  if (o.rejectUnauthorized !== undefined || process.env.NODE_TLS_REJECT_UNAUTHORIZED !== '0') return o.rejectUnauthorized !== false;
  if (!warned) process.emitWarning("Setting the NODE_TLS_REJECT_UNAUTHORIZED environment variable to '0' makes TLS connections and HTTPS requests insecure by disabling certificate verification.");
  warned = true;
  return false;
}

const PROBLEMS = {
  CERT_HAS_EXPIRED: 'certificate has expired', CERT_NOT_YET_VALID: 'certificate is not yet valid', INVALID_PURPOSE: 'unsuitable certificate purpose',
  UNABLE_TO_GET_ISSUER_CERT: 'unable to get issuer certificate', DEPTH_ZERO_SELF_SIGNED_CERT: 'self-signed certificate', SELF_SIGNED_CERT_IN_CHAIN: 'self-signed certificate in certificate chain',
  UNABLE_TO_VERIFY_LEAF_SIGNATURE: 'unable to verify the first certificate', UNABLE_TO_GET_ISSUER_CERT_LOCALLY: 'unable to get local issuer certificate',
};
/** What rustls found wrong, in the words of OpenSSL. */
function describeProblem(problem, chain) {
  let code = problem?.code;
  if (!problem) {
    // The native side does not look at the dates of a certificate that is trusted itself.
    const now = Date.now();
    if (!chain.length || (now >= chain[0].validFromDate && now <= chain[0].validToDate)) return undefined;
    code = now < chain[0].validFromDate ? 'CERT_NOT_YET_VALID' : 'CERT_HAS_EXPIRED';
  } else if (!chain.length) code = 'UNABLE_TO_GET_ISSUER_CERT';
  else if (code === 'UNABLE_TO_VERIFY_LEAF_SIGNATURE' || code === 'CERT_REJECTED') {
    if (chain[0].subject === chain[0].issuer) code = 'DEPTH_ZERO_SELF_SIGNED_CERT';
    else if (code === 'CERT_REJECTED') return problem;
    else if (chain.length > 1) code = chain.at(-1).subject === chain.at(-1).issuer ? 'SELF_SIGNED_CERT_IN_CHAIN' : 'UNABLE_TO_GET_ISSUER_CERT_LOCALLY';
  }
  return codedError(Error, code, PROBLEMS[code]);
}

// ---------------------------------------------------------------- sockets

/** A plain socket that carries what goes through another stream, for the native side to work with. */
function carrier(stream) {
  const [inner, outer] = net._pair({ allowHalfOpen: true });
  stream.pipe(inner).pipe(stream);
  stream.on('close', () => inner.end());
  inner.on('error', () => stream.destroy());
  outer.on('close', () => { if (!stream.writableEnded) stream.end(); });
  return outer;
}
/** Wraps a stream, usually a `net` socket, connected or connecting. A socket's connection belongs to this one from then on. */
function TLSSocket(stream, options = {}) {
  if (!(this instanceof TLSSocket)) return new TLSSocket(stream, options);
  options ??= {};
  if (stream && typeof stream.pipe !== 'function') throw invalidArgType('socket', 'stream.Duplex', stream);
  net.Socket.call(this, { allowHalfOpen: stream ? stream.allowHalfOpen : options.allowHalfOpen, highWaterMark: options.highWaterMark, onread: options.onread, signal: options.signal });
  this.encrypted = true;
  this.authorized = false;
  this.authorizationError = null;
  this.alpnProtocol = null;
  this.servername = null;
  this._tls = options;
  this._secureEstablished = false;
  this._info = null;
  // Not `_server`: the plain socket is the one that server counts.
  if (options.isServer) this.server = options.server ?? null;
  if (!stream) return;
  this._parent = stream;
  stream.on('error', (e) => this.destroy(e));
  // What a socket has read already must not be lost.
  const socket = stream instanceof net.Socket && !stream.encrypted && stream.readableLength === 0 ? stream : carrier(stream);
  const take = () => {
    if (this.destroyed || socket.destroyed) return;
    net._attach(this, socket._handle);
    net._attach(socket, null);
    this._link = socket._link;
    this._link.to = this;
    // Something may still ask to hold or free the process through the plain socket.
    socket.ref = () => { this.ref(); return socket; };
    socket.unref = () => { this.unref(); return socket; };
    this._refed = socket._refed;
    this._alive = socket._alive;
    this._connected(socket._ends);
  };
  if (socket === stream) socket.on('close', () => { if (!this.destroyed) this.destroy(); });
  this.connecting = true;
  if (socket.destroyed) nextTick(() => this.destroy());
  else if (socket.connecting || !socket._handle) socket.once('connect', take);
  else nextTick(take);
}
inherit(TLSSocket, net.Socket);
Object.assign(TLSSocket.prototype, {
  _connected(ends) {
    this._ends = ends ?? null;
    const o = this._tls;
    try { n.startTls(this._handle, o.isServer ? o._config ?? configure(o) : configure(o, o.servername || this._peerName())); } catch (e) { this.destroy(e); return; }
    this.connecting = false;
    this._ready();
  },
  /** Nothing is sent before it is clear who is on the other side. */
  _awaited() { return this._secureEstablished ? null : 'secure'; },
  _peerName() { const o = this._tls; return o.servername || o.host || this._parent?._host || this._host || 'localhost'; },
  _event(kind, v) {
    if (kind === 'error' && !this._secureEstablished && !this._tls.isServer) Object.assign(v, { path: this._tls.path, host: this._tls.host, port: this._tls.port, localAddress: this._tls.localAddress });
    if (kind !== 'secure') return net.Socket.prototype._event.call(this, kind, v);
    if (this.destroyed) return undefined;
    this.alpnProtocol = v.alpn;
    this._info = v;
    const o = this._tls;
    this._chain = v.certificates.map((raw) => new X509Certificate(raw));
    let problem = describeProblem(v.problem, this._chain);
    if (o.isServer) this.servername = v.servername ?? false;
    else {
      this.servername = o.servername || null;
      problem ??= (o.checkServerIdentity ?? checkServerIdentity)(this._peerName(), this.getPeerCertificate(true));
    }
    if (problem) {
      this.authorizationError = problem.code || problem.message;
      if (checksPeers(o)) { this.destroy(o.isServer ? codedError(Error, 'ECONNRESET', 'socket hang up') : problem); return undefined; }
    } else this.authorized = !o.isServer || !!o.requestCert;
    this._secureEstablished = true;
    if (!o.isServer) n.proceed(this._handle);
    this.emit('secure');
    if (!o.isServer) this.emit('secureConnect');
    return undefined;
  },
  _destroy(e, cb) {
    net.Socket.prototype._destroy.call(this, e, cb);
    if (this._parent instanceof net.Socket) this._parent.destroy();
  },
  getProtocol() { return this._info?.protocol ?? null; },
  getCipher() { return this._info ? { name: this._info.cipher, standardName: this._info.cipher, version: this._info.protocol } : {}; },
  /** With `detailed`, each certificate has its issuer's in `issuerCertificate`, as far as they were sent. */
  getPeerCertificate(detailed = false) {
    if (!this._chain?.length) return {};
    if (!detailed) return this._chain[0].toLegacyObject();
    const list = this._chain.map((c) => c.toLegacyObject()), last = this._chain.at(-1);
    list.forEach((c, i) => { if (list[i + 1]) c.issuerCertificate = list[i + 1]; else if (last.subject === last.issuer) c.issuerCertificate = c; });
    return list[0];
  },
  getPeerX509Certificate() { return this._chain?.[0]; },
  getX509Certificate() {
    const cert = (this._tls.secureContext?.context ?? this._tls).cert ?? this.server?._contextOptions?.cert;
    return cert ? new X509Certificate(Array.isArray(cert) ? cert[0] : cert) : undefined;
  },
  getCertificate() { return this.getX509Certificate()?.toLegacyObject() ?? {}; },
  getSession() { return undefined; },
  getTLSTicket() { return undefined; },
  getEphemeralKeyInfo() { return {}; },
  getFinished() { return undefined; },
  getPeerFinished() { return undefined; },
  isSessionReused() { return false; },
  setServername(name) {
    checkString(name, 'name');
    if (this._tls.isServer) throw codedError(Error, 'ERR_TLS_SNI_FROM_SERVER', 'Cannot issue SNI from a TLS server-side socket');
    this._tls.servername = name;
  },
  setSession() {},
  setMaxSendFragment() { return false; },
  disableRenegotiation() {},
  exportKeyingMaterial() { throw unsupported('Exporting keying material is'); },
});

function connect(...args) {
  let [options, cb] = net._normalizeArgs(args);
  // `(port, host, options, cb)`
  options = { ...options, ...args.find((a, i) => i > 0 && a !== null && typeof a === 'object') };
  if (options.checkServerIdentity !== undefined) checkFunction(options.checkServerIdentity, 'options.checkServerIdentity');
  options.host ||= options.socket?._host;
  if (options.servername === undefined && options.host && !net.isIP(options.host)) options.servername = options.host;
  options.secureContext ??= createSecureContext(options);
  const s = new TLSSocket(options.socket, options);
  if (cb) s.once('secureConnect', cb);
  if (!options.socket) {
    if (options.timeout) s.setTimeout(options.timeout);
    s.connect(options);
  }
  return s;
}

// ---------------------------------------------------------------- servers

function Server(options, listener) {
  if (!(this instanceof Server)) return new Server(options, listener);
  if (typeof options === 'function') { listener = options; options = {}; }
  if (options !== undefined && options !== null) checkObject(options, 'options');
  options = { ...options };
  const { handshakeTimeout = 120000 } = options;
  checkNumber(handshakeTimeout, 'options.handshakeTimeout');
  if (options.SNICallback) { checkFunction(options.SNICallback, 'options.SNICallback'); throw unsupported('SNICallback is'); }
  net.Server.call(this, options);
  this._contextOptions = options;
  convertALPNProtocols(options.ALPNProtocols, this);
  this.setSecureContext(options);
  if (listener) this.on('secureConnection', listener);
  this.on('connection', (raw) => {
    const s = new TLSSocket(raw, { ...options, isServer: true, _config: this._config, server: this });
    const wait = setTimeout(() => s.destroy(codedError(Error, 'ERR_TLS_HANDSHAKE_TIMEOUT', 'TLS handshake timeout')), handshakeTimeout).unref();
    const fail = (e) => { clearTimeout(wait); this.emit('tlsClientError', e, s); };
    if (this.pauseOnConnect) s.pause();
    s.on('error', fail);
    s.once('close', () => clearTimeout(wait));
    s.once('secure', () => { clearTimeout(wait); s.off('error', fail); this.emit('secureConnection', s); });
  });
}
inherit(Server, net.Server);
Object.assign(Server.prototype, {
  setSecureContext(o) {
    checkObject(o, 'options');
    const secureContext = o.secureContext ?? createSecureContext(o), { cert, key } = secureContext.context;
    // Without a certificate, no handshake will succeed.
    this._config = cert && key ? configure({ ALPNProtocols: this._contextOptions.ALPNProtocols, requestCert: this._contextOptions.requestCert, secureContext }) : undefined;
  },
  addContext() { throw unsupported('More than one certificate is'); },
  getTicketKeys() { return this._ticketKeys ??= require('crypto').randomBytes(48); },
  setTicketKeys(keys) {
    if (!isBytes(keys)) throw invalidArgType('buffer', ['Buffer', 'TypedArray', 'DataView'], keys);
    if (keys.byteLength !== 48) throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', 'Session ticket keys must be a 48-byte buffer');
    this._ticketKeys = Buffer.from(keys);
  },
});

// ---------------------------------------------------------------- trusted authorities

const PEM = /-----BEGIN CERTIFICATE-----[^-]*-----END CERTIFICATE-----\n?/g;
const authorities = {
  bundled: () => n.rootCertificates().map(toPem),
  extra() { const file = process.env.NODE_EXTRA_CA_CERTS; return file ? require('fs').readFileSync(file, 'latin1').match(PEM) ?? [] : []; },
  system: () => n.systemCertificates().map(toPem),
  default() {
    const { execArgv, env } = process, all = [getCACertificates('bundled'), getCACertificates('extra')];
    if (execArgv.includes('--use-system-ca') || (env.NODE_USE_SYSTEM_CA === '1' && !execArgv.includes('--no-use-system-ca'))) all.splice(1, 0, getCACertificates('system'));
    return all.flat();
  },
};
const read = {};
function getCACertificates(type = 'default') {
  checkString(type, 'type');
  if (!Object.hasOwn(authorities, type)) throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', `The argument 'type' is invalid. Received '${type}'`);
  return read[type] ??= Object.freeze(authorities[type]());
}
function setDefaultCACertificates(certs) {
  if (!Array.isArray(certs)) throw invalidArgType('certs', 'Array', certs);
  certs = certs.map((c, i) => {
    if (typeof c !== 'string' && !ArrayBuffer.isView(c)) throw invalidArgType(`certs[${i}]`, ['string', 'ArrayBufferView'], c);
    return typeof c === 'string' ? c : Buffer.from(c.buffer, c.byteOffset, c.byteLength).toString('latin1');
  });
  const all = [...new Set(certs.flatMap((c) => c.match(PEM) ?? []))];
  if (certs.length && !all.length) throw codedError(Error, 'ERR_CRYPTO_OPERATION_FAILED', 'No valid certificates found in the provided array');
  for (const c of all) try { new X509Certificate(c); } catch { throw codedError(Error, 'ERR_OSSL_PEM_ASN1_LIB', 'error:0488000D:PEM routines::ASN1 lib'); }
  n.setDefaultCertificates(all.join('\n'));
  read.default = Object.freeze(all);
}

module.exports = {
  connect, TLSSocket, Server, createServer: (options, listener) => new Server(options, listener), createSecureContext, SecureContext, convertALPNProtocols, getCACertificates, setDefaultCACertificates,
  getCiphers: () => ['tls_aes_256_gcm_sha384', 'tls_aes_128_gcm_sha256', 'tls_chacha20_poly1305_sha256', 'ecdhe-ecdsa-aes256-gcm-sha384', 'ecdhe-ecdsa-aes128-gcm-sha256', 'ecdhe-ecdsa-chacha20-poly1305', 'ecdhe-rsa-aes256-gcm-sha384', 'ecdhe-rsa-aes128-gcm-sha256', 'ecdhe-rsa-chacha20-poly1305'],
  checkServerIdentity, get rootCertificates() { return getCACertificates('bundled'); },
  DEFAULT_ECDH_CURVE: 'auto', DEFAULT_MAX_VERSION, DEFAULT_MIN_VERSION, DEFAULT_CIPHERS: 'TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:TLS_AES_128_GCM_SHA256',
};
