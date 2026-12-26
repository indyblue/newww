'use strict';
const { Buffer } = require('buffer');
const process = require('process');
const s = native('stdio');
const { Writable, Readable } = require('stream');
function WriteStream(fd) {
  if (!(this instanceof WriteStream)) return new WriteStream(fd);
  Writable.call(this, { decodeStrings: false });
  this.fd = fd;
  this.isTTY = true;
  [this.columns, this.rows] = s.windowSize(fd);
  // Follows the window while someone listens; `SIGWINCH` alone does not hold the process.
  const onResize = () => {
    const [c, r] = s.windowSize(fd);
    if (c !== this.columns || r !== this.rows) { this.columns = c; this.rows = r; this.emit('resize'); }
  };
  this.on('newListener', (ev) => { if (ev === 'resize' && this.listenerCount('resize') === 0) process.on('SIGWINCH', onResize); });
  this.on('removeListener', (ev) => { if (ev === 'resize' && this.listenerCount('resize') === 0) process.off('SIGWINCH', onResize); });
}
Object.setPrototypeOf(WriteStream.prototype, Writable.prototype);
Object.setPrototypeOf(WriteStream, Writable);
Object.assign(WriteStream.prototype, {
  _write(chunk, enc, cb) { try { s.write(this.fd, typeof chunk === 'string' ? Buffer.from(chunk, enc) : chunk); } catch (e) { return cb(e); } cb(); },
  getWindowSize() { return [this.columns, this.rows]; },
  getColorDepth(env = process.env) {
    if (env.NO_COLOR || env.NODE_DISABLE_COLORS || env.TERM === 'dumb') return 1;
    if (/truecolor|24bit/.test(env.COLORTERM ?? '')) return 24;
    return /256/.test(env.TERM ?? '') ? 8 : 4;
  },
  hasColors(n = 16, env) { if (typeof n === 'object') { env = n; n = 16; } return n <= 2 ** this.getColorDepth(env); },
  cursorTo(x, y, cb) { return require('readline').cursorTo(this, x, y, cb); },
  moveCursor(x, y, cb) { return require('readline').moveCursor(this, x, y, cb); },
  clearLine(d, cb) { return require('readline').clearLine(this, d, cb); },
  clearScreenDown(cb) { return require('readline').clearScreenDown(this, cb); },
});
function ReadStream(fd) {
  const r = require('internal/stdio').reader();
  Object.setPrototypeOf(r, ReadStream.prototype);
  r.fd = fd;
  r.isTTY = true;
  r.isRaw = false;
  return r;
}
Object.setPrototypeOf(ReadStream.prototype, Readable.prototype);
ReadStream.prototype.setRawMode = function (on) { s.setRawMode(!!on); this.isRaw = !!on; return this; };
module.exports = { WriteStream, ReadStream, isatty: (fd) => Number.isInteger(fd) && fd >= 0 && s.isTTY(fd) };
