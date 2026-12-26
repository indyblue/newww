// `CompressionStream` and `DecompressionStream`.
'use strict';
const n = native('zlib');
const FORMATS = { gzip: ['gzip', 'gunzip'], deflate: ['deflate', 'inflate'], 'deflate-raw': ['deflateRaw', 'inflateRaw'] };

/** The third number is 0 while there is more to come, and 2 for the end. */
function transformer(name, format, which) {
  if (!Object.hasOwn(FORMATS, format)) throw new TypeError(`Failed to construct '${name}': Unsupported compression format: '${format}'`);
  const handle = n.create(FORMATS[format][which], 6);
  const run = (c, bytes, mode) => new Promise((done, fail) => n.run(handle, bytes, mode, (e, out) => {
    if (e) return fail(new TypeError(e[1]));
    if (out.length) c.enqueue(out);
    done();
  }));
  return {
    transform(chunk, c) {
      if (chunk instanceof ArrayBuffer) chunk = new Uint8Array(chunk);
      if (!ArrayBuffer.isView(chunk)) throw new TypeError('The chunk is not an ArrayBuffer or a view of one');
      return run(c, new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength), 0);
    },
    flush: (c) => run(c, new Uint8Array(0), 2),
  };
}
class CompressionStream extends TransformStream {
  constructor(format) { super(transformer('CompressionStream', String(format), 0)); }
}
class DecompressionStream extends TransformStream {
  constructor(format) { super(transformer('DecompressionStream', String(format), 1)); }
}
module.exports = { CompressionStream, DecompressionStream };
