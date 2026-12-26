'use strict';
const n = native('zlib');
const { Transform } = require('stream');
const { codedError, invalidArgType, outOfRange, checkFunction } = require('internal/errors');
const { Buffer } = require('buffer');
const constants = {
  Z_NO_FLUSH: 0, Z_PARTIAL_FLUSH: 1, Z_SYNC_FLUSH: 2, Z_FULL_FLUSH: 3, Z_FINISH: 4, Z_BLOCK: 5, Z_OK: 0, Z_STREAM_END: 1, Z_NEED_DICT: 2, Z_ERRNO: -1, Z_STREAM_ERROR: -2, Z_DATA_ERROR: -3, Z_MEM_ERROR: -4, Z_BUF_ERROR: -5, Z_VERSION_ERROR: -6,
  Z_NO_COMPRESSION: 0, Z_BEST_SPEED: 1, Z_BEST_COMPRESSION: 9, Z_DEFAULT_COMPRESSION: -1, Z_FILTERED: 1, Z_HUFFMAN_ONLY: 2, Z_RLE: 3, Z_FIXED: 4, Z_DEFAULT_STRATEGY: 0,
  DEFLATE: 1, INFLATE: 2, GZIP: 3, GUNZIP: 4, DEFLATERAW: 5, INFLATERAW: 6, UNZIP: 7, BROTLI_DECODE: 8, BROTLI_ENCODE: 9,
  Z_MIN_WINDOWBITS: 8, Z_MAX_WINDOWBITS: 15, Z_DEFAULT_WINDOWBITS: 15, Z_MIN_CHUNK: 64, Z_MAX_CHUNK: Infinity, Z_DEFAULT_CHUNK: 16384, Z_MIN_MEMLEVEL: 1, Z_MAX_MEMLEVEL: 9, Z_DEFAULT_MEMLEVEL: 8, Z_MIN_LEVEL: -1, Z_MAX_LEVEL: 9, Z_DEFAULT_LEVEL: -1,
  BROTLI_OPERATION_PROCESS: 0, BROTLI_OPERATION_FLUSH: 1, BROTLI_OPERATION_FINISH: 2, BROTLI_PARAM_MODE: 0, BROTLI_PARAM_QUALITY: 1, BROTLI_PARAM_LGWIN: 2, BROTLI_PARAM_SIZE_HINT: 5, BROTLI_MIN_QUALITY: 0, BROTLI_MAX_QUALITY: 11, BROTLI_DEFAULT_QUALITY: 11,
};
const adopt = (u8) => Buffer.from(u8.buffer, u8.byteOffset, u8.byteLength);
const zerror = (e) => { const [code, message] = e; return codedError(Error, code, message, { errno: code === 'Z_BUF_ERROR' ? -5 : -3 }); };
function level(o) {
  const l = o?.level ?? -1;
  if (!Number.isInteger(l) || l < -1 || l > 9) throw outOfRange('options.level', '>= -1 and <= 9', l);
  return l < 0 ? 6 : l;
}
function input(b) {
  if (typeof b === 'string') return Buffer.from(b);
  if (b instanceof ArrayBuffer) return new Uint8Array(b);
  if (ArrayBuffer.isView(b)) return new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
  throw invalidArgType('buffer', ['string', 'Buffer', 'TypedArray', 'DataView', 'ArrayBuffer'], b);
}
const tooLarge = (max) => codedError(RangeError, 'ERR_BUFFER_TOO_LARGE', `Cannot create a Buffer larger than ${max} bytes`);

/** Written to ask for a flush, which so comes after everything written before. */
const FLUSH = Buffer.alloc(0);
/** Stream class for one format. The native object turns input chunks into output chunks. */
function streamClass(name, kind) {
  const C = { [name]: function (options) {
    if (!(this instanceof C)) return new C(options);
    this._h = n.create(kind, level(options));
    this._limit = options?.maxOutputLength ?? Infinity;
    this.bytesWritten = 0;
    this._total = 0;
    Transform.call(this, { ...options, transform: undefined, flush: undefined });
  } }[name];
  Object.setPrototypeOf(C.prototype, Transform.prototype);
  Object.setPrototypeOf(C, Transform);
  Object.assign(C.prototype, {
    _run(chunk, mode, cb) {
      this.bytesWritten += chunk.length;
      n.run(this._h, chunk, mode, (e, out) => {
        if (e) { cb(zerror(e)); return; }
        this._total += out.length;
        if (this._total > this._limit) { cb(tooLarge(this._limit)); return; }
        cb(null, out.length ? adopt(out) : null);
      });
    },
    _transform(chunk, _, cb) { this._run(chunk, chunk === FLUSH ? 1 : 0, cb); },
    _flush(cb) { this._run(Buffer.alloc(0), 2, cb); },
    flush(kind, cb) {
      if (typeof kind === 'function') cb = kind;
      this.write(FLUSH, 'buffer', () => cb?.());
    },
    params(l, strategy, cb) { process.nextTick(() => cb?.()); },
    close(cb) { if (cb) this.once('close', cb); this.destroy(); },
    reset() { this._h = n.create(kind, 6); },
  });
  Object.defineProperty(C.prototype, 'bytesRead', { get() { return this.bytesWritten; }, configurable: true });
  return C;
}
const api = module.exports = { constants, codes: Object.fromEntries(Object.entries(constants).filter(([k]) => /^Z_(OK|STREAM_END|NEED_DICT|\w*ERR\w*)$/.test(k))) };
for (const k of Object.keys(constants)) if (k.startsWith('Z_')) api[k] = constants[k];
for (const [name, fn, kind] of [['Deflate', 'deflate', 'deflate'], ['Inflate', 'inflate', 'inflate'], ['Gzip', 'gzip', 'gzip'], ['Gunzip', 'gunzip', 'gunzip'], ['DeflateRaw', 'deflateRaw', 'deflateRaw'], ['InflateRaw', 'inflateRaw', 'inflateRaw'], ['Unzip', 'unzip', 'unzip'], ['BrotliDecompress', 'brotliDecompress', 'brotliDecompress']]) {
  const C = api[name] = streamClass(name, kind);
  api[`create${name}`] = (options) => new C(options);
  const run = (b, o, cb) => {
    const h = n.create(kind, level(o)), max = o?.maxOutputLength ?? Infinity;
    const finish = (out) => { if (out.length > max) throw tooLarge(max); return adopt(out); };
    if (!cb) { const [e, out] = n.runSync(h, input(b), 2); if (e) throw zerror(e); return finish(out); }
    n.run(h, input(b), 2, (e, out) => { let r; try { if (e) throw zerror(e); r = finish(out); } catch (x) { cb(x); return; } cb(null, r); });
    return undefined;
  };
  api[fn] = (b, o, cb) => { if (typeof o === 'function') { cb = o; o = undefined; } checkFunction(cb); run(b, o, cb); };
  api[`${fn}Sync`] = (b, o) => run(b, o);
}
const missing = (what) => () => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', `${what} is not supported`); };
for (const f of ['createBrotliCompress', 'brotliCompress', 'brotliCompressSync']) api[f] = missing('Brotli compression');
// Packages prepare calls to these while loading.
for (const f of ['createZstdCompress', 'createZstdDecompress', 'zstdCompress', 'zstdCompressSync', 'zstdDecompress', 'zstdDecompressSync']) api[f] = missing('Zstandard');
api.crc32 = (data, value = 0) => n.crc32(input(data), value);
