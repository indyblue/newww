'use strict';
const process = require('process');
const n = native('dgram');
const EventEmitter = require('events');
const { Buffer } = require('buffer');
const { codedError, invalidArgType, checkFunction, checkString, outOfRange } = require('internal/errors');

const NEW = 0, BINDING = 1, BOUND = 2, CLOSED = 3;
const notRunning = () => codedError(Error, 'ERR_SOCKET_DGRAM_NOT_RUNNING', 'Not running');
function checkPort(port, zero) {
  const p = Number(port);
  if (!Number.isInteger(p) || p < (zero ? 0 : 1) || p > 65535 || port === '') throw codedError(RangeError, 'ERR_SOCKET_BAD_PORT', `Port should be ${zero ? '>= 0' : '> 0'} and < 65536. Received ${port}.`);
  return p;
}
function toBuffer(v) {
  if (typeof v === 'string') return Buffer.from(v);
  if (ArrayBuffer.isView(v)) return Buffer.from(v.buffer, v.byteOffset, v.byteLength);
  throw invalidArgType('msg', ['string', 'Buffer', 'TypedArray', 'DataView'], v);
}

class Socket extends EventEmitter {
  #h; #type; #lookup; #state = NEW; #remote = null; #connecting = false; #waiting = []; #refed = true; #sizes;
  constructor(options, listener) {
    super();
    if (typeof options === 'string') options = { type: options };
    const { type, reuseAddr, reusePort, ipv6Only, lookup, signal } = options ?? {};
    if (type !== 'udp4' && type !== 'udp6') throw codedError(TypeError, 'ERR_SOCKET_BAD_TYPE', 'Bad socket type specified. Valid types are: udp4, udp6');
    if (lookup !== undefined) checkFunction(lookup, 'lookup');
    this.type = this.#type = type;
    this.#lookup = lookup ?? require('dns').lookup;
    this.#sizes = options;
    this.#h = n.create(type === 'udp6', !!reuseAddr, !!reusePort, !!ipv6Only);
    if (typeof listener === 'function') this.on('message', listener);
    if (signal) {
      const abort = () => { if (this.#state !== CLOSED) this.close(); };
      if (signal.aborted) process.nextTick(abort);
      else { signal.addEventListener('abort', abort, { once: true }); this.once('close', () => signal.removeEventListener('abort', abort)); }
    }
  }
  #check() { if (this.#state === CLOSED) throw notRunning(); }
  /** `then(error, ip)`, for this socket's kind of address. */
  #resolve(host, then) {
    const v6 = this.#type === 'udp6';
    host ||= v6 ? '::1' : '127.0.0.1';
    if (require('net').isIP(host) === (v6 ? 6 : 4)) { then(null, host); return; }
    this.#lookup(host, v6 ? 6 : 4, (e, ip) => { if (this.#state !== CLOSED) then(e, ip); });
  }
  #onPacket = (e, bytes, from) => {
    if (e) { this.emit('error', e); return; }
    const [address, family, port] = from;
    this.emit('message', Buffer.from(bytes.buffer, bytes.byteOffset, bytes.length), { address, family, port, size: bytes.length });
  };
  /** Binds, if need be, before anything else can happen; `then` runs at once when that is done. */
  #bound(then) {
    if (this.#state === BOUND) { then(); return; }
    this.#waiting.push(then);
    if (this.#state === NEW) this.bind({ port: 0, exclusive: true });
  }
  bind(port, address, cb) {
    this.#check();
    if (this.#state !== NEW) throw codedError(Error, 'ERR_SOCKET_ALREADY_BOUND', 'Socket is already bound');
    cb = [port, address, cb].find((v) => typeof v === 'function');
    if (port !== null && typeof port === 'object') ({ port, address } = port);
    port = port === undefined || port === null || typeof port === 'function' ? 0 : checkPort(port, true);
    if (typeof address === 'function') address = undefined;
    this.#state = BINDING;
    if (cb) {
      const drop = () => { this.removeListener('listening', on); this.removeListener('error', drop); };
      const on = () => { drop(); cb.call(this); };
      this.on('listening', on);
      this.on('error', drop);
    }
    this.#resolve(address || (this.#type === 'udp6' ? '::' : '0.0.0.0'), (e, ip) => {
      try {
        if (e) throw e;
        n.bind(this.#h, ip, port, this.#onPacket);
        const { recvBufferSize, sendBufferSize } = this.#sizes;
        if (recvBufferSize) this.setRecvBufferSize(recvBufferSize);
        if (sendBufferSize) this.setSendBufferSize(sendBufferSize);
      } catch (x) {
        this.#state = NEW;
        this.#waiting = [];
        if (x.syscall) Object.assign(x, { address: ip, port, message: `${x.message} ${ip}${port ? `:${port}` : ''}` });
        process.nextTick(() => this.emit('error', x));
        return;
      }
      this.#state = BOUND;
      if (!this.#refed) n.setRef(this.#h, false);
      for (const then of this.#waiting.splice(0)) then();
      process.nextTick(() => { if (this.#state !== CLOSED) this.emit('listening'); });
    });
    return this;
  }
  connect(port, address, cb) {
    port = checkPort(port);
    if (typeof address === 'function') [address, cb] = [undefined, address];
    this.#check();
    if (this.#remote || this.#connecting) throw codedError(Error, 'ERR_SOCKET_DGRAM_IS_CONNECTED', 'Already connected');
    this.#connecting = true;
    if (cb) this.once('connect', cb);
    this.#bound(() => this.#resolve(address, (e, ip) => {
      this.#connecting = false;
      try {
        if (e) throw e;
        n.connect(this.#h, ip, port);
      } catch (x) {
        process.nextTick(() => {
          if (!cb) { this.emit('error', x); return; }
          this.removeListener('connect', cb);
          cb(x);
        });
        return;
      }
      this.#remote = ip;
      process.nextTick(() => this.emit('connect'));
    }));
  }
  disconnect() {
    if (!this.#remote) throw codedError(Error, 'ERR_SOCKET_DGRAM_NOT_CONNECTED', 'Not connected');
    throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'socket.disconnect() is not supported');
  }
  /** `(msg, [offset, length,] [port,] [address,] [callback])` */
  send(msg, ...rest) {
    this.#check();
    let data = Array.isArray(msg) ? Buffer.concat(msg.map(toBuffer)) : toBuffer(msg);
    const cb = rest.find((v) => typeof v === 'function');
    if (cb) rest = rest.slice(0, rest.indexOf(cb));
    const connected = this.#remote || this.#connecting;
    if (rest.length > 1 && typeof rest[1] === 'number' && (connected || rest.length > 2)) {
      const [offset, length] = rest;
      if (offset < 0 || offset > data.length) throw outOfRange('offset', `>= 0 && <= ${data.length}`, offset);
      if (length < 0 || offset + length > data.length) throw outOfRange('length', `>= 0 && <= ${data.length - offset}`, length);
      data = data.subarray(offset, offset + length);
      rest = rest.slice(2);
    }
    let [port, address] = rest;
    if (connected) {
      if (port !== undefined && port !== null) throw codedError(Error, 'ERR_SOCKET_DGRAM_IS_CONNECTED', 'Already connected');
    } else port = checkPort(port);
    if (address !== undefined && address !== null && typeof address !== 'string') throw invalidArgType('address', ['string', 'falsy'], address);
    const run = (ip) => {
      let e = null, sent;
      try { sent = n.send(this.#h, data, ip, port); } catch (x) { e = ip ? Object.assign(x, { address: ip, port }) : x; }
      if (cb) process.nextTick(cb, e, sent);
      else if (e) process.nextTick(() => this.emit('error', e));
    };
    this.#bound(() => {
      if (connected) { if (this.#remote) run(); else this.once('connect', () => run()); return; }
      this.#resolve(address, (e, ip) => {
        if (!e) run(ip);
        else if (cb) process.nextTick(cb, e);
        else process.nextTick(() => this.emit('error', e));
      });
    });
  }
  close(cb) {
    if (typeof cb === 'function') this.on('close', cb);
    this.#check();
    this.#state = CLOSED;
    this.#waiting = [];
    n.close(this.#h);
    this.#h = null;
    process.nextTick(() => this.emit('close'));
    return this;
  }
  [Symbol.asyncDispose]() { return this.#state === CLOSED ? Promise.resolve() : new Promise((ok) => this.close(ok)); }
  #address(kind) {
    this.#check();
    const [address, family, port] = n[kind](this.#h);
    return { address, family, port };
  }
  address() { return this.#address('address'); }
  remoteAddress() {
    this.#check();
    if (!this.#remote) throw codedError(Error, 'ERR_SOCKET_DGRAM_NOT_CONNECTED', 'Not connected');
    return this.#address('remote');
  }
  #option(name, v) { this.#check(); return n.option(this.#h, name, v); }
  #ttl(name, v) {
    if (typeof v !== 'number') throw invalidArgType('ttl', 'number', v);
    this.#option(name, v);
    return v;
  }
  setBroadcast(on) { this.#option('broadcast', on ? 1 : 0); }
  setTTL(v) { return this.#ttl('ttl', v); }
  setMulticastTTL(v) { return this.#ttl('multicastTtl', v); }
  setMulticastLoopback(on) { this.#option('multicastLoop', on ? 1 : 0); return on; }
  setMulticastInterface(name) { this.#check(); checkString(name, 'interfaceAddress'); n.multicastInterface(this.#h, name); }
  #membership(group, name, join) {
    this.#check();
    if (!group) throw codedError(TypeError, 'ERR_MISSING_ARGS', 'The "multicastAddress" argument must be specified');
    // As in Node, joining binds the socket.
    if (this.#state === NEW) this.bind({ port: 0, exclusive: true });
    n.membership(this.#h, group, name ?? '', join);
  }
  addMembership(group, name) { this.#membership(group, name, true); }
  dropMembership(group, name) { this.#membership(group, name, false); }
  setRecvBufferSize(size) { this.#size('recvBuffer', size); }
  setSendBufferSize(size) { this.#size('sendBuffer', size); }
  #size(name, size) {
    if (size >>> 0 !== size) throw codedError(TypeError, 'ERR_SOCKET_BAD_BUFFER_SIZE', 'Buffer size must be a positive integer');
    this.#option(name, size);
  }
  getRecvBufferSize() { return this.#option('recvBuffer'); }
  getSendBufferSize() { return this.#option('sendBuffer'); }
  // Packets go to the system at once.
  getSendQueueSize() { return 0; }
  getSendQueueCount() { return 0; }
  ref() { this.#refed = true; if (this.#h) n.setRef(this.#h, true); return this; }
  unref() { this.#refed = false; if (this.#h) n.setRef(this.#h, false); return this; }
}
for (const name of ['addSourceSpecificMembership', 'dropSourceSpecificMembership']) {
  Socket.prototype[name] = () => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', `socket.${name}() is not supported`); };
}
const createSocket = (options, listener) => new Socket(options, listener);
module.exports = { createSocket, Socket };
