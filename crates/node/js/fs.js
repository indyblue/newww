'use strict';
const process = require('process');
const n = native('fs');
const {
  codedError, invalidArgType, invalidArgValue, outOfRange, checkBoolean, checkFunction, checkInteger, checkObject, checkOneOf, checkSignal, AbortError, invalidThis,
} = require('internal/errors');
const { Buffer } = require('buffer');
const kFd = Symbol.for('newww.fs.fd');

const mac = native('os').platform === 'darwin';
const constants = {
  __proto__: null, UV_FS_SYMLINK_DIR: 1, UV_FS_SYMLINK_JUNCTION: 2, O_RDONLY: 0, O_WRONLY: 1, O_RDWR: 2,
  UV_DIRENT_UNKNOWN: 0, UV_DIRENT_FILE: 1, UV_DIRENT_DIR: 2, UV_DIRENT_LINK: 3, UV_DIRENT_FIFO: 4, UV_DIRENT_SOCKET: 5, UV_DIRENT_CHAR: 6, UV_DIRENT_BLOCK: 7,
  S_IFMT: 61440, S_IFREG: 32768, S_IFDIR: 16384, S_IFCHR: 8192, S_IFBLK: 24576, S_IFIFO: 4096, S_IFLNK: 40960, S_IFSOCK: 49152,
  ...(mac
    ? { O_CREAT: 512, O_EXCL: 2048, O_NOCTTY: 131072, O_TRUNC: 1024, O_APPEND: 8, O_DIRECTORY: 1048576, O_NOFOLLOW: 256, O_SYNC: 128, O_DSYNC: 4194304, O_NONBLOCK: 4 }
    : { O_CREAT: 64, O_EXCL: 128, O_NOCTTY: 256, O_TRUNC: 512, O_APPEND: 1024, O_DIRECTORY: 65536, O_NOATIME: 262144, O_NOFOLLOW: 131072, O_SYNC: 1052672, O_DSYNC: 4096, O_DIRECT: 16384, O_NONBLOCK: 2048 }),
  S_IRWXU: 448, S_IRUSR: 256, S_IWUSR: 128, S_IXUSR: 64, S_IRWXG: 56, S_IRGRP: 32, S_IWGRP: 16, S_IXGRP: 8, S_IRWXO: 7, S_IROTH: 4, S_IWOTH: 2, S_IXOTH: 1,
  F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1, UV_FS_COPYFILE_EXCL: 1, COPYFILE_EXCL: 1, UV_FS_COPYFILE_FICLONE: 2, COPYFILE_FICLONE: 2, UV_FS_COPYFILE_FICLONE_FORCE: 4, COPYFILE_FICLONE_FORCE: 4,
};
const { O_RDONLY, O_WRONLY, O_RDWR, O_CREAT, O_EXCL, O_TRUNC, O_APPEND, O_SYNC } = constants;
const FLAGS = {
  r: O_RDONLY, rs: O_RDONLY | O_SYNC, 'r+': O_RDWR, 'rs+': O_RDWR | O_SYNC,
  w: O_TRUNC | O_CREAT | O_WRONLY, wx: O_TRUNC | O_CREAT | O_WRONLY | O_EXCL, 'w+': O_TRUNC | O_CREAT | O_RDWR, 'wx+': O_TRUNC | O_CREAT | O_RDWR | O_EXCL,
  a: O_APPEND | O_CREAT | O_WRONLY, ax: O_APPEND | O_CREAT | O_WRONLY | O_EXCL, as: O_APPEND | O_CREAT | O_WRONLY | O_SYNC,
  'a+': O_APPEND | O_CREAT | O_RDWR, 'ax+': O_APPEND | O_CREAT | O_RDWR | O_EXCL, 'as+': O_APPEND | O_CREAT | O_RDWR | O_SYNC,
};
Object.assign(FLAGS, { sr: FLAGS.rs, 'sr+': FLAGS['rs+'], xw: FLAGS.wx, 'xw+': FLAGS['wx+'], xa: FLAGS.ax, 'xa+': FLAGS['ax+'], sa: FLAGS.as, 'sa+': FLAGS['as+'] });

// ---------------------------------------------------------------- arguments

function toPath(p, name = 'path') {
  if (typeof p !== 'string') {
    if (p instanceof URL) p = require('url').fileURLToPath(p);
    else if (p instanceof Uint8Array) p = Buffer.from(p).toString();
    else throw invalidArgType(name, ['string', 'Buffer', 'URL'], p);
  }
  if (p.includes('\0')) throw invalidArgValue(name, p, 'must be a string, Uint8Array, or URL without null bytes');
  return p;
}
function toFlags(f, fallback = 'r') {
  f ??= fallback;
  if (typeof f === 'number') { checkInteger(f, 'flags', -(2 ** 31), 2 ** 31 - 1); return f; }
  const v = FLAGS[f];
  if (v === undefined) throw invalidArgValue('flags', f);
  return v;
}
function toMode(m, fallback, name = 'mode') {
  if (m == null && fallback !== undefined) return fallback;
  if (typeof m === 'string') { if (!/^[0-7]+$/.test(m)) throw invalidArgValue(name, m, 'must be a 32-bit unsigned integer or an octal string'); m = parseInt(m, 8); }
  checkInteger(m, name, 0, 2 ** 31 - 1);
  return m;
}
function toFd(fd) {
  if (fd !== null && typeof fd === 'object' && kFd in fd) fd = fd[kFd];
  checkInteger(fd, 'fd', 0, 2 ** 31 - 1);
  return fd;
}
const isFd = (p) => typeof p === 'number' || (p !== null && typeof p === 'object' && kFd in p);
function options(o, defaults) {
  if (typeof o === 'string') o = { encoding: o };
  else if (o == null || typeof o === 'function') o = {};
  else if (typeof o !== 'object') throw invalidArgType('options', ['string', 'Object'], o);
  const given = o;
  o = { ...defaults };
  for (const k in given) if (given[k] !== undefined) o[k] = given[k]; // inherited ones too
  if (o.encoding != null && o.encoding !== 'buffer' && !Buffer.isEncoding(o.encoding)) throw invalidArgValue('encoding', o.encoding, 'is invalid encoding');
  checkSignal(o.signal);
  return o;
}
function toBytes(data, enc = 'utf8') {
  if (typeof data === 'string') return Buffer.from(data, enc ?? 'utf8');
  if (ArrayBuffer.isView(data)) return data instanceof Uint8Array ? data : new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  throw invalidArgType('data', ['string', 'Buffer', 'TypedArray', 'DataView'], data);
}
const toTime = (t, name = 'time') => {
  if (t instanceof Date) return t.getTime() / 1000;
  const s = typeof t === 'string' ? +t : typeof t === 'bigint' ? Number(t) : t;
  if (!Number.isFinite(s)) throw invalidArgType(name, ['Date', 'Time in seconds'], t);
  return s;
};
const smallMode = (m) => { if (m == null) return 0; checkInteger(m, 'mode', 0, 7); return m; };
const toLength = (len = 0) => { checkInteger(len, 'len'); return Math.max(0, len); };
const owner = (u, g) => { checkInteger(u, 'uid', -1, 2 ** 32 - 1); checkInteger(g, 'gid', -1, 2 ** 32 - 1); return [u, g]; };
const asBuffer = (u8) => Buffer.from(u8.buffer, u8.byteOffset, u8.byteLength);
const decoder = (enc) => (enc && enc !== 'buffer' ? (b) => asBuffer(b).toString(enc) : asBuffer);
const nameDecoder = (enc) => (enc === 'buffer' ? (s) => Buffer.from(s) : enc && enc !== 'utf8' ? (s) => Buffer.from(s).toString(enc) : (s) => s);

// ---------------------------------------------------------------- results

const kinds = [['isDirectory', 16384], ['isFile', 32768], ['isBlockDevice', 24576], ['isCharacterDevice', 8192], ['isSymbolicLink', 40960], ['isFIFO', 4096], ['isSocket', 49152]];
class StatsBase {}
for (const [name, bits] of kinds) StatsBase.prototype[name] = function () { return (Number(this.mode) & 61440) === bits; };
const plain = ['dev', 'mode', 'nlink', 'uid', 'gid', 'rdev', 'blksize', 'ino', 'size', 'blocks'], times = ['atime', 'mtime', 'ctime', 'birthtime'];
class Stats extends StatsBase {
  constructor(a) {
    super();
    plain.forEach((k, i) => { this[k] = a[i]; });
    times.forEach((k, i) => { this[`${k}Ms`] = a[10 + 2 * i] * 1000 + a[11 + 2 * i] / 1e6; });
  }
}
class BigIntStats extends StatsBase {
  constructor(a) {
    super();
    plain.forEach((k, i) => { this[k] = BigInt(a[i]); });
    times.forEach((k, i) => { const ns = BigInt(a[10 + 2 * i]) * 1000000000n + BigInt(a[11 + 2 * i]); this[`${k}Ms`] = ns / 1000000n; this[`${k}Ns`] = ns; });
  }
}
// Dates are made when asked for; most callers never do.
for (const k of times) {
  Object.defineProperty(StatsBase.prototype, k, {
    enumerable: true, configurable: true,
    get() { const value = new Date(Number(this[`${k}Ms`])); Object.defineProperty(this, k, { value, writable: true, enumerable: true, configurable: true }); return value; },
    set(value) { Object.defineProperty(this, k, { value, writable: true, enumerable: true, configurable: true }); },
  });
}
class Dirent {
  #type;
  constructor(name, parentPath, type) { this.name = name; this.parentPath = parentPath; this.path = parentPath; this.#type = type; }
  isFile() { return this.#type === 1; }
  isDirectory() { return this.#type === 2; }
  isSymbolicLink() { return this.#type === 3; }
  isFIFO() { return this.#type === 4; }
  isSocket() { return this.#type === 5; }
  isCharacterDevice() { return this.#type === 6; }
  isBlockDevice() { return this.#type === 7; }
}

// ---------------------------------------------------------------- operations

// Each entry checks its arguments and returns [native operation, arguments, conversion of the
// result]. The synchronous, callback and promise functions are all made from it.
const stat = (op, arg) => (p, o) => {
  const quiet = o?.throwIfNoEntry === false;
  checkSignal(o?.signal);
  return [op, [arg(p)], (a) => (o?.bigint ? new BigIntStats(a) : new Stats(a)), quiet ? (e) => { if (e.code === 'ENOENT' || e.code === 'ENOTDIR') return undefined; throw e; } : undefined, o?.signal];
};
/** Where to write: null or anything else that is no number is "where the file is". */
const position = (p) => (p == null || typeof p === 'object' ? null : (p = Number(p), p >= 0 ? p : null));
/** Where to read; null and -1 are "where the file is". */
function readPosition(p, length) {
  if (p == null) return null;
  if (typeof p === 'bigint') {
    const max = 2n ** 63n - 1n - BigInt(length);
    if (p < -1n || p > max) throw outOfRange('position', `>= -1 && <= ${max}`, p);
  } else if (typeof p === 'number') checkInteger(p, 'position', -1);
  else throw invalidArgType('position', ['integer', 'bigint'], p);
  // One that rounds up to 2 ** 63 would be negative for the system.
  return p < 0 ? null : Math.min(Number(p), 2 ** 63 - 2 ** 32);
}
const viewOf = (b, types = ['Buffer', 'TypedArray', 'DataView']) => { if (!ArrayBuffer.isView(b)) throw invalidArgType('buffer', types, b); return new Uint8Array(b.buffer, b.byteOffset, b.byteLength); };
const viewsOf = (list) => {
  if (!Array.isArray(list) || !list.every((b) => ArrayBuffer.isView(b))) throw invalidArgType('buffers', ['ArrayBufferView[]'], list);
  return list.map((b) => viewOf(b));
};
function readArgs(fd, buffer, offset, length, pos) {
  fd = toFd(fd);
  if (buffer != null && typeof buffer === 'object' && !ArrayBuffer.isView(buffer)) ({ buffer = Buffer.alloc(16384), offset, length, position: pos } = buffer);
  else if (buffer == null) buffer = Buffer.alloc(16384);
  else if (arguments.length === 3 && offset != null) { checkObject(offset, 'options'); ({ offset, length, position: pos } = offset); }
  else if (offset !== null && typeof offset === 'object') ({ offset, length, position: pos } = offset);
  const view = viewOf(buffer);
  offset ??= 0;
  checkInteger(offset, 'offset', 0);
  length = length == null ? view.length - offset : length | 0;
  if (length !== 0 && view.length === 0) throw invalidArgValue('buffer', buffer, 'is empty and cannot be written');
  if (length < 0) throw outOfRange('length', '>= 0', length);
  if (length > view.length - offset) throw outOfRange('length', `<= ${view.length - offset}`, length);
  return ['read', [fd, length, readPosition(pos, length)], (b) => { view.set(b, offset); return { bytesRead: b.length, buffer }; }];
}
function writeArgs(fd, data, offset, length, pos) {
  fd = toFd(fd);
  // (fd, string, position, encoding)
  if (typeof data === 'string') return ['write', [fd, Buffer.from(data, String(length || 'utf8')), position(offset)], (bytesWritten) => ({ bytesWritten, buffer: data })];
  if (offset !== null && typeof offset === 'object') ({ offset, length, position: pos } = offset);
  const view = viewOf(data, ['string', 'Buffer', 'TypedArray', 'DataView']);
  offset ??= 0;
  checkInteger(offset, 'offset', 0, view.length);
  length ??= view.length - offset;
  checkInteger(length, 'length', 0, view.length - offset);
  return ['write', [fd, view.subarray(offset, offset + length), position(pos)], (bytesWritten) => ({ bytesWritten, buffer: data })];
}
let warned = false;
const ops = {
  access: (p, mode) => ['access', [toPath(p), smallMode(mode)]],
  open: (p, flags, mode) => ['open', [toPath(p), toFlags(flags), toMode(mode, 0o666)]],
  close: (fd) => ['close', [toFd(fd)]],
  read: readArgs,
  write: writeArgs,
  readv(fd, buffers, pos) {
    const views = viewsOf(buffers), total = views.reduce((s, v) => s + v.length, 0);
    return ['read', [toFd(fd), total, position(pos)], (b) => {
      let at = 0;
      for (const v of views) { const part = b.subarray(at, at + v.length); v.set(part); at += part.length; }
      return { bytesRead: b.length, buffers };
    }];
  },
  writev: (fd, buffers, pos) => ['write', [toFd(fd), Buffer.concat(viewsOf(buffers)), position(pos)], (bytesWritten) => ({ bytesWritten, buffers })],
  readFile(p, o) {
    o = options(o);
    return ['readFile', [isFd(p) ? toFd(p) : toPath(p), toFlags(o.flag)], decoder(o.encoding), (e) => {
      throw e.code === 'EFBIG' ? codedError(RangeError, 'ERR_FS_FILE_TOO_LARGE', 'File size is greater than 2 GiB') : e;
    }, o.signal];
  },
  writeFile(p, data, o) {
    o = options(o, { flush: false });
    checkBoolean(o.flush, 'options.flush');
    return ['writeFile', [isFd(p) ? toFd(p) : toPath(p), toBytes(data, o.encoding), toFlags(o.flag, 'w'), toMode(o.mode, 0o666), o.flush], undefined, undefined, o.signal];
  },
  appendFile: (p, data, o) => ops.writeFile(p, data, options(o, { flag: 'a' })),
  stat: stat('stat', (p) => toPath(p)),
  lstat: stat('lstat', (p) => toPath(p)),
  fstat: stat('fstat', toFd),
  statfs: (p, o) => ['statfs', [toPath(p)], (a) => Object.fromEntries(['type', 'bsize', 'frsize', 'blocks', 'bfree', 'bavail', 'files', 'ffree'].map((k, i) => [k, o?.bigint ? BigInt(a[i]) : a[i]]))],
  readdir(p, o) {
    o = options(o);
    p = toPath(p);
    const name = nameDecoder(o.encoding);
    if (!o.withFileTypes) return ['readdir', [p, !!o.recursive], (l) => (o.encoding ? l.map(name) : l)];
    const path = require('path');
    return ['readdirTypes', [p, !!o.recursive], ([names, types]) => names.map((x, i) => new Dirent(name(path.basename(x)), x.includes('/') ? path.join(p, path.dirname(x)) : p, types[i]))];
  },
  mkdir(p, o) {
    const own = typeof o === 'object' && o !== null, { recursive = false, mode } = own ? o : { mode: o };
    checkBoolean(recursive, 'options.recursive');
    return ['mkdir', [toPath(p), toMode(mode, 0o777, own ? 'options.mode' : 'mode'), recursive]];
  },
  mkdtemp(prefix, o) {
    const p = toPath(prefix, 'prefix');
    if (p.endsWith('X') && !warned) { warned = true; process.emitWarning('mkdtemp() templates ending with X are not portable. For details see: https://nodejs.org/api/fs.html'); }
    return ['mkdtemp', [p], nameDecoder(options(o).encoding ?? (prefix instanceof Uint8Array ? 'buffer' : undefined))];
  },
  rmdir: (p, o) => (o?.recursive ? ['rm', [toPath(p), true, false]] : ['rmdir', [toPath(p)]]),
  rm: (p, o) => ['rm', [toPath(p), !!o?.recursive, !!o?.force], undefined, (e) => {
    if (e.code !== 'EISDIR') throw e;
    throw codedError(Error, 'ERR_FS_EISDIR', `Path is a directory: rm returned EISDIR (is a directory) ${p}`, { path: p, syscall: 'rm', errno: 21 });
  }],
  unlink: (p) => ['unlink', [toPath(p)]],
  rename: (a, b) => ['rename', [toPath(a, 'oldPath'), toPath(b, 'newPath')]],
  copyFile: (a, b, mode) => ['copyFile', [toPath(a, 'src'), toPath(b, 'dest'), smallMode(mode)]],
  link: (a, b) => ['link', [toPath(a, 'existingPath'), toPath(b, 'newPath')]],
  symlink(target, p, type) {
    if (type != null) checkOneOf(type, 'type', ['dir', 'file', 'junction']);
    return ['symlink', [toPath(target, 'target'), toPath(p)]];
  },
  readlink: (p, o) => ['readlink', [toPath(p)], nameDecoder(options(o).encoding)],
  realpath: (p, o) => ['realpath', [toPath(p)], nameDecoder(options(o).encoding)],
  chmod: (p, mode) => ['chmod', [toPath(p), toMode(mode)]],
  fchmod: (fd, mode) => ['fchmod', [toFd(fd), toMode(mode)]],
  chown: (p, u, g) => ['chown', [toPath(p), ...owner(u, g)]],
  lchown: (p, u, g) => ['lchown', [toPath(p), ...owner(u, g)]],
  fchown: (fd, u, g) => ['fchown', [toFd(fd), ...owner(u, g)]],
  utimes: (p, a, m) => ['utimes', [toPath(p), toTime(a, 'atime'), toTime(m, 'mtime')]],
  lutimes: (p, a, m) => ['lutimes', [toPath(p), toTime(a, 'atime'), toTime(m, 'mtime')]],
  futimes: (fd, a, m) => ['futimes', [toFd(fd), toTime(a, 'atime'), toTime(m, 'mtime')]],
  truncate: (p, len) => (typeof p === 'number' ? ops.ftruncate(p, len) : ['truncate', [toPath(p), toLength(len)]]),
  ftruncate: (fd, len) => ['ftruncate', [toFd(fd), toLength(len)]],
  fsync: (fd) => ['fsync', [toFd(fd)]],
  fdatasync: (fd) => ['fdatasync', [toFd(fd)]],
};
/** Callbacks get these results as two arguments; synchronous calls only the first. */
const pairs = { read: ['bytesRead', 'buffer'], write: ['bytesWritten', 'buffer'], readv: ['bytesRead', 'buffers'], writev: ['bytesWritten', 'buffers'] };

const fs = module.exports = { constants, F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1 };
function runSync([op, args, map, recover]) {
  let r;
  try { r = n.sync(op, ...args); } catch (e) { if (recover) return recover(e); throw e; }
  return map ? map(r) : r;
}
function runAsync([op, args, map, recover, signal], cb) {
  if (signal?.aborted) { process.nextTick(cb, new AbortError(undefined, { cause: signal.reason })); return; }
  n.async(op, (e, r) => {
    try {
      if (e) { if (!recover) return cb(e); r = recover(e); } else if (signal?.aborted) return cb(new AbortError(undefined, { cause: signal.reason }));
      else if (map) r = map(r);
    } catch (x) { return cb(x); }
    cb(null, r);
  }, ...args);
}
const runPromise = (call) => new Promise((resolve, reject) => { runAsync(call, (e, r) => (e ? reject(e) : resolve(r))); });
const promisifyArgs = require('util').promisify.args;
for (const [name, prepare] of Object.entries(ops)) {
  const pair = pairs[name];
  fs[name] = { [name](...args) {
    let i = args.length;
    while (i > 0 && args[i - 1] === undefined) i--;
    let cb = args[i - 1];
    if (typeof cb === 'function') i--;
    const call = prepare(...args.slice(0, i));
    if (name === 'close' && args.length < 2) cb = (e) => { if (e) throw e; };
    checkFunction(cb, 'cb');
    runAsync(call, pair ? (e, r) => (e ? cb(e) : cb(null, r[pair[0]], r[pair[1]])) : call[0] === 'readdir' || call[2] ? cb : (e, r) => (e || r === undefined ? cb(e) : cb(null, r)));
  } }[name];
  if (pair) Object.defineProperty(fs[name], promisifyArgs, { value: pair });
  const sync = `${name}Sync`;
  fs[sync] = { [sync](...args) { const r = runSync(prepare(...args)); return pair ? r[pair[0]] : r; } }[sync];
}
fs.mkdtempDisposableSync = (prefix, o) => {
  const path = fs.mkdtempSync(prefix, o), full = require('path').resolve(path);
  const remove = () => fs.rmSync(full, { recursive: true, force: true });
  return { path, remove, [Symbol.dispose]: remove };
};
fs.realpath.native = fs.realpath;
fs.realpathSync.native = fs.realpathSync;
fs.existsSync = (p) => { try { return n.sync('exists', toPath(p)) === 1; } catch { return false; } };
fs.exists = (p, cb) => {
  checkFunction(cb, 'cb');
  try { p = toPath(p); } catch { process.nextTick(cb, false); return; }
  n.async('exists', (e, r) => cb(!e && r === 1), p);
};
Object.defineProperty(fs.exists, Symbol.for('nodejs.util.promisify.custom'), { value: function exists(p) { return new Promise((r) => { fs.exists(p, r); }); } });
fs.openAsBlob = async (p, o) => new Blob([await runPromise(ops.readFile(p))], o);

// ---------------------------------------------------------------- directories

class Dir {
  #path; #list; #closed = false; #busy = 0;
  constructor(path, list) {
    if (list === undefined) throw codedError(TypeError, 'ERR_MISSING_ARGS', 'The "handle" argument must be specified');
    this.#path = path;
    this.#list = list;
  }
  get path() { if (!(#path in this)) throw invalidThis('Dir'); return this.#path; }
  #check() { if (this.#closed) throw codedError(Error, 'ERR_DIR_CLOSED', 'Directory handle was closed'); }
  #next() { this.#check(); return this.#list.shift() ?? null; }
  #end() { this.#check(); this.#closed = true; }
  #sync(f) {
    this.#check();
    if (this.#busy) throw codedError(Error, 'ERR_DIR_CONCURRENT_OPERATION', 'Cannot do synchronous work on directory handle with concurrent asynchronous operations');
    return f();
  }
  #async(f, cb) {
    if (cb !== undefined) checkFunction(cb);
    this.#busy++;
    const p = (async () => { await undefined; this.#busy--; return f(); })();
    if (!cb) return p;
    p.then((v) => cb(null, v), cb);
    return undefined;
  }
  readSync() { return this.#sync(() => this.#next()); }
  read(cb) { return this.#async(() => this.#next(), cb); }
  closeSync() { return this.#sync(() => this.#end()); }
  close(cb) { return this.#async(() => this.#end(), cb); }
  async *entries() { try { for (let e; (e = this.#next());) yield e; } finally { this.#closed = true; } }
  [Symbol.asyncIterator]() { return this.entries(); }
  [Symbol.dispose]() { if (!this.#closed) this.closeSync(); }
  async [Symbol.asyncDispose]() { if (!this.#closed) await this.close(); }
}
const dirOptions = (o) => {
  if (o && 'bufferSize' in o) checkInteger(o.bufferSize, 'options.bufferSize', 1, 2 ** 32 - 1);
  return { ...options(o), withFileTypes: true };
};
fs.opendirSync = (p, o) => new Dir(toPath(p), fs.readdirSync(p, dirOptions(o)));
fs.opendir = (p, o, cb = o) => { checkFunction(cb); fs.readdir(p, dirOptions(o), (e, l) => (e ? cb(e) : cb(null, new Dir(toPath(p), l)))); };

const cpError = (code, message, why, path) => codedError(Error, code, `${message}: cp returned ${code.replace(/^ERR_FS_(CP_)?/, '')} (${why}) ${path}`, { syscall: 'cp', path });
const cpInvalid = (why, to) => cpError('ERR_FS_CP_EINVAL', 'Invalid src or dest', why, to);
const inside = (p, dir) => `${p}/`.startsWith(`${dir}/`);
function cpOptions(o) {
  if (o !== undefined) checkObject(o, 'options');
  o = { dereference: false, errorOnExist: false, force: true, preserveTimestamps: false, recursive: false, verbatimSymlinks: false, mode: 0, ...o };
  for (const k of ['dereference', 'errorOnExist', 'force', 'preserveTimestamps', 'recursive', 'verbatimSymlinks']) checkBoolean(o[k], `options.${k}`);
  smallMode(o.mode);
  if (o.filter !== undefined) checkFunction(o.filter, 'options.filter');
  if (o.dereference && o.verbatimSymlinks) throw codedError(TypeError, 'ERR_INCOMPATIBLE_OPTION_PAIR', 'Option "dereference" cannot be used in combination with option "verbatimSymlinks"');
  return o;
}
/** Copies a tree. Yields calls (and promises of the filter), so that one body serves both modes. */
function* copyTree(from, to, o, top = true) {
  if (o.filter) { const ok = o.filter(from, to); if (!(ok && typeof ok.then === 'function' ? yield { promise: ok } : ok)) return; }
  const path = require('path');
  const s = yield (o.dereference ? ops.stat : ops.lstat)(from);
  const d = yield (o.dereference ? ops.stat : ops.lstat)(to, { throwIfNoEntry: false });
  const same = (x) => x && x.ino === s.ino && x.dev === s.dev;
  if (same(d)) throw cpInvalid('src and dest cannot be the same', to);
  if (s.isDirectory()) {
    if (d && !d.isDirectory()) throw cpError('ERR_FS_CP_DIR_TO_NON_DIR', 'Cannot overwrite non-directory with directory', `cannot overwrite non-directory ${to} with directory ${from}`, to);
    // Neither below itself, nor below a link to itself.
    let into = top && inside(path.resolve(to), path.resolve(from));
    if (top) for (let p = path.dirname(path.resolve(to)); !into && p !== path.dirname(p); p = path.dirname(p)) into = same(yield ops.stat(p, { throwIfNoEntry: false }));
    if (d && top && o.errorOnExist && !o.force) throw cpError('ERR_FS_CP_EEXIST', 'Target already exists', `${to} already exists`, to);
    if (into) throw cpInvalid(`cannot copy ${from} to a subdirectory of self ${to}`, to);
    if (!o.recursive) throw cpError('ERR_FS_EISDIR', 'Recursive option not enabled, cannot copy a directory', `${from} is a directory (not copied)`, from);
    if (!d) yield ops.mkdir(to, { recursive: true });
    for (const name of yield ops.readdir(from)) yield* copyTree(path.join(from, name), path.join(to, name), o, false);
    if (!d) yield ops.chmod(to, s.mode & 0o7777);
  } else {
    if (d?.isDirectory()) throw cpError('ERR_FS_CP_NON_DIR_TO_DIR', 'Cannot overwrite directory with non-directory', `cannot overwrite directory ${to} with non-directory ${from}`, to);
    if (o.sync && !top && (s.isSocket() || s.isFIFO())) return;
    if (s.isSocket()) throw cpError('ERR_FS_CP_SOCKET', 'Cannot copy a socket file', `cannot copy a socket file: ${to}`, to);
    if (s.isFIFO()) throw cpError('ERR_FS_CP_FIFO_PIPE', 'Cannot copy a FIFO pipe', `cannot copy a FIFO pipe: ${to}`, to);
    if (!d) yield ops.mkdir(path.dirname(to), { recursive: true });
    if (s.isSymbolicLink()) {
      const link = yield ops.readlink(from), target = path.resolve(path.dirname(from), link);
      if (d?.isSymbolicLink()) {
        const old = path.resolve(path.dirname(to), yield ops.readlink(to));
        if ((yield ops.stat(from, { throwIfNoEntry: false }))?.isDirectory()) {
          if (inside(old, target)) throw cpInvalid(`cannot copy ${target} to a subdirectory of self ${old}`, to);
          if (inside(target, old)) throw cpError('ERR_FS_CP_SYMLINK_TO_SUBDIRECTORY', 'Cannot overwrite symlink in subdirectory of self', `cannot overwrite ${old} with ${target}`, to);
        }
        yield ops.unlink(to);
      }
      yield ops.symlink(o.verbatimSymlinks ? link : target, to);
      return;
    }
    if (d) {
      if (!o.force) { if (o.errorOnExist) throw cpError('ERR_FS_CP_EEXIST', 'Target already exists', `${to} already exists`, to); return; }
      yield ops.unlink(to);
    }
    yield ops.copyFile(from, to, o.mode);
  }
  if (o.preserveTimestamps) yield ops.utimes(to, s.atimeMs / 1000, s.mtimeMs / 1000);
}
fs.cpSync = (from, to, o) => {
  o = cpOptions(o);
  const it = copyTree(toPath(from, 'src'), toPath(to, 'dest'), { ...o, sync: true });
  for (let r = it.next(); !r.done;) {
    if (r.value.promise) throw codedError(TypeError, 'ERR_INVALID_RETURN_VALUE', 'Expected boolean to be returned from the "filter" function');
    let v, e;
    try { v = runSync(r.value); } catch (x) { e = { x }; }
    r = e ? it.throw(e.x) : it.next(v);
  }
};
const cp = async (from, to, o) => copyAsync(from, to, cpOptions(o));
async function copyAsync(from, to, o) {
  const it = copyTree(toPath(from, 'src'), toPath(to, 'dest'), o);
  for (let r = it.next(); !r.done;) {
    let v, e;
    try { v = await (r.value.promise ?? runPromise(r.value)); } catch (x) { e = { x }; }
    r = e ? it.throw(e.x) : it.next(v);
  }
}
fs.cp = (from, to, o, cb = o) => {
  checkFunction(cb, 'cb');
  copyAsync(toPath(from, 'src'), toPath(to, 'dest'), cpOptions(o === cb ? undefined : o)).then(() => cb(null), cb);
};

// ---------------------------------------------------------------- watching

/** Whether events of a file are not wanted: by a function, an expression, a pattern, or a list of these. */
function ignored(rule, name = 'options.ignore') {
  if (Array.isArray(rule)) { const all = rule.map((r, i) => ignored(r, `${name}[${i}]`)); return (f) => all.some((is) => is(f)); }
  if (typeof rule === 'function') return rule;
  if (rule instanceof RegExp) return (f) => { rule.lastIndex = 0; return rule.test(f); };
  if (typeof rule !== 'string') throw invalidArgType(name, ['string', 'RegExp', 'Function'], rule);
  if (rule === '') throw invalidArgValue(name, rule, 'must be a non-empty string');
  const { matches } = require('internal/glob');
  return (f) => matches(rule.includes('/') ? f : require('path').basename(f), rule, true);
}
const lazyClass = (name, make) => require('internal/lazy')(fs, name, make);
lazyClass('FSWatcher', () => {
  const EventEmitter = require('events');
  return class FSWatcher extends EventEmitter {
    #id; #path; #timer;
    constructor(path, { recursive = false, persistent = true, encoding, signal, ignore } = {}) {
      super();
      checkBoolean(persistent, 'options.persistent');
      checkBoolean(recursive, 'options.recursive');
      this.#path = path;
      const skip = ignore == null ? () => false : ignored(ignore);
      const name = nameDecoder(encoding), notify = (event, file) => { if (!skip(file)) this.emit('change', event, name(file)); };
      this.#id = n.watch(path, recursive, notify);
      if (this.#id === undefined) this.#poll(notify);
      // Something has to keep the loop alive: a timer that never matters.
      this.#timer ??= setInterval(() => {}, 2 ** 30);
      if (!persistent) this.unref();
      if (signal?.aborted) process.nextTick(() => this.close());
      else signal?.addEventListener('abort', () => this.close(), { once: true });
    }
    #poll(notify) {
      const snapshot = () => { try { return new Map((fs.statSync(this.#path).isDirectory() ? fs.readdirSync(this.#path) : ['.']).map((f) => [f, fs.statSync(`${this.#path}/${f}`.replace(/\/\.$/, ''), { throwIfNoEntry: false })?.mtimeMs])); } catch { return new Map(); } };
      let old = snapshot();
      this.#timer = setInterval(() => {
        const now = snapshot();
        for (const k of new Set([...old.keys(), ...now.keys()])) if (old.get(k) !== now.get(k)) notify(old.has(k) && now.has(k) ? 'change' : 'rename', k === '.' ? require('path').basename(this.#path) : k);
        old = now;
      }, 500);
    }
    close() {
      if (!this.#timer) return;
      clearInterval(this.#timer);
      this.#timer = null;
      if (this.#id !== undefined) n.unwatch(this.#id);
      process.nextTick(() => this.emit('close'));
    }
    ref() { this.#timer?.ref?.(); return this; }
    unref() { this.#timer?.unref?.(); return this; }
  };
});
fs.watch = (p, o, listener = o) => {
  const w = new fs.FSWatcher(toPath(p), options(o));
  if (typeof listener === 'function') w.on('change', listener);
  return w;
};
const statWatchers = new Map();
fs.watchFile = (p, o, listener = o) => {
  checkFunction(listener, 'listener');
  p = require('path').resolve(toPath(p));
  const { interval = 5007, persistent = true, bigint = false } = typeof o === 'object' ? o : {};
  let w = statWatchers.get(p);
  if (!w) {
    w = new (require('events'))();
    const read = () => fs.statSync(p, { bigint, throwIfNoEntry: false }) ?? new (bigint ? BigIntStats : Stats)(new Array(18).fill(0));
    let old = read();
    w.timer = setInterval(() => { const now = read(); if (now.mtimeMs !== old.mtimeMs || now.size !== old.size || now.ino !== old.ino) { const prev = old; old = now; w.emit('change', now, prev); } }, interval);
    if (!persistent) w.timer.unref?.();
    w.ref = () => { w.timer.ref(); return w; };
    w.unref = () => { w.timer.unref(); return w; };
    w.stop = () => { clearInterval(w.timer); statWatchers.delete(p); process.nextTick(() => w.emit('stop')); };
    statWatchers.set(p, w);
  }
  w.on('change', listener);
  return w;
};
fs.unwatchFile = (p, listener) => {
  p = require('path').resolve(toPath(p));
  const w = statWatchers.get(p);
  if (!w) return;
  if (listener) w.off('change', listener); else w.removeAllListeners('change');
  if (w.listenerCount('change') === 0) w.stop();
};
fs.glob = (pattern, o, cb = o) => { (async () => { const out = []; for await (const f of fs.promises.glob(pattern, typeof o === 'function' ? {} : o)) out.push(f); return out; })().then((l) => cb(null, l), cb); };
fs.globSync = (pattern, o) => require('internal/glob').globSync(pattern, o);

// ---------------------------------------------------------------- streams, promises

for (const name of ['ReadStream', 'WriteStream']) lazyClass(name, () => require('internal/fs_streams')[name]);
Object.defineProperties(fs, { FileReadStream: { get: () => fs.ReadStream, configurable: true }, FileWriteStream: { get: () => fs.WriteStream, configurable: true } });
// Some call these with `new`.
fs.createReadStream = function createReadStream(p, o) { return new fs.ReadStream(p, o); };
fs.createWriteStream = function createWriteStream(p, o) { return new fs.WriteStream(p, o); };
Object.assign(fs, { Stats, BigIntStats, Dirent, Dir, _toUnixTimestamp: toTime });
Object.defineProperty(fs, 'promises', { enumerable: true, configurable: true, get: () => require('fs/promises') });
// For the other files of this module.
Object.defineProperty(fs, Symbol.for('newww.fs'), { value: { ops, runPromise, cp, toPath, toFd, toFlags, toMode, options, dirOptions, kFd } });
