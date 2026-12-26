'use strict';
// Node streams over the native pipe binding.
const { Buffer } = require('buffer');
const p = native('pipe');
const { Duplex, Readable, Writable } = require('stream');
const refs = (stream, pipe) => {
  stream._handle = pipe;
  stream[Symbol.for('newww.pipe')] = true;
  stream.ref = () => { p.setRef(pipe, true); return stream; };
  stream.unref = () => { p.setRef(pipe, false); return stream; };
  return stream;
};
const readable = (pipe, options) => refs(new Readable({
  ...options,
  read() { p.read(pipe, (e, chunk) => { if (e) this.destroy(e); else this.push(chunk && Buffer.from(chunk.buffer)); }); },
  destroy(e, cb) { p.close(pipe); cb(e); },
}), pipe);
const writable = (pipe, options) => Object.assign(refs(new Writable({
  ...options,
  write(chunk, _, cb) { p.write(pipe, chunk, cb); },
  destroy(e, cb) { p.close(pipe); cb(e); },
}), pipe), { readable: false });
/** Both directions of a socket. */
const duplex = (pipe, options) => refs(new Duplex({
  ...options,
  read() { p.read(pipe, (e, chunk) => { if (e) this.destroy(e); else this.push(chunk && Buffer.from(chunk.buffer)); }); },
  write(chunk, _, cb) { p.write(pipe, chunk, cb); },
  final(cb) { p.endWrite(pipe); cb(); },
  destroy(e, cb) { p.hangUp(pipe); p.close(pipe); cb(e); },
}), pipe);
module.exports = { duplex, readable, writable };
