'use strict';
const { Buffer } = require('buffer');
const process = require('process');
const fs = require('fs');
const { Readable, Writable, finished, getDefaultHighWaterMark } = require('stream');
const { codedError, invalidArgType, outOfRange, checkBoolean, checkFunction, checkInteger } = require('internal/errors');
const { options, toPath, toFlags, toMode, kFd } = fs[Symbol.for('newww.fs')];

const range = (v, name) => { if (v !== undefined) checkInteger(v, name, 0); return v; };
/** The functions of `fs`, on a FileHandle. */
function handleFs(h) {
  const call = (f, key) => (fd, ...args) => { const cb = args.pop(); h[f](...args).then((r) => cb(null, r?.[key]), cb); };
  return { read: call('read', 'bytesRead'), write: call('write', 'bytesWritten'), writev: call('writev', 'bytesWritten'), fsync: call('sync'), close: call('close') };
}
/** What both kinds share: the descriptor, its opening and closing. */
function setup(self, path, o, flags, uses) {
  self._fs = o.fs ?? fs;
  if (o.fs) for (const f of ['open', 'close', ...uses]) checkFunction(o.fs[f], `options.fs.${f}`);
  if (o.fd == null) { self.fd = null; self.path = toPath(path); } else if (typeof o.fd === 'object' && kFd in o.fd) {
    if (o.fs) throw codedError(Error, 'ERR_METHOD_NOT_IMPLEMENTED', 'The FileHandle with fs method is not implemented');
    self._fs = handleFs(o.fd);
    self.fd = o.fd[kFd];
    o.fd.on('close', () => self.close());
  } else { checkInteger(o.fd, 'fd', 0); self.fd = o.fd; }
  self.flags = o.flags ?? flags;
  self.mode = toMode(o.mode, 0o666, 'options.mode');
  self.autoClose = o.autoClose ?? true;
  self._busy = false;
  self.start = range(o.start, 'start');
  toFlags(self.flags);
}
function open() {}
const shared = {
  open,
  _construct(cb) {
    if (this.fd !== null) { cb(); process.nextTick(() => { this.emit('ready'); }); return; }
    if (this.open !== open) { // replaced, as graceful-fs does: it opens the file and tells by an event
      const { emit } = this;
      this.emit = function (name, ...args) {
        if (name !== 'open' && name !== 'error') return emit.call(this, name, ...args);
        this.emit = emit;
        if (name === 'error') { cb(args[0]); return true; }
        cb();
        return emit.call(this, name, ...args);
      };
      this.open();
      return;
    }
    this._fs.open(this.path, this.flags, this.mode, (e, fd) => {
      if (e) { cb(e); return; }
      this.fd = fd;
      cb();
      this.emit('open', fd);
      this.emit('ready');
    });
  },
  _destroy(e, cb) {
    const close = () => {
      if (typeof this.fd === 'number' && (this.autoClose || e)) this._fs.close(this.fd, (x) => cb(e ?? x)); else cb(e);
      this.fd = null;
    };
    // A read or write that is under way still needs the file.
    if (this._busy) this.once('_idle', close); else close();
  },
};
const accessor = { get() { return this.fd === null; }, configurable: true };

function ReadStream(path, o) {
  if (!(this instanceof ReadStream)) return new ReadStream(path, o);
  o = options(o, { highWaterMark: getDefaultHighWaterMark(false), emitClose: true });
  setup(this, path, o, 'r', ['read']);
  this.end = o.end ?? Infinity;
  if (this.end !== Infinity) range(this.end, 'end');
  if (this.start !== undefined && this.start > this.end) throw outOfRange('start', `<= "end" (here: ${this.end})`, this.start);
  this.pos = this.start;
  this.bytesRead = 0;
  Readable.call(this, { ...o, autoDestroy: this.autoClose, read: undefined, destroy: undefined });
}
Object.setPrototypeOf(ReadStream.prototype, Readable.prototype);
Object.setPrototypeOf(ReadStream, Readable);
Object.assign(ReadStream.prototype, shared, {
  _read(n) {
    n = Math.min(n || 65536, this.end - (this.pos ?? this.bytesRead) + 1);
    if (n <= 0) { this.push(null); return; }
    const buf = Buffer.allocUnsafe(n);
    this._busy = true;
    this._fs.read(this.fd, buf, 0, n, this.pos, (e, got) => {
      this._busy = false;
      if (this.destroyed) { this.emit('_idle', e); return; }
      if (e) { if (this.autoClose) this.destroy(e); else this.emit('error', e); return; }
      if (this.pos !== undefined) this.pos += got;
      this.bytesRead += got;
      // A short piece does not keep the whole buffer alive.
      this.push(got === 0 ? null : got === n ? buf : Buffer.copyBytesFrom(buf, 0, got));
    });
  },
  close(cb) { if (cb) finished(this, cb); this.destroy(); },
});
Object.defineProperty(ReadStream.prototype, 'pending', accessor);

function WriteStream(path, o) {
  if (!(this instanceof WriteStream)) return new WriteStream(path, o);
  o = options(o, { emitClose: true });
  setup(this, path, o, 'w', o.fs?.write || !o.fs?.writev ? ['write'] : []);
  if (o.fs?.writev != null) checkFunction(o.fs.writev, 'options.fs.writev');
  this.pos = this.start;
  this.flush = o.flush ?? false;
  checkBoolean(this.flush, 'options.flush');
  this.bytesWritten = 0;
  if (this.start !== undefined && o.flags === undefined && this.fd === null) this.flags = 'w';
  Writable.call(this, { ...o, decodeStrings: true, autoDestroy: this.autoClose, write: undefined, destroy: undefined });
  if (o.encoding) this.setDefaultEncoding(o.encoding);
}
Object.setPrototypeOf(WriteStream.prototype, Writable.prototype);
Object.setPrototypeOf(WriteStream, Writable);
Object.assign(WriteStream.prototype, shared, {
  _write(data, enc, cb) {
    if (!(data instanceof Uint8Array)) { cb(invalidArgType('data', ['string', 'Buffer'], data)); return; }
    this._writeAll(data, cb);
  },
  _writev(list, cb) {
    const all = list.map((x) => x.chunk);
    if (!this._fs.writev) { this._write(Buffer.concat(all), 'buffer', cb); return; }
    this._writeAll(all, cb);
  },
  /** Writes a buffer or a list of them, again for what a call left. */
  _writeAll(data, cb, idle = 0) {
    const several = Array.isArray(data);
    const done = (e, n) => {
      this._busy = false;
      if (e?.code === 'EAGAIN') { e = null; n = 0; }
      if (this.destroyed) { cb(e); this.emit('_idle', e); return; }
      if (e) { cb(e); return; }
      this.bytesWritten += n;
      if (this.pos !== undefined) this.pos += n;
      const all = several ? Buffer.concat(data) : data;
      if (n >= all.length) { cb(); return; }
      if (n === 0 && ++idle > 5) { cb(codedError(Error, 'EAGAIN', 'EAGAIN: write failed after retries', { syscall: 'write' })); return; }
      const rest = all.subarray(n);
      this._writeAll(several ? [rest] : rest, cb, n === 0 ? idle : 0);
    };
    this._busy = true;
    if (several) this._fs.writev(this.fd, data, this.pos, done); else this._fs.write(this.fd, data, 0, data.length, this.pos, done);
  },
  _final(cb) { if (this.flush && this.fd !== null) this._fs.fsync(this.fd, cb); else cb(); },
  close(cb) {
    if (cb) { if (this.closed) { process.nextTick(cb); return; } this.on('close', cb); }
    if (!this.autoClose) this.on('finish', () => this.destroy());
    this.end();
  },
});
WriteStream.prototype.destroySoon = WriteStream.prototype.end;
Object.defineProperty(WriteStream.prototype, 'pending', accessor);
module.exports = { ReadStream, WriteStream };
