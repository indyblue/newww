'use strict';
const { Buffer } = require('buffer');
const fs = require('fs');
const { ops, runPromise, cp, toPath, options, dirOptions, kFd } = fs[Symbol.for('newww.fs')];
const { codedError, AbortError, checkInteger, checkObject, checkOneOf } = require('internal/errors');
const EventEmitter = require('events');

const api = module.exports = { constants: fs.constants, cp };
for (const name of ['access', 'chmod', 'chown', 'copyFile', 'lchown', 'link', 'lstat', 'lutimes', 'mkdir', 'mkdtemp', 'readFile', 'readdir', 'readlink', 'realpath', 'rename', 'rm', 'rmdir', 'stat', 'statfs', 'symlink', 'truncate', 'unlink', 'utimes']) {
  api[name] = { async [name](...args) { return runPromise(ops[name](...args)); } }[name];
}
api.writeFile = async function writeFile(p, data, o) {
  if (data !== null && typeof data === 'object' && !ArrayBuffer.isView(data) && (data[Symbol.asyncIterator] || data[Symbol.iterator])) {
    o = options(o);
    const own = !(p instanceof FileHandle), h = own ? await api.open(p, o.flag ?? 'w', o.mode) : p;
    try {
      const check = () => { if (o.signal?.aborted) throw new AbortError(undefined, { cause: o.signal.reason }); };
      for await (const chunk of data) {
        check();
        await h.write(typeof chunk === 'string' ? Buffer.from(chunk, o.encoding ?? 'utf8') : chunk);
      }
      check();
    } finally { if (own) await h.close(); }
    return;
  }
  await runPromise(ops.writeFile(p, data, o));
};
api.appendFile = async function appendFile(p, data, o) { return api.writeFile(p, data, options(o, { flag: 'a' })); };
api.opendir = async (p, o) => new (fs.Dir)(toPath(p), await api.readdir(p, dirOptions(o)));
api.mkdtempDisposable = async (prefix, o) => {
  const path = await api.mkdtemp(prefix, o), full = require('path').resolve(path);
  const remove = () => api.rm(full, { recursive: true, force: true });
  return { __proto__: null, path, remove, [Symbol.asyncDispose]: remove };
};
api.glob = (pattern, o) => require('internal/glob').glob(pattern, o);
api.watch = async function* (p, o) {
  if (o !== undefined) checkObject(o, 'options');
  if (o?.maxQueue !== undefined) checkInteger(o.maxQueue, 'options.maxQueue');
  if (o?.overflow !== undefined) checkOneOf(o.overflow, 'options.overflow', ['ignore', 'error']);
  const w = fs.watch(p, o);
  try { for await (const [eventType, filename] of EventEmitter.on(w, 'change', { signal: o?.signal, close: ['close'] })) yield { eventType, filename }; } finally { w.close(); }
};

class FileHandle extends EventEmitter {
  #fd; #closing;
  constructor(fd) { super(); this.#fd = fd; }
  get fd() { return this.#fd; }
  get [kFd]() {
    if (this.#fd === -1) throw codedError(Error, 'EBADF', 'file closed', { syscall: 'write', errno: -9 });
    return this.#fd;
  }
  close() {
    if (this.#fd === -1) return this.#closing ?? Promise.resolve();
    const fd = this.#fd;
    this.#fd = -1;
    this.emit('close');
    return (this.#closing = runPromise(ops.close(fd)));
  }
  async read(...args) { return runPromise(ops.read(this, ...args)); }
  async write(...args) { return runPromise(ops.write(this, ...args)); }
  async readv(...args) { return runPromise(ops.readv(this, ...args)); }
  async writev(...args) { return runPromise(ops.writev(this, ...args)); }
  readFile(o) { return api.readFile(this, o); }
  writeFile(data, o) { return api.writeFile(this, data, o); }
  appendFile(data, o) { return api.writeFile(this, data, o); }
  async stat(o) { return runPromise(ops.fstat(this, o)); }
  async truncate(len) { return runPromise(ops.ftruncate(this, len)); }
  async sync() { return runPromise(ops.fsync(this)); }
  async datasync() { return runPromise(ops.fdatasync(this)); }
  async chmod(mode) { return runPromise(ops.fchmod(this, mode)); }
  async chown(u, g) { return runPromise(ops.fchown(this, u, g)); }
  async utimes(a, m) { return runPromise(ops.futimes(this, a, m)); }
  createReadStream(o) { return new fs.ReadStream('', { ...options(o), fd: this }); }
  createWriteStream(o) { return new fs.WriteStream('', { ...options(o), fd: this }); }
  readLines(o) { return require('readline').createInterface({ input: this.createReadStream(o), crlfDelay: Infinity }); }
  readableWebStream() { return require('stream').Readable.toWeb(this.createReadStream()); }
  [Symbol.asyncDispose]() { return this.close(); }
}
api.open = async (p, flags, mode) => new FileHandle(await runPromise(ops.open(p, flags, mode)));
