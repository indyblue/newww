'use strict';
const { Buffer } = require('buffer');
const s = native('stdio');
const { Writable } = require('stream');
const { readable } = require('internal/pipe');

function output(fd) {
  const isTTY = s.isTTY(fd);
  const stream = isTTY ? new (require('tty').WriteStream)(fd) : new Writable({
    decodeStrings: false,
    // Synchronous, so that nothing is lost when the process exits.
    write(chunk, enc, cb) { try { s.write(fd, typeof chunk === 'string' ? Buffer.from(chunk, enc) : chunk); } catch (e) { return cb(e); } cb(); },
  });
  stream.fd = fd;
  stream._type = isTTY ? 'tty' : 'pipe';
  stream._isStdio = true;
  // Closing the standard streams is not possible; `end` just flushes.
  stream.destroySoon = stream.destroy;
  stream._destroy = (e, cb) => cb(e);
  return stream;
}
/** Standard input. Like Node's, it only keeps the process alive while someone reads. */
function reader() {
  const stream = readable(s.stdin(), { highWaterMark: 65536 });
  stream.fd = 0;
  stream.on('pause', () => stream.unref());
  stream.on('resume', () => stream.ref());
  return stream;
}
const input = () => (s.isTTY(0) ? new (require('tty').ReadStream)(0) : reader());
module.exports = { output, input, reader };
