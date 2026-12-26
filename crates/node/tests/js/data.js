const test = require('./fixtures/harness.js');
const assert = require('assert'), crypto = require('crypto'), zlib = require('zlib'), util = require('util'), fs = require('fs');
const { Readable, Writable, Transform, Duplex, PassThrough, pipeline, finished } = require('stream');
const sp = require('stream/promises');
const tick = () => new Promise((r) => setImmediate(r));

test('readable', async () => {
  const r = new Readable({ read() {} }), log = [];
  r.push('a'); r.push('b'); r.push(null);
  r.on('readable', () => { let c; while ((c = r.read()) !== null) log.push(c.toString()); });
  await new Promise((d) => r.on('end', d));
  assert.strictEqual(log.join(''), 'ab');
  const p = new Readable({ read() {} });
  p.push('hello');
  assert.strictEqual(p.read(2).toString(), 'he');
  p.unshift('HE');
  assert.strictEqual(p.read().toString(), 'HEllo');
  assert.deepStrictEqual(await Readable.from([1, 2, 3, 4]).filter((x) => x % 2).map(async (x) => x * 10).toArray(), [10, 30]);
  await assert.rejects(Readable.from((async function* () { yield 1; throw new Error('gen'); })()).toArray(), /gen/);
  const e = new Readable({ read() { this.destroy(new Error('bad')); } });
  await assert.rejects(async () => { for await (const _ of e); }, /bad/);
  const early = new Readable({ read() { this.push('x'); } });
  for await (const _ of early) break;
  assert.ok(early.destroyed);
});
test('streams of bytes fill the buffers of their reader', async () => {
  const reader = new Response('hello').body.getReader({ mode: 'byob' });
  const text = async (n) => { const { value, done } = await reader.read(new Uint8Array(new ArrayBuffer(n + 1), 1)); return [Buffer.from(value).toString(), value.byteOffset, done]; };
  assert.deepStrictEqual([await text(3), await text(3), await text(3)], [['hel', 1, false], ['lo', 1, false], ['', 1, true]]);
  const words = new ReadableStream({ type: 'bytes', start(c) { c.enqueue(new Uint8Array([1, 0, 2, 0])); } }).getReader({ mode: 'byob' });
  const given = new Uint16Array(4), { value } = await words.read(given);
  assert.deepStrictEqual([value, given.byteLength], [new Uint16Array([1, 2]), 0]);
});
test('writable', async () => {
  const log = [];
  const w = new Writable({ highWaterMark: 3, write(c, enc, cb) { log.push(c.toString()); setImmediate(cb); }, final(cb) { log.push('final'); cb(); } });
  assert.strictEqual(w.write('ab'), true);
  assert.strictEqual(w.write('cd'), false);
  assert.ok(w.writableNeedDrain);
  await new Promise((r) => w.on('drain', r));
  w.end('e', () => log.push('cb'));
  await new Promise((r) => w.on('close', r));
  assert.deepStrictEqual(log, ['ab', 'cd', 'e', 'final', 'cb']);
  const err = new Promise((r) => w.once('error', r));
  w.write('late');
  assert.strictEqual(w.writableFinished, true);
  void err;
  const v = new Writable({ writev(l, cb) { log.push(l.length); cb(); } });
  v.cork(); v.write('1'); v.write('2'); v.uncork();
  await tick();
  assert.strictEqual(log.at(-1), 2);
  const bad = new Writable({ write(c, e, cb) { cb(new Error('nope')); } });
  bad.write('x');
  assert.strictEqual((await new Promise((r) => bad.on('error', r))).message, 'nope');
});
test('pipe with back pressure', async () => {
  let made = 0, taken = 0, most = 0;
  const src = new Readable({ highWaterMark: 1000, read() { if (made >= 50) this.push(null); else { made++; most = Math.max(most, made - taken); this.push(Buffer.alloc(500)); } } });
  const dst = new Writable({ highWaterMark: 1000, write(c, e, cb) { taken++; setTimeout(cb, 0); } });
  await new Promise((r) => src.pipe(dst).on('finish', r));
  assert.strictEqual(taken, 50);
  assert.ok(most < 12, `read ahead by ${most}`);
});
test('transform, pipeline and finished', async () => {
  const up = () => new Transform({ transform(c, e, cb) { cb(null, c.toString().toUpperCase()); }, flush(cb) { cb(null, '!'); } });
  const out = [];
  await sp.pipeline(Readable.from(['a', 'b']), up(), async function* (s) { for await (const c of s) yield `<${c}>`; }, new Writable({ write(c, e, cb) { out.push(c.toString()); cb(); } }));
  assert.strictEqual(out.join('').replace(/[<>]/g, ''), 'AB!');
  assert.strictEqual(await sp.pipeline(Readable.from(['x', 'y']), async (s) => { let r = ''; for await (const c of s) r += c; return r; }), 'xy');
  const src = new PassThrough(), dst = new PassThrough();
  const failed = new Promise((r) => pipeline(src, dst, r));
  src.destroy(new Error('cut'));
  assert.strictEqual((await failed).message, 'cut');
  assert.ok(dst.destroyed);
  const half = new PassThrough();
  const f = new Promise((r) => finished(half, r));
  half.destroy();
  assert.strictEqual((await f).code, 'ERR_STREAM_PREMATURE_CLOSE');
  const ac = new AbortController(), p = sp.pipeline(new Readable({ read() {} }), new PassThrough(), { signal: ac.signal });
  ac.abort();
  await assert.rejects(p, { name: 'AbortError' });
});
test('duplex and web streams', async () => {
  const d = Duplex.from({ readable: Readable.from(['r']), writable: new Writable({ write(c, e, cb) { cb(); } }) });
  assert.ok(d instanceof Readable && d instanceof Writable);
  assert.strictEqual((await d.toArray()).join(), 'r');
  const web = Readable.toWeb(Readable.from(['a', 'b']));
  assert.strictEqual((await Readable.fromWeb(web).toArray()).join(''), 'ab');
  const { text, json } = require('stream/consumers');
  assert.strictEqual(await text(Readable.from(['x', 'é'])), 'xé');
  assert.deepStrictEqual(await json(Readable.from(['{"a":', '1}'])), { a: 1 });
  function Old() { Transform.call(this); }
  util.inherits(Old, Transform);
  Old.prototype._transform = function (c, e, cb) { this.push(c); cb(); };
  const o = new Old();
  o.end('old');
  assert.strictEqual((await o.toArray()).join(''), 'old');
});
test('hashes', async () => {
  assert.strictEqual(crypto.createHash('sha256').update('abc').digest('hex'), 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
  assert.strictEqual(crypto.createHash('md5').update('a').update('bc').digest('base64'), 'kAFQmDzST7DWlj99KOF/cg==');
  assert.strictEqual(crypto.createHmac('sha1', 'key').update('The quick brown fox jumps over the lazy dog').digest('hex'), 'de7c9b85b8b78aa6bc8a7a36f70a90701c9db4d9');
  const h = crypto.createHash('sha1'), copy = h.update('a').copy();
  assert.notStrictEqual(h.digest('hex'), copy.update('b').digest('hex'));
  assert.throws(() => h.update('x'), { code: 'ERR_CRYPTO_HASH_FINALIZED' });
  assert.throws(() => crypto.createHash('nope'), /Digest method not supported/);
  fs.writeFileSync('f', 'abc');
  const s = fs.createReadStream('f').pipe(crypto.createHash('sha256'));
  assert.strictEqual((await s.toArray())[0].toString('hex').slice(0, 8), 'ba7816bf');
});
test('keys, random and ciphers', async () => {
  assert.strictEqual(crypto.pbkdf2Sync('password', 'salt', 1, 20, 'sha1').toString('hex'), '0c60c80f961f0e71f3a9b524af6012062fe037a6');
  assert.strictEqual(crypto.scryptSync('', '', 16, { N: 16, r: 1, p: 1 }).toString('hex'), '77d6576238657b203b19ca42c18a0497');
  assert.strictEqual(Buffer.from(crypto.hkdfSync('sha256', Buffer.alloc(22, 0x0b), Buffer.from('000102030405060708090a0b0c', 'hex'), Buffer.from('f0f1f2f3f4f5f6f7f8f9', 'hex'), 42)).toString('hex').slice(0, 20), '3cb25f25faacd57a90434f64'.slice(0, 20));
  assert.match(crypto.randomUUID(), /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  assert.strictEqual((await util.promisify(crypto.randomBytes)(9)).length, 9);
  for (let i = 0; i < 50; i++) { const x = crypto.randomInt(3, 5); assert.ok(x === 3 || x === 4); }
  assert.ok(crypto.timingSafeEqual(Buffer.from('a'), Buffer.from('a')));
  assert.throws(() => crypto.timingSafeEqual(Buffer.from('a'), Buffer.from('ab')), { code: 'ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH' });
  const key = Buffer.alloc(32, 7), iv = Buffer.alloc(16, 1);
  for (const alg of ['aes-256-cbc', 'aes-256-ctr']) {
    const c = crypto.createCipheriv(alg, key, iv), enc = c.update('some secret text', 'utf8', 'hex') + c.final('hex');
    const d = crypto.createDecipheriv(alg, key, iv);
    assert.strictEqual(d.update(enc, 'hex', 'utf8') + d.final('utf8'), 'some secret text');
  }
  const g = crypto.createCipheriv('aes-256-gcm', key, iv.subarray(0, 12)).setAAD(Buffer.from('aad'));
  const enc = Buffer.concat([g.update('gcm!'), g.final()]), tag = g.getAuthTag();
  const open = (t) => { const d = crypto.createDecipheriv('aes-256-gcm', key, iv.subarray(0, 12)).setAAD(Buffer.from('aad')).setAuthTag(t); return d.update(enc, null, 'utf8') + d.final('utf8'); };
  assert.strictEqual(open(tag), 'gcm!');
  assert.throws(() => open(Buffer.alloc(16)), /unable to authenticate/);
  assert.throws(() => open(Buffer.alloc(3)), { code: 'ERR_CRYPTO_INVALID_AUTH_TAG' });
  // Characters may be split between two pieces.
  const text = 'ä€😀'.repeat(9), c = crypto.createCipheriv('aes-256-ctr', key, iv), d = crypto.createDecipheriv('aes-256-ctr', key, iv);
  const bytes = Buffer.concat([c.update(text), c.final()]);
  let back = '';
  for (const b of bytes) back += d.update(Buffer.of(b), null, 'utf8');
  assert.strictEqual(back + d.final('utf8'), text);
});
test('compression streams', async () => {
  const through = async (data, stream) => new Uint8Array(await new Response(new Blob([data]).stream().pipeThrough(stream)).arrayBuffer());
  for (const format of ['gzip', 'deflate', 'deflate-raw']) {
    const packed = await through('hello '.repeat(1000), new CompressionStream(format));
    assert.ok(packed.length < 200);
    assert.strictEqual(Buffer.from(await through(packed, new DecompressionStream(format))).toString(), 'hello '.repeat(1000));
  }
  assert.strictEqual(zlib.gunzipSync(await through('x', new CompressionStream('gzip'))).toString(), 'x');
  await assert.rejects(through('not packed', new DecompressionStream('gzip')), TypeError);
  assert.throws(() => new CompressionStream('zip'), TypeError);
});

test('zlib', async () => {
  const data = Buffer.from('hello zlib '.repeat(5000));
  for (const [c, d] of [['gzip', 'gunzip'], ['deflate', 'inflate'], ['deflateRaw', 'inflateRaw'], ['gzip', 'unzip'], ['deflate', 'unzip']]) {
    const z = zlib[`${c}Sync`](data);
    assert.ok(z.length < 1000);
    assert.ok(zlib[`${d}Sync`](z).equals(data));
    assert.ok((await util.promisify(zlib[d])(await util.promisify(zlib[c])(data, { level: 9 }))).equals(data));
  }
  assert.strictEqual(zlib.gunzipSync(Buffer.from('H4sIAAAAAAAAA0tMSgYAwkEkNQMAAAA=', 'base64')).toString(), 'abc');
  assert.strictEqual(zlib.brotliDecompressSync(Buffer.from('CwKAaGVsbG8D', 'base64')).toString(), 'hello');
  assert.strictEqual(zlib.gunzipSync(Buffer.concat([zlib.gzipSync('a'), zlib.gzipSync('b')])).toString(), 'ab');
  assert.strictEqual(zlib.gunzipSync(Buffer.concat([zlib.gzipSync('a'), Buffer.alloc(600)])).toString(), 'a');
  assert.throws(() => zlib.gunzipSync('not gzip at all'), { code: 'Z_DATA_ERROR', message: 'incorrect header check' });
  assert.throws(() => zlib.gunzipSync(zlib.gzipSync(data).subarray(0, 50)), { code: 'Z_BUF_ERROR', message: 'unexpected end of file' });
  assert.strictEqual(zlib.gunzipSync(zlib.gzipSync('abc').subarray(0, -8), { finishFlush: zlib.constants.Z_SYNC_FLUSH }).toString(), 'abc');
  assert.strictEqual(new zlib.Inflate()._processChunk(zlib.deflateSync('abc'), zlib.constants.Z_FINISH).toString(), 'abc');
  assert.throws(() => zlib.createGzip({ level: 10 }), { code: 'ERR_OUT_OF_RANGE' });
  assert.strictEqual(zlib.crc32('hello'), 0x3610a686);
  fs.writeFileSync('big', data);
  await sp.pipeline(fs.createReadStream('big'), zlib.createGzip(), fs.createWriteStream('big.gz'));
  const parts = [];
  await sp.pipeline(fs.createReadStream('big.gz', { highWaterMark: 37 }), zlib.createGunzip(), async (s) => { for await (const c of s) parts.push(c); });
  assert.ok(Buffer.concat(parts).equals(data));
  const f = zlib.createDeflate();
  f.write('partial');
  await new Promise((r) => f.flush(r));
  assert.ok(f.read().length > 7);
});
test('readline', async () => {
  const readline = require('readline');
  const lines = [];
  for await (const l of readline.createInterface({ input: Readable.from([Buffer.from('one\ntw'), Buffer.from('o\r\nthree')]) })) lines.push(l);
  assert.deepStrictEqual(lines, ['one', 'two', 'three']);
  const input = new PassThrough(), output = new PassThrough();
  const rl = require('readline/promises').createInterface({ input, output });
  const answer = rl.question('name? ');
  input.write('Bob\n');
  assert.strictEqual(await answer, 'Bob');
  assert.strictEqual(output.read().toString(), 'name? ');
  rl.close();
  const keys = new PassThrough(), seen = [];
  readline.emitKeypressEvents(keys);
  keys.on('keypress', (s, k) => seen.push(`${k.ctrl ? 'C-' : ''}${k.name}`));
  keys.write('a\x1b[A\x03\r');
  await tick();
  assert.deepStrictEqual(seen, ['a', 'up', 'C-c', 'return']);
  // A terminal that is a plain stream, and hidden input as packages do it.
  const typed = new PassThrough(), shown = new PassThrough(), t = readline.createInterface({ input: typed, output: shown, terminal: true });
  t._writeToOutput = (s) => shown.write(s.replace(/x/g, '*'));
  const secret = new Promise((r) => t.question('> ', r));
  typed.write('xy\x1b[Dx\r');
  assert.strictEqual(await secret, 'xxy');
  assert.match(shown.read().toString(), /> \*\*y/);
  t.clearLine();
  assert.strictEqual(shown.read().toString(), '\r\n');
  t.close();
});
test('glob', () => {
  fs.mkdirSync('g/sub/deep', { recursive: true });
  for (const f of ['g/a.js', 'g/b.ts', 'g/sub/c.js', 'g/sub/deep/d.js']) fs.writeFileSync(f, '');
  assert.deepStrictEqual(fs.globSync('g/**/*.js').sort(), ['g/a.js', 'g/sub/c.js', 'g/sub/deep/d.js']);
  assert.deepStrictEqual(fs.globSync('*.{js,ts}', { cwd: 'g' }).sort(), ['a.js', 'b.ts']);
});
test('semver', () => {
  const internal = process.env.NEWWW_JS_DIR && Object.assign({}, { m: { exports: {} } });
  const src = fs.readFileSync(`${process.env.NEWWW_JS_DIR}/internal/semver.js`, 'utf8');
  new Function('module', src)(internal.m);
  const { satisfies: s, maxSatisfying, compare } = internal.m.exports;
  const yes = [['1.2.3', '^1.2.0'], ['0.2.5', '^0.2.3'], ['1.2.9', '~1.2.3'], ['1.9.0', '1.x'], ['2.0.0', '>=1 <3'], ['1.5.0', '1.2 - 1.8'], ['1.8.9', '1.2 - 1.8'], ['3.0.0', '^2 || ^3'], ['1.0.0-beta.2', '^1.0.0-beta.1'], ['1.2.3', '*'], ['1.2.3', ''], ['0.0.3', '^0.0.3'], ['1.2.3', '= 1.2.3'], ['4.0.1', '>= 4']];
  const no = [['2.0.0', '^1.2.0'], ['0.3.0', '^0.2.3'], ['1.3.0', '~1.2.3'], ['1.0.0-beta.1', '^1.0.0'], ['1.1.0-beta', '^1.0.0-alpha'], ['0.0.4', '^0.0.3'], ['2.0.0-rc.1', '^1.0.0'], ['1.9.0', '1.2 - 1.8'], ['5.0.0', '<5']];
  for (const [v, r] of yes) assert.ok(s(v, r), `${v} in ${r}`);
  for (const [v, r] of no) assert.ok(!s(v, r), `${v} not in ${r}`);
  assert.strictEqual(maxSatisfying(['1.0.0', '1.10.0', '1.9.0', '2.0.0'], '^1'), '1.10.0');
  assert.ok(compare('1.0.0-alpha.1', '1.0.0-alpha.beta') < 0 && compare('1.0.0-rc.1', '1.0.0') < 0);
});

test('v8.Serializer', () => {
  const { Serializer, DefaultDeserializer, deserialize } = require('v8');
  const s = new Serializer();
  s.writeHeader(); s.writeValue({ a: [1] }); s.writeUint32(300); s.writeUint64(1, 2); s.writeDouble(0.5); s.writeRawBytes(Buffer.from('xy'));
  const bytes = s.releaseBuffer(), d = new DefaultDeserializer(bytes);
  assert.deepEqual([d.readHeader(), d.readValue(), d.readUint32(), d.readUint64(), d.readDouble(), d.readRawBytes(2).toString()], [true, { a: [1] }, 300, [1, 2], 0.5, 'xy']);
  assert.deepEqual(deserialize(bytes), { a: [1] });
});
test('v8.serialize', () => {
  const { serialize, deserialize } = require('v8');
  // Bytes as Node writes them.
  assert.equal(serialize({ a: 1 }).toString('hex'), 'ff0f6f22016149027b01');
  assert.equal(serialize([1.5, 'é', '€']).toString('hex'), 'ff0f41034e000000000000f83f2201e96302ac20240003');
  assert.equal(serialize(Buffer.from('a')).toString('hex'), 'ff0f5c0a0161');
  const self = { list: [1, , 3], big: [2n ** 70n, -5n, 0n], when: new Date(5), re: /a\/b/giu, 7: -0, none: undefined };
  self.self = self;
  self.map = new Map([[self, new Set([null, true])]]);
  self.long = Object.assign([], { length: 1000, 999: 'x', extra: 1 });
  const v = deserialize(serialize(self));
  assert.equal(v.self, v);
  assert.deepStrictEqual([...v.map.get(v)], [null, true]);
  for (const k of ['list', 'big', 'when', 're', '7', 'none', 'long']) assert.deepStrictEqual(v[k], self[k]);
  assert.equal(1 in v.list, false);
  const views = [new Uint8Array([1, 2, 3]).subarray(1), new Float64Array([0.1]), new DataView(new ArrayBuffer(3), 1), Buffer.from('hey'), new ArrayBuffer(2), new BigInt64Array([-1n])];
  const back = deserialize(serialize(views));
  assert.deepStrictEqual(back.map((x) => [x.constructor.name, x.byteLength]), views.map((x) => [x.constructor.name, x.byteLength]));
  assert.deepStrictEqual([back[0], back[3].toString(), back[5][0]], [new Uint8Array([2, 3]), 'hey', -1n]);
  const e = deserialize(serialize(new RangeError('no', { cause: { x: 1 } })));
  assert.deepStrictEqual([e.name, e.message, e.cause, e instanceof RangeError], ['RangeError', 'no', { x: 1 }, true]);
  assert.throws(() => serialize({ f() {} }), { name: 'DataCloneError' });
  for (const bad of ['', 'ff', 'ff0f6f', 'ff0f4110', 'ff0f5e05']) assert.throws(() => deserialize(Buffer.from(bad, 'hex')));
});
