'use strict';
const fs = require('fs');
const { Readable, Writable, finished } = require('stream');
const { invalidArgType, outOfRange, checkInteger } = require('internal/errors');
const { options, toPath, toFlags, kFd } = fs[Symbol.for('newww.fs')];

const range = (v, name) => { if (v !== undefined) checkInteger(v, name, 0); return v; };
/** What both kinds share: the descriptor, its opening and closing. */
function setup(self, path, o, flags) {
  self._handle = null;
  if (o.fd == null) { self.fd = null; self.path = toPath(path); }
  else if (typeof o.fd === 'object') { self._handle = o.fd; self.fd = o.fd[kFd]; o.fd.on('close', () => self.close()); }
  else { checkInteger(o.fd, 'fd', 0); self.fd = o.fd; }
  self.flags = o.flags ?? flags;
  self.mode = o.mode ?? 0o666;
  self.autoClose = o.autoClose ?? true;
  self._fs = o.fs ?? fs;
  self._busy = false;
  self.start = range(o.start, 'start');
  toFlags(self.flags);
}
const shared = {
  _construct(cb) {
    if (this.fd !== null) { cb(); process.nextTick(() => { this.emit('ready'); }); return; }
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
      const { fd, _handle } = this;
      this.fd = null;
      if (fd === null || (!this.autoClose && !e)) { cb(e); return; }
      if (_handle) _handle.close().then(() => cb(e), (x) => cb(e ?? x));
      else this._fs.close(fd, (x) => cb(e ?? x));
    };
    // A read or write that is under way still needs the file.
    if (this._busy) this.once('_idle', close); else close();
  },
};
const accessor = { get() { return this.fd === null; }, configurable: true };

function ReadStream(path, o) {
  if (!(this instanceof ReadStream)) return new ReadStream(path, o);
  o = options(o, { highWaterMark: 65536, emitClose: true });
  setup(this, path, o, 'r');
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
    n = Math.min(n, this.end - (this.pos ?? this.bytesRead) + 1);
    if (n <= 0) { this.push(null); return; }
    const buf = Buffer.allocUnsafe(n);
    this._busy = true;
    this._fs.read(this.fd, buf, 0, n, this.pos, (e, got) => {
      this._busy = false;
      if (this.destroyed) { this.emit('_idle', e); return; }
      if (e) { this.destroy(e); return; }
      if (this.pos !== undefined) this.pos += got;
      this.bytesRead += got;
      this.push(got > 0 ? buf.subarray(0, got) : null);
    });
  },
  close(cb) { if (cb) finished(this, cb); this.destroy(); },
});
Object.defineProperty(ReadStream.prototype, 'pending', accessor);

function WriteStream(path, o) {
  if (!(this instanceof WriteStream)) return new WriteStream(path, o);
  o = options(o, { emitClose: true });
  setup(this, path, o, 'w');
  this.pos = this.start;
  this.flush = o.flush ?? false;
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
    this._busy = true;
    this._fs.write(this.fd, data, 0, data.length, this.pos, (e, n) => {
      this._busy = false;
      if (this.destroyed) { cb(e); this.emit('_idle', e); return; }
      if (e) { cb(e); return; }
      this.bytesWritten += n;
      if (this.pos !== undefined) this.pos += n;
      cb();
    });
  },
  _writev(list, cb) { this._write(Buffer.concat(list.map((x) => x.chunk)), 'buffer', cb); },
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
