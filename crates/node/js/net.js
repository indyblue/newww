'use strict';
const { Buffer } = require('buffer');
const n = native('net');
const EE = require('events');
const { Duplex } = require('stream');
const {
  codedError, invalidArgType, invalidArgValue, checkBoolean, checkFunction, checkInteger, checkNumber, checkSignal, checkString,
} = require('internal/errors');
const { nextTick } = native('timers');
const isIP = (s) => (typeof s === 'string' ? n.isIP(s) : 0);
function inherit(C, Base) {
  Object.setPrototypeOf(C.prototype, Base.prototype);
  Object.setPrototypeOf(C, Base);
}
function port(v, name = 'options.port') {
  const p = typeof v === 'string' && v.trim() !== '' ? +v : v;
  if (typeof p !== 'number' || p >>> 0 !== p || p > 65535) throw codedError(RangeError, 'ERR_SOCKET_BAD_PORT', `${name} should be >= 0 and < 65536. Received ${typeof v === 'string' ? `'${v}'` : String(v)}.`);
  return p;
}
/** Node words socket errors by operation and address: `connect ECONNREFUSED 127.0.0.1:80`. */
function describe(e, address, port, detail) {
  if (!e.syscall) return e;
  const where = address === undefined ? '' : port === undefined ? ` ${address}` : ` ${address}:${port}`;
  const text = detail ? `: ${/^[A-Z0-9]+: (.*), \w+/.exec(e.message)?.[1]}` : '';
  const r = new Error(`${e.syscall} ${e.code}${text}${where}`);
  Object.assign(r, { errno: e.errno, code: e.code, syscall: e.syscall });
  if (address !== undefined) r.address = address;
  if (port !== undefined) r.port = port;
  return r;
}

const blocked = (address) => codedError(Error, 'ERR_IP_BLOCKED', `IP(${address}) is blocked by net.BlockList`);
const isBlocked = (list, ip) => !!list && list.check(ip, isIP(ip) === 6 ? 'ipv6' : 'ipv4');
/** Several addresses of a host are tried in turn, each with this time in ms. */
const auto = { on: true, timeout: 1000 };

// ---------------------------------------------------------------- Socket

/** Binds a native handle's events to a socket. A TLS socket takes over from the plain one. */
const open = (start, socket) => {
  const link = { to: socket };
  socket._link = link;
  return start((kind, value) => link.to._event(kind, value));
};
function Socket(options) {
  if (!(this instanceof Socket)) return new Socket(options);
  if (options?.fd !== undefined) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Sockets on existing descriptors are not supported');
  Duplex.call(this, { allowHalfOpen: !!options?.allowHalfOpen, highWaterMark: options?.highWaterMark, readableHighWaterMark: options?.readableHighWaterMark, writableHighWaterMark: options?.writableHighWaterMark, emitClose: false, readable: true, writable: true, decodeStrings: true });
  this.connecting = false;
  this.server = null;
  this.bytesRead = 0;
  this._handle = null;
  this._written = 0;
  this._ends = null;
  this._refed = true;
  this._reading = false;
  this._alive = true;
  this._callbacks = [];
  this._timer = null;
  this._keepAliveArgs = null;
  this._onread = options?.onread ?? null;
  if (options?.noDelay) this.setNoDelay(true);
  if (options?.keepAlive) this.setKeepAlive(true, options.keepAliveInitialDelay);
  this.on('end', onEnd);
  if (options?.signal) require('stream').addAbortSignal(options.signal, this);
}
inherit(Socket, Duplex);
/** Without half-open connections, the other side's end is the end of writing too. */
function onEnd() { if (!this.allowHalfOpen) this.write = writeAfterEnd; }
function writeAfterEnd(chunk, enc, cb = enc) {
  if (!this.writableEnded) return Duplex.prototype.write.call(this, chunk, enc, cb);
  const e = codedError(Error, 'EPIPE', 'This socket has been ended by the other party');
  if (typeof cb === 'function') nextTick(cb, e);
  this.destroy(e);
  return false;
}
Object.assign(Socket.prototype, {
  _event(kind, v) {
    if (this.destroyed) return;
    this._touch();
    switch (kind) {
      case 'connect': this._connected(v); break;
      case 'data': {
        // Unasked bytes on an idle connection of an agent would become the answer to its next request.
        if (this._pooled) { this.destroy(); break; }
        this.bytesRead += v.length;
        if (this._onread) { this._intoBuffer(v); break; }
        if (!this.push(Buffer.from(v.buffer)) && this._handle) { n.read(this._handle, false); this._keepAlive(false); }
        break;
      }
      case 'end': this._keepAlive(false); this.push(null); if (this.readableLength === 0) this.read(0); break;
      case 'wrote': for (const cb of this._callbacks.splice(0, v)) cb(); this._keepAlive(); break;
      case 'error': this.destroy(this.connecting ? v : describe(v)); break;
    }
  },
  /** The `onread` option: data goes into a buffer of the caller instead of the stream. */
  _intoBuffer(v) {
    const { buffer, callback } = this._onread;
    while (v.length && !this.destroyed) {
      const to = typeof buffer === 'function' ? buffer() : buffer, size = Math.min(v.length, to.length);
      to.set(v.subarray(0, size));
      v = v.subarray(size);
      if (callback.call(this, size, to) === false) this.pause();
    }
  },
  /** As in Node, a socket holds the process only while it is reading or writing. */
  _keepAlive(reading = this._reading) {
    this._reading = reading;
    const alive = this._refed && (reading || this.connecting || this._callbacks.length > 0);
    if (this._handle && alive !== this._alive) { this._alive = alive; n.setRef(this._handle, alive); }
  },
  _connected(ends) {
    this.connecting = false;
    this._ends = ends ?? null;
    this._ready();
  },
  _ready() {
    this._keepAlive(!this.isPaused());
    if (this._noDelay !== undefined) n.setNoDelay(this._handle, this._noDelay);
    if (this._keepAliveArgs) n.setKeepAlive(this._handle, ...this._keepAliveArgs);
    this.emit('connect');
    this.emit('ready');
    if (!this.destroyed && !this.isPaused()) this.read(0);
  },
  connect(...args) {
    const [options, cb] = normalize(args);
    if (options.port === undefined && options.path == null) throw codedError(TypeError, 'ERR_MISSING_ARGS', 'The "options" or "port" or "path" argument must be specified');
    if (cb) this.once('connect', cb);
    if (this.destroyed || this._writableState.ending) {
      // A closed socket may be used again.
      this._undestroy();
      delete this.write;
      Object.assign(this, { _written: 0, bytesRead: 0, _handle: null, _alive: true, _soon: false, _ends: null });
    }
    this.connecting = true;
    if (options.path != null) {
      const { path } = options;
      checkString(path, 'options.path');
      nextTick(() => {
        if (this.destroyed) return;
        try { this._handle = open((f) => n.connectPath(path, f), this); } catch (e) { this.destroy(describe(e, path)); }
      });
      return this;
    }
    const { localAddress, localPort, blockList, autoSelectFamily = auto.on, autoSelectFamilyAttemptTimeout = auto.timeout } = options;
    if (localAddress && !isIP(localAddress)) throw codedError(TypeError, 'ERR_INVALID_IP_ADDRESS', `Invalid IP address: ${localAddress}`);
    if (localPort) checkNumber(localPort, 'options.localPort');
    checkBoolean(autoSelectFamily, 'options.autoSelectFamily');
    checkInteger(autoSelectFamilyAttemptTimeout, 'options.autoSelectFamilyAttemptTimeout', 1);
    if (options.host != null) checkString(options.host, 'options.host');
    if (options.lookup !== undefined) checkFunction(options.lookup, 'options.lookup');
    const p = port(options.port), host = options.host || 'localhost', family = isIP(host);
    this._host = host;
    const own = localAddress || localPort ? (ip) => [localAddress || (isIP(ip) === 6 ? '::' : '0.0.0.0'), localPort || 0] : () => [];
    const attempt = (list) => {
      const open = list.filter((ip) => !isBlocked(blockList, ip));
      if (open.length) this._attempt(open, p, own, autoSelectFamilyAttemptTimeout); else this.destroy(blocked(list[0]));
    };
    if (family) { nextTick(attempt, [host]); return this; }
    const lookup = options.lookup ?? require('dns').lookup;
    lookup(host, { ...(autoSelectFamily ? { all: true } : {}), family: options.family ?? 0, hints: options.hints ?? 0 }, (e, list, family) => {
      // A lookup of the user's own may ignore `all`.
      if (!Array.isArray(list)) list = e ? [] : [{ address: list, family }];
      if (!autoSelectFamily) list.length = Math.min(list.length, 1);
      for (const a of list.length ? list : [{}]) this.emit('lookup', e, a.address, a.family, host);
      if (this.destroyed) return;
      const bad = list.find((a) => !isIP(a.address) || (a.family !== 4 && a.family !== 6));
      if (bad && !isIP(bad.address)) e = codedError(TypeError, 'ERR_INVALID_IP_ADDRESS', `Invalid IP address: ${bad.address}`);
      else if (bad) e = codedError(RangeError, 'ERR_INVALID_ADDRESS_FAMILY', `Invalid address family: ${bad.family} ${host}:${p}`, { host, port: p });
      if (e || !list.length) { this.destroy(e ?? codedError(Error, 'ENOTFOUND', `No address for ${host}`)); return; }
      attempt(list.map((a) => a.address));
    });
    return this;
  },
  /** Tries addresses one after another. Only the last one gets all the time it wants. */
  _attempt(list, port, own, ms, errors = []) {
    if (this.destroyed) return;
    const [ip, ...rest] = list, family = isIP(ip);
    let timer, over = false;
    (this.autoSelectFamilyAttemptedAddresses ??= []).push(`${ip}:${port}`);
    this.emit('connectionAttempt', ip, port, family);
    const next = (e) => {
      if (over) return;
      over = true;
      clearTimeout(timer);
      errors.push(describe(e, ip, port));
      if (rest.length) this.emit(e.code === 'ETIMEDOUT' ? 'connectionAttemptTimeout' : 'connectionAttemptFailed', ip, port, family, errors.at(-1));
      if (this._handle) { n.close(this._handle); this._handle = null; }
      if (rest.length) { this._attempt(rest, port, own, ms, errors); return; }
      if (errors.length > 1) this.destroy(Object.assign(new AggregateError(errors), { code: errors[0].code }));
      else this.destroy(errors[0]);
    };
    const link = { to: { _event: (kind, v) => {
      if (over || this.destroyed) return;
      if (kind === 'error') { next(v); return; }
      over = true;
      clearTimeout(timer);
      link.to = this;
      this._event(kind, v);
    } } };
    this._link = link;
    try { this._handle = n.connect(ip, port, (kind, v) => link.to._event(kind, v), ...own(ip)); } catch (e) { next(e); return; }
    if (rest.length) timer = setTimeout(() => next(Object.assign(new Error(), { code: 'ETIMEDOUT', syscall: 'connect' })), ms);
  },
  _read() {
    if (this.connecting || !this._handle) { if (this.connecting) this.once('connect', () => this._read()); return; }
    n.read(this._handle, true);
    this._keepAlive(true);
  },
  /** The event that has to come before anything is sent, if any. */
  _awaited() { return this.connecting ? 'connect' : null; },
  _write(chunk, enc, cb) { this._send([chunk], cb); },
  _writev(list, cb) { this._send(list.map((x) => x.chunk), cb); },
  _send(chunks, cb) {
    const b = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks);
    this._written += b.length;
    const event = this._awaited();
    if (!event) { this._put(b, cb); return; }
    const closed = () => cb(codedError(Error, 'ERR_SOCKET_CLOSED_BEFORE_CONNECTION', 'Socket closed before the connection was established'));
    this.once(event, () => { this.off('close', closed); this._put(b, cb); });
    this.once('close', closed);
  },
  _put(b, cb) {
    if (!this._handle) { cb(codedError(Error, 'EPIPE', 'This socket has been ended by the other party')); return; }
    this._touch();
    this._callbacks.push(cb);
    this._keepAlive();
    n.write(this._handle, b);
  },
  _final(cb) {
    const event = this._awaited();
    if (event) { this.once(event, () => this._final(cb)); return; }
    if (this._handle) n.shutdown(this._handle);
    cb();
  },
  _destroy(e, cb) {
    this.connecting = false;
    clearTimeout(this._timer);
    this._timer = null;
    if (this._handle) { n.close(this._handle); this._handle = null; }
    const failed = this._callbacks.splice(0);
    cb(e);
    if (failed.length) { const x = e ?? codedError(Error, 'ERR_STREAM_DESTROYED', 'Socket was closed'); for (const f of failed) f(x); }
    // After the 'error' event, which the stream emits on the next tick.
    nextTick(() => nextTick(() => {
      this.emit('close', !!e);
      const s = this._server;
      if (s) { this._server = null; s._connections--; s._sockets.delete(this); s._closeIfIdle(); }
    }));
  },
  destroySoon() {
    if (this.writable) this.end();
    if (this.writableFinished) this.destroy(); else if (!this._soon) { this._soon = true; this.once('finish', this.destroy); }
  },
  resetAndDestroy() {
    if (this.connecting) this.once('connect', () => this.resetAndDestroy());
    else if (!this._handle) this.destroy(codedError(Error, 'ERR_SOCKET_CLOSED', 'Socket is closed'));
    else { n.reset(this._handle); this.destroy(); }
    return this;
  },
  setTimeout(ms, cb) {
    if (this.destroyed) return this;
    checkNumber(ms, 'msecs', 0, Number.MAX_VALUE);
    if (cb !== undefined) checkFunction(cb);
    this.timeout = ms;
    clearTimeout(this._timer);
    this._timer = null;
    if (ms > 0) {
      this._timer = setTimeout(() => this.emit('timeout'), ms).unref();
      if (cb) this.once('timeout', cb);
    } else if (cb) this.off('timeout', cb);
    return this;
  },
  _touch() { this._timer?.refresh(); },
  // Without a connection yet, `_ready` sets these.
  setNoDelay(on = true) { this._noDelay = !!on; if (this._handle && !this.connecting) n.setNoDelay(this._handle, this._noDelay); return this; },
  setKeepAlive(on = false, ms = 0) {
    this._keepAliveArgs = [!!on, Math.floor(ms / 1000)];
    if (this._handle && !this.connecting) n.setKeepAlive(this._handle, ...this._keepAliveArgs);
    return this;
  },
  ref() { this._refed = true; this._keepAlive(); return this; },
  unref() { this._refed = false; this._keepAlive(); return this; },
  address() { const e = this._ends; return e ? { address: e[0], family: e[4], port: e[1] } : {}; },
});
for (const [k, get] of Object.entries({
  localAddress() { return this._ends?.[0]; },
  localPort() { return this._ends?.[1]; },
  localFamily() { return this._ends?.[4]; },
  remoteAddress() { return this._ends?.[2]; },
  remotePort() { return this._ends?.[3]; },
  remoteFamily() { return this._ends?.[4]; },
  pending() { return !this._handle || this.connecting; },
  _connecting() { return this.connecting; },
  bytesWritten() { return this._writableState && this._written + this._writableState.buffered.reduce((a, b) => a + b.chunk.length, 0); },
  bufferSize() { return this.writableLength; },
  readyState() { return this.connecting ? 'opening' : this.readable && this.writable ? 'open' : this.readable ? 'readOnly' : this.writable ? 'writeOnly' : 'closed'; },
})) Object.defineProperty(Socket.prototype, k, { configurable: true, get });

/** `(options | port, host?, cb?)` or `(path, cb?)` as `[options, cb]`. */
function normalize(args) {
  if (Array.isArray(args[0])) args = args[0];
  const cb = typeof args.at(-1) === 'function' ? args.at(-1) : null, [a, b] = args;
  if (a !== null && typeof a === 'object') return [a, cb];
  if (typeof a === 'string' && !(Number(a) >= 0)) return [{ path: a }, cb];
  if (a === undefined || typeof a === 'function') return [{}, cb];
  return [typeof b === 'string' ? { port: a, host: b } : { port: a }, cb];
}
function connect(...args) {
  const [options, cb] = normalize(args);
  for (const k of ['objectMode', 'readableObjectMode', 'writableObjectMode']) if (options[k]) throw invalidArgValue(`options.${k}`, options[k], 'is not supported');
  const s = new Socket(options);
  if (options.timeout) s.setTimeout(options.timeout);
  return s.connect([options, cb]);
}

// ---------------------------------------------------------------- Server

function Server(options, listener) {
  if (!(this instanceof Server)) return new Server(options, listener);
  EE.call(this);
  if (typeof options === 'function') { listener = options; options = {}; }
  if (options != null && typeof options !== 'object') throw invalidArgType('options', 'Object', options);
  if (listener) this.on('connection', listener);
  this._options = options ?? {};
  this._handle = null;
  this._connections = 0;
  this._sockets = new Set();
  this._refed = true;
  this.allowHalfOpen = !!options?.allowHalfOpen;
  this.pauseOnConnect = !!options?.pauseOnConnect;
  this.noDelay = !!options?.noDelay;
  this.keepAlive = !!options?.keepAlive;
}
inherit(Server, EE);
Object.assign(Server.prototype, {
  listen(...args) {
    let [options, cb] = normalize(args);
    if (args[0] == null) options = { port: 0 };
    const { port: given, path: name } = options;
    if (given != null && typeof given !== 'number' && typeof given !== 'string') throw invalidArgValue('options', options);
    if (name !== undefined && (typeof name !== 'string' || !name)) throw invalidArgValue('options', options);
    if (typeof args[0] === 'object' && args[0] && !('port' in options) && !name && !options._handle && !(options.fd >= 0)) throw invalidArgValue('options', options, 'must have the property "port" or "path"');
    if (this._handle || this._starting) throw codedError(Error, 'ERR_SERVER_ALREADY_LISTEN', 'Listen method has been called more than once without closing.');
    if (cb) this.once('listening', cb);
    if (options._handle || options.fd !== undefined) throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Listening on existing descriptors is not supported');
    const p = port(options.port ?? 0), { host, path, signal } = options;
    checkSignal(signal);
    if (signal) { const stop = () => this.close(); if (signal.aborted) nextTick(stop); else signal.addEventListener('abort', stop, { once: true }); }
    this._starting = true;
    this._closing = false;
    const start = (address) => {
      if (!this._starting) return;
      this._starting = false;
      let opened;
      const onEvent = (kind, v) => this._event(kind, v);
      try {
        if (path) {
          this._handle = n.listenPath(path, onEvent);
          this._address = path;
          const more = (options.readableAll ? 0o444 : 0) | (options.writableAll ? 0o222 : 0);
          if (more) { const fs = require('fs'); fs.chmodSync(path, (fs.statSync(path).mode & 0o777) | more); }
        } else {
          try { opened = n.listen(address ?? '::', p, onEvent); } catch (e) {
            // No IPv6 here.
            if (address || (e.code !== 'EADDRNOTAVAIL' && e.code !== 'EAFNOSUPPORT' && e.code !== 'UNKNOWN')) throw e;
            opened = n.listen('0.0.0.0', p, onEvent);
          }
          let ip, port, family;
          [this._handle, ip, port, family] = opened;
          this._address = { address: ip, family, port };
        }
      } catch (e) {
        nextTick(() => this.emit('error', path ? describe(e, path, undefined, true) : describe(e, address ?? '::', p, true)));
        return;
      }
      if (!this._refed) n.setRef(this._handle, false);
      nextTick(() => { if (this._handle) this.emit('listening'); });
    };
    if (path || !host || isIP(host)) start(host);
    else require('dns').lookup(host, (e, ip) => { if (e) { this._starting = false; this.emit('error', e); } else start(ip); });
    return this;
  },
  _event(kind, v) {
    if (kind === 'accept') {
      if ((this.maxConnections !== undefined && this._connections >= this.maxConnections) || (v && isBlocked(this._options.blockList, v[2].replace(/^::ffff:/, '')))) {
        this.emit('drop', v && { localAddress: v[0], localPort: v[1], remoteAddress: v[2], remotePort: v[3], remoteFamily: v[4] });
        return undefined;
      }
      const s = new Socket({ allowHalfOpen: this.allowHalfOpen, highWaterMark: this._options.highWaterMark });
      const link = { to: s };
      s._link = link;
      s._ends = v ?? null;
      s.server = s._server = this;
      this._incoming = s;
      return (kind, v) => link.to._event(kind, v);
    }
    if (kind === 'accepted') {
      const s = this._incoming;
      s._handle = v;
      this._connections++;
      this._sockets.add(s);
      if (this._options.noDelay) s.setNoDelay(true);
      if (this._options.keepAlive) s.setKeepAlive(true, this._options.keepAliveInitialDelay);
      if (this.pauseOnConnect) s.pause();
      this.emit('connection', s);
      // Not sooner: a TLS socket that takes over on the next tick must see the first bytes.
      if (!this.pauseOnConnect) nextTick(() => { if (!s.destroyed) s.read(0); });
    } else if (kind === 'error') this.emit('error', describe(v));
    return undefined;
  },
  address() { return this._handle ? this._address : null; },
  getConnections(cb) { nextTick(cb, null, this._connections); return this; },
  close(cb) {
    if (typeof cb === 'function') {
      if (this._handle || this._starting) this.once('close', cb);
      else this.once('close', () => cb(codedError(Error, 'ERR_SERVER_NOT_RUNNING', 'Server is not running.')));
    }
    this._starting = false;
    this._closing = true;
    if (this._handle) { n.close(this._handle); this._handle = null; }
    this._closeIfIdle();
    return this;
  },
  [EE.captureRejectionSymbol](e, event, socket) { if (event === 'connection') socket.destroy(e); else this.emit('error', e); },
  async* [Symbol.asyncIterator]() {
    for await (const [socket] of EE.on(this, 'connection', { close: ['close'] })) yield socket;
  },
  _closeIfIdle() { if (!this._handle && !this._starting && this._connections === 0) nextTick(() => this.emit('close')); },
  ref() { this._refed = true; if (this._handle) n.setRef(this._handle, true); return this; },
  unref() { this._refed = false; if (this._handle) n.setRef(this._handle, false); return this; },
  [Symbol.asyncDispose]() { return this._handle ? new Promise((resolve, reject) => this.close((e) => (e ? reject(e) : resolve()))) : Promise.resolve(); },
});
Object.defineProperty(Server.prototype, 'listening', { configurable: true, get() { return !!this._handle; } });

class BlockList {
  #rules = [];
  #bits(a, family) { return [family.toLowerCase(), family.toLowerCase() === 'ipv6' ? v6(a) : a.split('.').reduce((x, y) => (x << 8n) | BigInt(y), 0n)]; }
  addAddress(a, family = 'ipv4') { this.addRange(a, a, family); }
  addRange(a, b, family = 'ipv4') { const [f, lo] = this.#bits(a, family); this.#rules.push([f, lo, this.#bits(b, family)[1]]); }
  addCIDR(cidr) {
    checkString(cidr, 'cidr');
    const [net, prefix] = cidr.split('/'), v = isIP(net);
    if (!v || !/^\d+$/.test(prefix) || +prefix > (v === 6 ? 128 : 32)) throw invalidArgValue('cidr', cidr);
    this.addSubnet(net, +prefix, `ipv${v}`);
  }
  addSubnet(net, prefix, family = 'ipv4') {
    const [f, x] = this.#bits(net, family), host = BigInt((f === 'ipv6' ? 128 : 32) - prefix);
    this.#rules.push([f, (x >> host) << host, ((x >> host) << host) | ((1n << host) - 1n)]);
  }
  check(a, family = 'ipv4') { const [f, x] = this.#bits(a, family); return this.#rules.some(([g, lo, hi]) => f === g && x >= lo && x <= hi); }
}
function v6(a) {
  const [head, tail] = a.split('::').map((p) => (p ? p.split(':') : [])), all = tail ? [...head, ...Array(8 - head.length - tail.length).fill('0'), ...tail] : head;
  return all.reduce((x, y) => (x << 16n) | BigInt(`0x${y}`), 0n);
}

/** Two sockets connected with each other. */
function pair(options) {
  const both = [new Socket(options), new Socket(options)];
  const handles = n.pair(...both.map((s) => open((f) => f, s)));
  both.forEach((s, i) => { s._handle = handles[i]; });
  return both;
}
module.exports = {
  Socket, Stream: Socket, Server, BlockList, connect, createConnection: connect, createServer: (options, listener) => new Server(options, listener),
  isIP, isIPv4: (s) => isIP(s) === 4, isIPv6: (s) => isIP(s) === 6,
  getDefaultAutoSelectFamily: () => auto.on, setDefaultAutoSelectFamily(on) { checkBoolean(on, 'value'); auto.on = on; },
  getDefaultAutoSelectFamilyAttemptTimeout: () => auto.timeout, setDefaultAutoSelectFamilyAttemptTimeout(ms) { checkInteger(ms, 'value', 1); auto.timeout = Math.max(ms, 10); },
  _normalizeArgs: normalize, _pair: pair,
};
