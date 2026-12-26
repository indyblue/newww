'use strict';
const process = require('process');
const n = native('zlib');
const { Transform } = require('stream');
const { codedError, invalidArgType, outOfRange, checkFunction, checkInteger } = require('internal/errors');
const { Buffer } = require('buffer');
const constants = Object.freeze({
  Z_NO_FLUSH: 0, Z_PARTIAL_FLUSH: 1, Z_SYNC_FLUSH: 2, Z_FULL_FLUSH: 3, Z_FINISH: 4, Z_BLOCK: 5, Z_OK: 0, Z_STREAM_END: 1, Z_NEED_DICT: 2, Z_ERRNO: -1, Z_STREAM_ERROR: -2, Z_DATA_ERROR: -3, Z_MEM_ERROR: -4, Z_BUF_ERROR: -5, Z_VERSION_ERROR: -6,
  Z_NO_COMPRESSION: 0, Z_BEST_SPEED: 1, Z_BEST_COMPRESSION: 9, Z_DEFAULT_COMPRESSION: -1, Z_FILTERED: 1, Z_HUFFMAN_ONLY: 2, Z_RLE: 3, Z_FIXED: 4, Z_DEFAULT_STRATEGY: 0,
  DEFLATE: 1, INFLATE: 2, GZIP: 3, GUNZIP: 4, DEFLATERAW: 5, INFLATERAW: 6, UNZIP: 7, BROTLI_DECODE: 8, BROTLI_ENCODE: 9,
  Z_MIN_WINDOWBITS: 8, Z_MAX_WINDOWBITS: 15, Z_DEFAULT_WINDOWBITS: 15, Z_MIN_CHUNK: 64, Z_MAX_CHUNK: Infinity, Z_DEFAULT_CHUNK: 16384, Z_MIN_MEMLEVEL: 1, Z_MAX_MEMLEVEL: 9, Z_DEFAULT_MEMLEVEL: 8, Z_MIN_LEVEL: -1, Z_MAX_LEVEL: 9, Z_DEFAULT_LEVEL: -1,
  BROTLI_OPERATION_PROCESS: 0, BROTLI_OPERATION_FLUSH: 1, BROTLI_OPERATION_FINISH: 2, BROTLI_PARAM_MODE: 0, BROTLI_PARAM_QUALITY: 1, BROTLI_PARAM_LGWIN: 2, BROTLI_PARAM_SIZE_HINT: 5, BROTLI_MIN_QUALITY: 0, BROTLI_MAX_QUALITY: 11, BROTLI_DEFAULT_QUALITY: 11,
});
const adopt = (u8) => Buffer.from(u8.buffer, u8.byteOffset, u8.byteLength);
const zerror = (e) => { const [code, message] = e; return codedError(Error, code, message, { errno: code === 'Z_BUF_ERROR' ? -5 : -3 }); };
/** Checks the options, of which only the level makes a difference to the native side. */
function settings(kind, o) {
  const limited = (name, low, high, standard) => {
    const v = o?.[name];
    if (v === undefined || Number.isNaN(v)) return standard;
    if (typeof v !== 'number') throw invalidArgType(`options.${name}`, 'number', v);
    if (!Number.isFinite(v)) throw outOfRange(`options.${name}`, 'a finite number', v);
    if (!(v >= low && v <= high)) throw outOfRange(`options.${name}`, high === Infinity ? `>= ${low}` : `>= ${low} and <= ${high}`, v);
    return v;
  };
  const lastFlush = kind.startsWith('brotli') ? 2 : 5;
  limited('chunkSize', 64, Infinity);
  limited('flush', 0, lastFlush);
  // Data that was cut off is an error only with the usual way to finish.
  const finish = limited('finishFlush', 0, lastFlush, constants.Z_FINISH) === constants.Z_FINISH || lastFlush === 2 ? 2 : 1;
  const max = limited('maxOutputLength', 1, Infinity, Infinity);
  // Decoders may leave the window to the data.
  if (o?.windowBits || kind.includes('eflate') || kind === 'gzip') limited('windowBits', kind === 'gzip' ? 9 : 8, 15);
  limited('memLevel', 1, 9);
  limited('strategy', 0, 4);
  if (o?.dictionary !== undefined) {
    if (!ArrayBuffer.isView(o.dictionary) && !(o.dictionary instanceof ArrayBuffer)) throw invalidArgType('options.dictionary', ['Buffer', 'TypedArray', 'DataView', 'ArrayBuffer'], o.dictionary);
    throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', 'Dictionaries are not supported');
  }
  const level = limited('level', -1, 9, -1);
  return { level: level < 0 ? 6 : level, finish, max };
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
    this._settings = settings(kind, options);
    this._level = Number.isNaN(options?.level) ? -1 : options?.level ?? -1;
    this._strategy = options?.strategy || 0;
    this.bytesWritten = 0;
    this._total = 0;
    this.reset();
    Transform.call(this, { ...options, transform: undefined, flush: undefined, objectMode: false });
  } }[name];
  Object.setPrototypeOf(C.prototype, Transform.prototype);
  Object.setPrototypeOf(C, Transform);
  Object.assign(C.prototype, {
    _run(chunk, mode, cb) {
      this.bytesWritten += chunk.length;
      n.run(this._handle, chunk, mode, (e, out) => {
        if (e) { cb(zerror(e)); return; }
        this._total += out.length;
        if (this._total > this._settings.max) { cb(tooLarge(this._settings.max)); return; }
        cb(null, out.length ? adopt(out) : null);
      });
    },
    /** At once, without the stream. `minizlib` and so `tar` work with this. */
    _processChunk(chunk, flush, cb) {
      const mode = flush === constants.Z_NO_FLUSH ? 0 : flush === constants.Z_FINISH ? this._settings.finish : 1;
      if (cb) { this._run(chunk, mode, cb); return undefined; }
      const [e, out] = n.runSync(this._handle, input(chunk), mode);
      if (e) throw zerror(e);
      return adopt(out);
    },
    _transform(chunk, _, cb) { this._run(chunk, chunk === FLUSH ? 1 : 0, cb); },
    _flush(cb) { this._run(Buffer.alloc(0), this._settings.finish, cb); },
    flush(kind, cb) {
      if (typeof kind === 'function') cb = kind;
      this.write(FLUSH, 'buffer', () => cb?.());
    },
    params(level, strategy, cb) {
      settings(kind, { level, strategy });
      process.nextTick(() => cb?.());
    },
    close(cb) { if (cb) { if (this.closed) process.nextTick(cb); else this.once('close', cb); } this.destroy(); },
    reset() { this._handle = n.create(kind, this._settings.level); },
    _destroy(e, cb) { this._handle = null; cb(e); },
  });
  Object.defineProperty(C.prototype, '_closed', { get() { return this._handle === null; }, configurable: true });
  Object.defineProperty(C.prototype, 'bytesRead', { get() { return this.bytesWritten; }, configurable: true });
  return C;
}
const codes = Object.entries(constants).filter(([k]) => /^Z_(OK|STREAM_END|NEED_DICT|\w*ERR\w*)$/.test(k));
const api = module.exports = { constants };
Object.defineProperty(api, 'codes', { enumerable: true, value: Object.freeze(Object.fromEntries([...codes, ...codes.map(([k, v]) => [v, k])])) });
for (const k of Object.keys(constants)) if (k.startsWith('Z_')) api[k] = constants[k];
for (const [name, fn, kind] of [['Deflate', 'deflate', 'deflate'], ['Inflate', 'inflate', 'inflate'], ['Gzip', 'gzip', 'gzip'], ['Gunzip', 'gunzip', 'gunzip'], ['DeflateRaw', 'deflateRaw', 'deflateRaw'], ['InflateRaw', 'inflateRaw', 'inflateRaw'], ['Unzip', 'unzip', 'unzip'], ['BrotliDecompress', 'brotliDecompress', 'brotliDecompress']]) {
  const C = api[name] = streamClass(name, kind);
  api[`create${name}`] = (options) => new C(options);
  const run = (b, o, cb) => {
    const { level, finish, max } = settings(kind, o), h = n.create(kind, level);
    const give = (e, out) => {
      if (e) throw zerror(e);
      if (out.length > max) throw tooLarge(max);
      return o?.info ? { buffer: adopt(out), engine: Object.assign(new C(o), { bytesWritten: b.length }) } : adopt(out);
    };
    b = input(b);
    if (!cb) return give(...n.runSync(h, b, finish));
    n.run(h, b, finish, (e, out) => { let r; try { r = give(e, out); } catch (x) { cb(x); return; } cb(null, r); });
    return undefined;
  };
  api[fn] = (b, o, cb) => { if (typeof o === 'function') { cb = o; o = undefined; } checkFunction(cb); run(b, o, cb); };
  api[`${fn}Sync`] = (b, o) => run(b, o);
}
const missing = (what) => () => { throw codedError(Error, 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM', `${what} is not supported`); };
for (const f of ['createBrotliCompress', 'brotliCompress', 'brotliCompressSync']) api[f] = missing('Brotli compression');
// Packages prepare calls to these while loading.
for (const f of ['createZstdCompress', 'createZstdDecompress', 'zstdCompress', 'zstdCompressSync', 'zstdDecompress', 'zstdDecompressSync']) api[f] = missing('Zstandard');
api.crc32 = (data, value = 0) => {
  data = input(data);
  checkInteger(value, 'value', 0, 2 ** 32 - 1);
  return n.crc32(data, value);
};
