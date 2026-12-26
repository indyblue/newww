'use strict';
// Node streams over the native pipe binding.
const p = native('pipe');
const { Readable, Writable } = require('stream');
const refs = (stream, pipe) => {
  stream._handle = pipe;
  stream.ref = () => { p.setRef(pipe, true); return stream; };
  stream.unref = () => { p.setRef(pipe, false); return stream; };
  return stream;
};
const readable = (pipe, options) => refs(new Readable({
  ...options,
  read() { p.read(pipe, (e, chunk) => { if (e) this.destroy(e); else this.push(chunk && Buffer.from(chunk.buffer)); }); },
  destroy(e, cb) { p.close(pipe); cb(e); },
}), pipe);
const writable = (pipe, options) => refs(new Writable({
  ...options,
  write(chunk, _, cb) { p.write(pipe, chunk, cb); },
  destroy(e, cb) { p.close(pipe); cb(e); },
}), pipe);
module.exports = { readable, writable };
