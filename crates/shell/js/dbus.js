// A small D-Bus client: method calls, signals and exported objects over a Unix socket.
'use strict';

const EventEmitter = require('events');
const net = require('net');

/** A value with its D-Bus type, for places where the type is left open (`v`). */
class Variant {
  constructor(signature, value) {
    this.signature = signature;
    this.value = value;
  }
}
/** Error reply of a call, or one that a method answers with. */
class DBusError extends Error {
  constructor(name, message) {
    super(message || name);
    this.name = 'DBusError';
    this.dbusName = name;
  }
}

// ---------------------------------------------------------------- types

const parsed = new Map();
/** Signature as a list of types: a letter, `{ array }` or `{ fields, dict }`. */
function parse(signature) {
  let types = parsed.get(signature);
  if (types) return types;
  let i = 0;
  const bad = () => new TypeError(`Invalid D-Bus signature '${signature}'`);
  const one = () => {
    const c = signature[i++];
    if (c === 'a') return { array: one() };
    if (c === '(' || c === '{') {
      const fields = [];
      const end = c === '(' ? ')' : '}';
      while (signature[i] !== end) fields.push(one());
      i++;
      return { fields, dict: c === '{' };
    }
    if (!c || !'ybnqiuxtdsogvh'.includes(c)) throw bad();
    return c;
  };
  types = [];
  while (i < signature.length) types.push(one());
  parsed.set(signature, types);
  return types;
}
const ALIGN = { y: 1, g: 1, v: 1, n: 2, q: 2, b: 4, i: 4, u: 4, h: 4, s: 4, o: 4, x: 8, t: 8, d: 8 };
const alignment = (type) => (typeof type === 'string' ? ALIGN[type] : type.array ? 4 : 8);
const isDict = (type) => typeof type.array === 'object' && type.array.dict;

/** Type for a value in a variant when none was given. */
function guess(value) {
  if (value instanceof Variant) return value;
  switch (typeof value) {
    case 'string':
      return new Variant('s', value);
    case 'boolean':
      return new Variant('b', value);
    case 'number':
      return new Variant(Number.isInteger(value) && Math.abs(value) < 2 ** 31 ? 'i' : 'd', value);
  }
  if (value instanceof Uint8Array) return new Variant('ay', value);
  throw new TypeError('Give the D-Bus type of this value with a Variant');
}

class Writer {
  #buf = Buffer.alloc(256);
  length = 0;
  #room(align, size) {
    const at = (this.length + align - 1) & -align;
    if (at + size > this.#buf.length) this.#buf = Buffer.concat([this.#buf], Math.max(this.#buf.length * 2, at + size));
    this.length = at + size;
    return at;
  }
  pad(align) {
    this.#room(align, 0);
  }
  bytes(b) {
    const at = this.#room(1, b.length);
    this.#buf.set(b, at);
  }
  #put(kind, size, v) {
    // First the room: it may move the buffer.
    const at = this.#room(size, size);
    this.#buf[`write${kind}LE`](v, at);
    return at;
  }
  u32(v) {
    return this.#put('UInt32', 4, v);
  }
  write(type, v) {
    if (typeof type === 'object') return type.array ? this.#array(type, v) : this.#struct(type, v);
    switch (type) {
      case 'y':
        this.bytes([+v]);
        break;
      case 'b':
        this.u32(v ? 1 : 0);
        break;
      case 'n':
        this.#put('Int16', 2, +v);
        break;
      case 'q':
        this.#put('UInt16', 2, +v);
        break;
      case 'i':
        this.#put('Int32', 4, +v);
        break;
      case 'u':
      case 'h':
        this.u32(+v);
        break;
      case 'x':
        this.#put('BigInt64', 8, BigInt(v));
        break;
      case 't':
        this.#put('BigUInt64', 8, BigInt(v));
        break;
      case 'd':
        this.#put('Double', 8, +v);
        break;
      case 'v': {
        const { signature, value } = guess(v);
        this.write('g', signature);
        this.write(parse(signature)[0], value);
        break;
      }
      default: {
        // Strings end with a zero, which their length does not count.
        const b = Buffer.from(String(v).replaceAll('\0', ''));
        if (type === 'g') this.write('y', b.length);
        else this.u32(b.length);
        this.bytes(b);
        this.write('y', 0);
      }
    }
  }
  #array(type, v) {
    const size = this.u32(0);
    this.pad(alignment(type.array));
    const start = this.length;
    if (type.array === 'y') this.bytes(v);
    else {
      const items = isDict(type) && !Array.isArray(v) && !(v instanceof Map) ? Object.entries(v) : v;
      for (const item of items) this.write(type.array, item);
    }
    this.#buf.writeUInt32LE(this.length - start, size);
  }
  #struct(type, v) {
    this.pad(8);
    type.fields.forEach((t, i) => this.write(t, v[i]));
  }
  all(signature, values) {
    parse(signature).forEach((t, i) => this.write(t, values[i]));
    return this;
  }
  done() {
    return this.#buf.subarray(0, this.length);
  }
}

class Reader {
  #buf;
  #at = 0;
  #le;
  constructor(buf, littleEndian) {
    this.#buf = buf;
    this.#le = littleEndian;
  }
  #take(align, size) {
    const at = (this.#at + align - 1) & -align;
    if (at + size > this.#buf.length) throw new RangeError('D-Bus message is cut short');
    this.#at = at + size;
    return at;
  }
  #num(name, size) {
    return this.#buf[`read${name}${this.#le ? 'LE' : 'BE'}`](this.#take(size, size));
  }
  read(type) {
    if (typeof type === 'object') return type.array ? this.#array(type) : this.#struct(type);
    switch (type) {
      case 'y':
        return this.#buf[this.#take(1, 1)];
      case 'b':
        return this.#num('UInt32', 4) !== 0;
      case 'n':
        return this.#num('Int16', 2);
      case 'q':
        return this.#num('UInt16', 2);
      case 'i':
        return this.#num('Int32', 4);
      case 'u':
      case 'h':
        return this.#num('UInt32', 4);
      case 'x':
      case 't': {
        const n = this.#num(type === 'x' ? 'BigInt64' : 'BigUInt64', 8);
        return Number.isSafeInteger(Number(n)) ? Number(n) : n;
      }
      case 'd':
        return this.#num('Double', 8);
      case 'v': {
        const types = parse(this.read('g'));
        if (types.length !== 1) throw new TypeError('A D-Bus variant holds one value');
        return this.read(types[0]);
      }
      default: {
        const n = type === 'g' ? this.read('y') : this.read('u');
        const at = this.#take(1, n + 1);
        return this.#buf.toString('utf8', at, at + n);
      }
    }
  }
  /** Dictionaries become objects, bytes a Buffer. */
  #array(type) {
    const size = this.read('u');
    this.#take(alignment(type.array), 0);
    const end = this.#at + size;
    if (type.array === 'y') return Buffer.from(this.#buf.subarray(this.#take(1, size), end));
    if (end > this.#buf.length) throw new RangeError('D-Bus message is cut short');
    const out = [];
    while (this.#at < end) out.push(this.read(type.array));
    return isDict(type) ? Object.fromEntries(out) : out;
  }
  #struct(type) {
    this.#take(8, 0);
    return type.fields.map((t) => this.read(t));
  }
  all(signature) {
    return parse(signature).map((t) => this.read(t));
  }
  align(n) {
    return this.#take(n, 0);
  }
}

// ---------------------------------------------------------------- messages

const CALL = 1, REPLY = 2, ERROR = 3, SIGNAL = 4;
const NO_REPLY = 1;
const FIELDS = { path: [1, 'o'], interface: [2, 's'], member: [3, 's'], error: [4, 's'], replyTo: [5, 'u'], destination: [6, 's'], sender: [7, 's'], signature: [8, 'g'] };
const FIELD_NAMES = Object.fromEntries(Object.entries(FIELDS).map(([name, [code]]) => [code, name]));
const MAX_MESSAGE = 128 << 20;

function encode(m) {
  const body = m.signature ? new Writer().all(m.signature, m.body).done() : Buffer.alloc(0);
  const fields = Object.entries(FIELDS).filter(([k]) => m[k]).map(([k, [code, type]]) => [code, new Variant(type, m[k])]);
  const w = new Writer().all('yyyyuua(yv)', [0x6c, m.type, m.flags ?? 0, 1, body.length, m.serial, fields]);
  w.pad(8);
  w.bytes(body);
  return w.done();
}
/** The first message in `buf` and its size, or null while it is incomplete. */
function decode(buf) {
  if (buf.length < 16) return null;
  const le = buf[0] === 0x6c;
  if (!le && buf[0] !== 0x42) throw new TypeError('Not a D-Bus message');
  const u32 = (at) => (le ? buf.readUInt32LE(at) : buf.readUInt32BE(at));
  const head = (16 + u32(12) + 7) & -8;
  const size = head + u32(4);
  if (size > MAX_MESSAGE) throw new RangeError('D-Bus message is too long');
  if (buf.length < size) return null;
  const [, type, flags, , , serial, fields] = new Reader(buf.subarray(0, head), le).all('yyyyuua(yv)');
  const m = { type, flags, serial, signature: '', body: [] };
  for (const [code, value] of fields) if (FIELD_NAMES[code]) m[FIELD_NAMES[code]] = value;
  m.body = new Reader(buf.subarray(head, size), le).all(m.signature);
  return { m, size };
}

/** Where a bus address such as `unix:path=/run/user/1000/bus,guid=…` leads. */
function socketPath(address) {
  for (const entry of address.split(';')) {
    const [, options] = /^unix:(.*)$/.exec(entry) ?? [];
    if (options === undefined) continue;
    const o = Object.fromEntries(options.split(',').map((pair) => pair.split('=').map(decodeURIComponent)));
    if (o.path) return o.path;
    if (o.abstract) return '\0' + o.abstract;
  }
  throw new Error(`No usable address in '${address}'`);
}
function sessionAddress() {
  const { DBUS_SESSION_BUS_ADDRESS, XDG_RUNTIME_DIR } = process.env;
  return DBUS_SESSION_BUS_ADDRESS || (XDG_RUNTIME_DIR ? `unix:path=${XDG_RUNTIME_DIR}/bus` : '');
}

// ---------------------------------------------------------------- connection

const DBUS = { destination: 'org.freedesktop.DBus', path: '/org/freedesktop/DBus', interface: 'org.freedesktop.DBus' };
const escapeXml = (s) => s.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);

/** A connection. Emits `signal` with each signal that a match rule asked for, and `close`. */
class Bus extends EventEmitter {
  #socket;
  #buf = Buffer.alloc(0);
  #serial = 0;
  #calls = new Map();
  #objects = new Map();
  /** Our unique name, such as `:1.42`. */
  name = null;

  /** Connects and introduces itself. Fails, rather than waits, if no bus answers. */
  static async connect(address = sessionAddress()) {
    const bus = new Bus();
    await bus.#open(socketPath(address));
    [bus.name] = await bus.call({ ...DBUS, member: 'Hello' });
    return bus;
  }
  #open(path) {
    return new Promise((resolve, reject) => {
      const socket = (this.#socket = net.connect(path));
      const timer = setTimeout(() => socket.destroy(new Error('The bus does not answer')), 10000);
      let line = '';
      const greet = (b) => {
        line += b.toString('latin1');
        if (!line.includes('\r\n')) return;
        clearTimeout(timer);
        if (!line.startsWith('OK ')) return socket.destroy(new Error(`The bus refused us: ${line.trim()}`));
        socket.off('data', greet);
        socket.on('data', (b) => this.#receive(b));
        socket.write('BEGIN\r\n');
        resolve();
      };
      socket.on('data', greet);
      // The user id counts, which the bus sees by itself as well.
      socket.write(`\0AUTH EXTERNAL ${Buffer.from(String(process.getuid())).toString('hex')}\r\n`);
      let why;
      socket.on('error', (e) => (why = e));
      socket.on('close', () => {
        clearTimeout(timer);
        why ??= new Error('The connection to the bus is closed');
        reject(why);
        for (const call of this.#calls.values()) call.fail(why);
        this.#calls.clear();
        this.emit('close');
      });
    });
  }
  close() {
    this.#socket.destroy();
  }
  get closed() {
    return this.#socket.destroyed;
  }
  #send(m) {
    m.serial = this.#serial = (this.#serial % 0xffffffff) + 1;
    if (!this.closed) this.#socket.write(encode(m));
    return m.serial;
  }
  #receive(b) {
    this.#buf = this.#buf.length ? Buffer.concat([this.#buf, b]) : b;
    try {
      for (let next; (next = decode(this.#buf)); ) {
        this.#buf = this.#buf.subarray(next.size);
        this.#handle(next.m);
      }
    } catch (e) {
      this.#socket.destroy(e);
    }
  }
  #handle(m) {
    if (m.type === CALL) return void this.#answer(m);
    // After replies that came before it have reached their promises.
    if (m.type === SIGNAL) return void setImmediate(() => this.emit('signal', m));
    const call = this.#calls.get(m.replyTo);
    if (!call) return;
    this.#calls.delete(m.replyTo);
    if (m.type === ERROR) call.fail(new DBusError(m.error, typeof m.body[0] === 'string' ? m.body[0] : ''));
    else call.done(m.body);
  }

  /** Calls a method: `{ destination, path, interface, member, signature, body, timeout }`. */
  call({ timeout = 25000, ...m }) {
    return new Promise((resolve, reject) => {
      if (this.closed) throw new Error('The connection to the bus is closed');
      const serial = this.#send({ ...m, type: CALL });
      const timer = setTimeout(() => {
        this.#calls.delete(serial);
        reject(new DBusError('org.freedesktop.DBus.Error.NoReply', `No reply to ${m.member}`));
      }, timeout).unref();
      const end = (f) => (v) => (clearTimeout(timer), f(v));
      this.#calls.set(serial, { done: end(resolve), fail: end(reject) });
    });
  }
  signal(path, iface, member, signature = '', body = []) {
    this.#send({ type: SIGNAL, flags: NO_REPLY, path, interface: iface, member, signature, body });
  }
  /** Asks for signals, for example `{ interface: 'a.b', member: 'C' }`. */
  match(rule) {
    const text = Object.entries({ type: 'signal', ...rule }).map(([k, v]) => `${k}='${v}'`).join(',');
    return this.call({ ...DBUS, member: 'AddMatch', signature: 's', body: [text] });
  }
  /** Takes a well-known name. False if somebody else has it. */
  async requestName(name) {
    const DO_NOT_QUEUE = 4;
    const [r] = await this.call({ ...DBUS, member: 'RequestName', signature: 'su', body: [name, DO_NOT_QUEUE] });
    return r === 1 || r === 4;
  }

  /**
   * Offers an object to others. For each interface, by name:
   * `{ methods: { Name: [in, out, function] }, properties: { Name: [type, getter] }, signals: { Name: type } }`.
   * Functions get the arguments and the message, and give a list of results or a promise of one.
   */
  export(path, interfaces) {
    this.#objects.set(path, interfaces);
  }
  /** Emits a signal of an exported object. */
  emitSignal(path, iface, member, ...body) {
    this.signal(path, iface, member, this.#objects.get(path)[iface].signals[member], body);
  }
  #standard(path) {
    const own = this.#objects.get(path) ?? {};
    const property = (iface, name) => {
      const p = own[iface]?.properties?.[name];
      if (!p) throw new DBusError('org.freedesktop.DBus.Error.UnknownProperty', `No property ${iface}.${name}`);
      return new Variant(p[0], p[1]());
    };
    return {
      'org.freedesktop.DBus.Properties': {
        methods: {
          Get: ['ss', 'v', (iface, name) => [property(iface, name)]],
          GetAll: ['s', 'a{sv}', (iface) => [Object.keys(own[iface]?.properties ?? {}).map((k) => [k, property(iface, k)])]],
          Set: ['ssv', '', () => {
            throw new DBusError('org.freedesktop.DBus.Error.PropertyReadOnly', 'Read-only');
          }],
        },
        signals: { PropertiesChanged: 'sa{sv}as' },
      },
      'org.freedesktop.DBus.Introspectable': { methods: { Introspect: ['', 's', () => [this.#describe(path)]] } },
      'org.freedesktop.DBus.Peer': { methods: { Ping: ['', '', () => []] } },
    };
  }
  #describe(path) {
    const args = (signature, extra = '') => {
      let out = '';
      const show = (t) => (typeof t === 'string' ? t : t.array ? 'a' + show(t.array) : t.dict ? `{${t.fields.map(show).join('')}}` : `(${t.fields.map(show).join('')})`);
      for (const t of parse(signature)) out += `<arg type="${show(t)}"${extra}/>`;
      return out;
    };
    let xml = '<node>';
    for (const [name, { methods = {}, properties = {}, signals = {} }] of Object.entries({ ...this.#objects.get(path), ...this.#standard(path) })) {
      xml += `<interface name="${name}">`;
      for (const [k, [input, output]] of Object.entries(methods)) xml += `<method name="${k}">${args(input, ' direction="in"')}${args(output, ' direction="out"')}</method>`;
      for (const [k, [type]] of Object.entries(properties)) xml += `<property name="${k}" type="${type}" access="read"/>`;
      for (const [k, type] of Object.entries(signals)) xml += `<signal name="${k}">${args(type)}</signal>`;
      xml += '</interface>';
    }
    // Hosts find our objects by walking down from the root.
    const below = new Set();
    const base = path === '/' ? '/' : path + '/';
    for (const p of this.#objects.keys()) if (p.startsWith(base) && p !== path) below.add(p.slice(base.length).split('/')[0]);
    for (const child of below) xml += `<node name="${escapeXml(child)}"/>`;
    return xml + '</node>';
  }
  async #answer(m) {
    try {
      const own = this.#objects.get(m.path);
      const all = { ...own, ...this.#standard(m.path) };
      const found = m.interface ? all[m.interface] : Object.values(all).find((i) => i.methods && Object.hasOwn(i.methods, m.member));
      if (!found) throw new DBusError(own ? 'org.freedesktop.DBus.Error.UnknownInterface' : 'org.freedesktop.DBus.Error.UnknownObject', `Nothing like ${m.interface} at ${m.path}`);
      if (!found.methods || !Object.hasOwn(found.methods, m.member)) throw new DBusError('org.freedesktop.DBus.Error.UnknownMethod', `No method ${m.member}`);
      const [input, signature, f] = found.methods[m.member];
      if (input !== m.signature) throw new DBusError('org.freedesktop.DBus.Error.InvalidArgs', `${m.member} takes '${input}', not '${m.signature}'`);
      const body = (await f(...m.body, m)) ?? [];
      if (!(m.flags & NO_REPLY)) this.#send({ type: REPLY, signature, body, flags: NO_REPLY, destination: m.sender, replyTo: m.serial });
    } catch (e) {
      if (m.flags & NO_REPLY) return;
      this.#send({ type: ERROR, flags: NO_REPLY, destination: m.sender, replyTo: m.serial, error: e.dbusName ?? 'org.freedesktop.DBus.Error.Failed', signature: 's', body: [String(e.message)] });
    }
  }
}

module.exports = { Bus, Variant, DBusError, DBUS, encode, decode };
