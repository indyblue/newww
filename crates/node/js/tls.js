'use strict';
// TLS sockets: `net` sockets whose native side encrypts, with rustls.
const n = native('net');
const net = require('net');
const { codedError, invalidArgType } = require('internal/errors');
const { nextTick } = native('timers');
function inherit(C, Base) {
  Object.setPrototypeOf(C.prototype, Base.prototype);
  Object.setPrototypeOf(C, Base);
}
class SecureContext { constructor(o) { this.context = o; } }
function createSecureContext(options = {}) {
  if (options.pfx) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'PKCS#12 files are not supported; use PEM cert and key');
  if (options.passphrase) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Encrypted keys are not supported');
  return new SecureContext({ ca: options.ca, cert: options.cert, key: options.key });
}

/** Wraps a `net` socket, connected or connecting. Its connection belongs to this one from then on. */
function TLSSocket(socket, options = {}) {
  if (!(this instanceof TLSSocket)) return new TLSSocket(socket, options);
  if (socket && !(socket instanceof net.Socket)) throw invalidArgType('socket', 'net.Socket', socket);
  net.Socket.call(this, { allowHalfOpen: options.allowHalfOpen ?? socket?.allowHalfOpen });
  this.encrypted = true;
  this.authorized = false;
  this.authorizationError = null;
  this.alpnProtocol = null;
  this.servername = null;
  this._tls = options;
  this._secured = false;
  if (!socket) return;
  this._parent = socket;
  const take = () => {
    if (this.destroyed) return;
    this._handle = socket._handle;
    socket._handle = null;
    this._link = socket._link;
    this._link.to = this;
    // Something may still ask to hold or free the process through the plain socket.
    socket.ref = () => { this.ref(); return socket; };
    socket.unref = () => { this.unref(); return socket; };
    this._refed = socket._refed;
    this._alive = socket._alive;
    this._connected(socket._ends);
  };
  const pass = (e) => this.destroy(e);
  socket.on('error', pass);
  socket.on('close', () => { if (!this.destroyed) this.destroy(); });
  if (socket.connecting) { this.connecting = true; socket.once('connect', take); } else { this.connecting = true; nextTick(take); }
  if (options.isServer) { this.server = this._server = null; }
}
inherit(TLSSocket, net.Socket);
Object.assign(TLSSocket.prototype, {
  _connected(ends) {
    this._ends = ends ?? null;
    const o = this._tls;
    try {
      n.startTls(this._handle, o.isServer ? o._config : {
        ca: o.ca ?? o.secureContext?.context.ca, cert: o.cert ?? o.secureContext?.context.cert, key: o.key ?? o.secureContext?.context.key,
        ALPNProtocols: o.ALPNProtocols, insecure: o.rejectUnauthorized === false || process.env.NODE_TLS_REJECT_UNAUTHORIZED === '0',
        servername: o.servername || o.host || this._host || 'localhost',
      });
    } catch (e) { this.destroy(e); return; }
    this.connecting = false;
    this._ready();
  },
  _event(kind, v) {
    if (kind !== 'secure') return net.Socket.prototype._event.call(this, kind, v);
    if (this.destroyed) return undefined;
    this._secured = true;
    this.alpnProtocol = v.alpn;
    this._info = v;
    if (this._tls.isServer) this.servername = v.servername ?? false;
    else {
      // rustls refuses bad certificates by itself; without checking nothing is known.
      this.authorized = this._tls.rejectUnauthorized !== false && process.env.NODE_TLS_REJECT_UNAUTHORIZED !== '0';
      this.servername = this._tls.servername ?? null;
    }
    this.emit('secure');
    if (!this._tls.isServer) this.emit('secureConnect');
    return undefined;
  },
  _destroy(e, cb) {
    net.Socket.prototype._destroy.call(this, e, cb);
    this._parent?.destroy();
  },
  getProtocol() { return this._info?.protocol ?? null; },
  getCipher() { return this._info ? { name: this._info.cipher, standardName: this._info.cipher, version: this._info.protocol } : {}; },
  /** The certificate itself and its fingerprints; its fields are not decoded. */
  getPeerCertificate() {
    const raw = this._info?.certificate && Buffer.from(this._info.certificate.buffer);
    if (!raw) return {};
    const print = (a) => require('crypto').createHash(a).update(raw).digest('hex').toUpperCase().match(/../g).join(':');
    return { raw, fingerprint: print('sha1'), fingerprint256: print('sha256'), fingerprint512: print('sha512') };
  },
  getCertificate() { return null; },
  getSession() { return undefined; },
  getTLSTicket() { return undefined; },
  getEphemeralKeyInfo() { return {}; },
  getFinished() { return undefined; },
  getPeerFinished() { return undefined; },
  isSessionReused() { return false; },
  setServername(s) { this._tls.servername = s; },
  setSession() {},
  setMaxSendFragment() { return false; },
  disableRenegotiation() {},
  exportKeyingMaterial() { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Not supported'); },
});

function connect(...args) {
  let [options, cb] = net._normalizeArgs(args);
  // `(port, host, options, cb)`
  options = { ...options, ...args.find((a, i) => i > 0 && a !== null && typeof a === 'object') };
  options.host ||= options.socket?._host;
  if (options.servername === undefined && options.host && !net.isIP(options.host)) options.servername = options.host;
  const s = new TLSSocket(options.socket, options);
  if (cb) s.once('secureConnect', cb);
  if (!options.socket) {
    if (options.timeout) s.setTimeout(options.timeout);
    s.connect(options);
  }
  return s;
}

function Server(options, listener) {
  if (!(this instanceof Server)) return new Server(options, listener);
  if (typeof options === 'function') { listener = options; options = {}; }
  options = { ...options };
  if (options.SNICallback || options.requestCert) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'SNICallback and requestCert are not supported');
  net.Server.call(this, options);
  this._contextOptions = options;
  if (options.cert || options.key || options.secureContext) this.setSecureContext(options);
  if (listener) this.on('secureConnection', listener);
  this.on('connection', (raw) => {
    if (!this._config) { raw.destroy(); this.emit('tlsClientError', codedError(Error, 'ERR_SSL_NO_SUITABLE_CERTIFICATE', 'The server has no certificate'), raw); return; }
    const s = new TLSSocket(raw, { isServer: true, _config: this._config, allowHalfOpen: this.allowHalfOpen });
    s.server = this;
    const wait = setTimeout(() => s.destroy(codedError(Error, 'ERR_TLS_HANDSHAKE_TIMEOUT', 'TLS handshake timeout')), options.handshakeTimeout ?? 120000).unref();
    const fail = (e) => { clearTimeout(wait); this.emit('tlsClientError', e, s); };
    s.on('error', fail);
    s.once('close', () => clearTimeout(wait));
    s.once('secure', () => { clearTimeout(wait); s.off('error', fail); this.emit('secureConnection', s); });
  });
}
inherit(Server, net.Server);
Object.assign(Server.prototype, {
  setSecureContext(o) {
    const c = o.secureContext?.context ?? createSecureContext(o).context;
    this._config = n.tlsServer({ cert: c.cert, key: c.key, ALPNProtocols: o.ALPNProtocols ?? this._contextOptions.ALPNProtocols });
  },
  addContext() { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'More than one certificate is not supported'); },
  getTicketKeys() { return Buffer.alloc(48); },
  setTicketKeys() {},
});
module.exports = {
  connect, TLSSocket, Server, createServer: (options, listener) => new Server(options, listener), createSecureContext, SecureContext,
  getCiphers: () => ['tls_aes_256_gcm_sha384', 'tls_aes_128_gcm_sha256', 'tls_chacha20_poly1305_sha256', 'ecdhe-ecdsa-aes256-gcm-sha384', 'ecdhe-ecdsa-aes128-gcm-sha256', 'ecdhe-ecdsa-chacha20-poly1305', 'ecdhe-rsa-aes256-gcm-sha384', 'ecdhe-rsa-aes128-gcm-sha256', 'ecdhe-rsa-chacha20-poly1305'],
  checkServerIdentity: () => undefined, rootCertificates: [], DEFAULT_ECDH_CURVE: 'auto', DEFAULT_MAX_VERSION: 'TLSv1.3', DEFAULT_MIN_VERSION: 'TLSv1.2', DEFAULT_CIPHERS: 'TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:TLS_AES_128_GCM_SHA256',
};
