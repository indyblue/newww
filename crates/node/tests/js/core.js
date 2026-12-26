const test = require('./fixtures/harness.js');
const assert = require('assert');
const EventEmitter = require('events'), util = require('util'), path = require('path'), url = require('url'), qs = require('querystring');
const { AsyncLocalStorage, AsyncResource } = require('async_hooks');

test('events', async () => {
  const e = new EventEmitter(), log = [];
  e.on('newListener', (n) => log.push(`new ${n}`));
  e.once('a', (x) => log.push(x));
  e.prependListener('a', () => log.push('first'));
  assert.strictEqual(e.emit('a', 1), true);
  assert.strictEqual(e.emit('a', 2), true);
  assert.strictEqual(e.emit('b'), false);
  assert.deepStrictEqual(log, ['new a', 'new a', 'first', 1, 'first']);
  assert.throws(() => e.emit('error', new Error('E')), /^Error: E$/);
  assert.throws(() => e.emit('error', 5), { code: 'ERR_UNHANDLED_ERROR' });
  setTimeout(() => e.emit('go', 7), 1);
  assert.deepStrictEqual(await EventEmitter.once(e, 'go'), [7]);
  const got = [];
  setTimeout(() => { for (let i = 0; i < 3; i++) e.emit('n', i); }, 1);
  for await (const [i] of EventEmitter.on(e, 'n')) { got.push(i); if (i === 2) break; }
  assert.deepStrictEqual(got, [0, 1, 2]);
  assert.strictEqual(e.listenerCount('n'), 0);
  function Old() { EventEmitter.call(this); }
  util.inherits(Old, EventEmitter);
  assert.strictEqual(new Old().on('x', () => {}).eventNames()[0], 'x');
});
test('util', async () => {
  assert.strictEqual(util.format('%s %d %i %j %o %%', 'a', 1.5, 2.7, { a: 1 }, [1]), 'a 1.5 2 {"a":1} [ 1, [length]: 1 ] %');
  assert.strictEqual(util.format('a', { b: 'c' }, 'd'), "a { b: 'c' } d");
  assert.deepStrictEqual([util.isDate(new Date()), util.isError(new TypeError()), util.isObject(null), util.isPrimitive(null), util.isRegExp(/a/)], [true, true, false, true, true]);
  assert.strictEqual(util.inspect({ a: { b: { c: {} } }, m: new Map([['k', [1]]]), s: new Set([1]), d: new Date(0), f() {}, r: /x/g, n: null }),
    "{\n  a: { b: { c: {} } },\n  m: Map(1) { 'k' => [ 1 ] },\n  s: Set(1) { 1 },\n  d: 1970-01-01T00:00:00.000Z,\n  f: [Function: f],\n  r: /x/g,\n  n: null\n}");
  const c = { x: 1 }; c.self = c;
  assert.strictEqual(util.inspect(c), '<ref *1> { x: 1, self: [Circular *1] }');
  assert.strictEqual(util.inspect(new (class Foo { a = 1; [util.inspect.custom]() { return 'custom'; } })()), 'custom');
  assert.strictEqual(await util.promisify((a, cb) => cb(null, a + 1))(1), 2);
  await new Promise((r) => util.callbackify(async (a) => a)(5, (e, v) => { assert.deepStrictEqual([e, v], [null, 5]); r(); }));
  assert.ok(util.types.isRegExp(/a/) && util.types.isPromise(Promise.resolve()) && !util.types.isMap({}));
  assert.ok(util.isDeepStrictEqual({ a: [1, { b: 2 }] }, { a: [1, { b: 2 }] }) && !util.isDeepStrictEqual([0], [-0]));
  assert.deepStrictEqual({ ...util.parseArgs({ args: ['-f', '--bar', 'b', 'pos'], options: { foo: { type: 'boolean', short: 'f' }, bar: { type: 'string' } }, allowPositionals: true }).values }, { foo: true, bar: 'b' });
  assert.strictEqual(util.stripVTControlCharacters('\x1b[31mred\x1b[0m'), 'red');
});
test('assert', () => {
  const fails = (f) => assert.throws(f, { code: 'ERR_ASSERTION', name: 'AssertionError' });
  fails(() => assert(0));
  fails(() => assert.deepStrictEqual({ a: 1 }, { a: '1' }));
  fails(() => assert.notStrictEqual(1, 1));
  fails(() => assert.throws(() => {}));
  fails(() => assert.match('a', /b/));
  assert.deepEqual({ a: 1 }, { a: '1' });
  assert.deepStrictEqual(new Map([[{ a: 1 }, new Set([1])]]), new Map([[{ a: 1 }, new Set([1])]]));
  assert.throws(() => assert.strictEqual(1, 2, 'why'), /why/);
});
test('buffer', () => {
  const b = Buffer.from('héllo wörld');
  assert.strictEqual(b.length, 13);
  assert.strictEqual(b.toString('hex'), '68c3a96c6c6f2077c3b6726c64');
  assert.strictEqual(Buffer.from('_-8', 'base64').toString('hex'), 'ffef');
  assert.strictEqual(Buffer.from('fff', 'hex').length, 1);
  assert.strictEqual(b.indexOf('w'), 7);
  assert.strictEqual(b.lastIndexOf('l'), 11);
  assert.ok(b.includes(Buffer.from('ll')) && b.slice(0, 1) instanceof Buffer && b.slice(0, 1).buffer === b.buffer);
  const w = Buffer.alloc(16);
  w.writeUInt32BE(0xdeadbeef, 0); w.writeInt16LE(-2, 4); w.writeDoubleBE(1.5, 8);
  assert.deepStrictEqual([w.readUInt32BE(0), w.readInt16LE(4), w.readDoubleBE(8), w.readUInt8(1)], [0xdeadbeef, -2, 1.5, 0xad]);
  assert.throws(() => w.readUInt32LE(14), { code: 'ERR_OUT_OF_RANGE' });
  assert.throws(() => w.writeUInt8(256), { code: 'ERR_OUT_OF_RANGE' });
  assert.strictEqual(w.writeIntBE(-5, 0, 6), 6);
  assert.strictEqual(w.readIntBE(0, 6), -5);
  assert.strictEqual(util.inspect(Buffer.from([1, 255])), '<Buffer 01 ff>');
  assert.strictEqual(JSON.stringify(Buffer.from('a')), '{"type":"Buffer","data":[97]}');
  assert.strictEqual(Buffer.concat([Buffer.from('a'), Buffer.from('bc')], 2).toString(), 'ab');
  assert.strictEqual(Buffer.compare(Buffer.from('a'), Buffer.from('b')), -1);
  assert.strictEqual(Buffer.alloc(5, 'ab').toString(), 'ababa');
  assert.strictEqual(Buffer.alloc(3).write('€€'), 3);
  assert.strictEqual(Buffer.from([1, 2, 3, 4]).swap16().toString('hex'), '02010403');
  const d = new (require('string_decoder').StringDecoder)('utf8');
  assert.deepStrictEqual([d.write(Buffer.from([0xe2, 0x82])), d.write(Buffer.from([0xac])), d.end(Buffer.from([0xe2]))], ['', '€', '\ufffd']);
});
test('path', () => {
  const { win32 } = path;
  assert.strictEqual(path.join('/a', '..', '..', 'b', './c/'), '/b/c/');
  assert.strictEqual(path.resolve('/a/b', '../c'), '/a/c');
  assert.strictEqual(path.relative('/a/b/c', '/a/d'), '../../d');
  assert.deepStrictEqual(path.parse('/x/y.tar.gz'), { root: '/', dir: '/x', base: 'y.tar.gz', ext: '.gz', name: 'y.tar' });
  assert.deepStrictEqual([path.extname('.bashrc'), path.extname('a.'), path.dirname('a'), path.basename('/a/b.js', '.js'), path.normalize('')], ['', '.', '.', 'b', '.']);
  assert.strictEqual(win32.join('C:\\a', '..', 'b/c'), 'C:\\b\\c');
  assert.strictEqual(win32.basename('C:\\x\\y.txt'), 'y.txt');
  assert.strictEqual(win32.relative('C:\\a\\b', 'C:\\a\\c'), '..\\c');
  assert.ok(path.matchesGlob('src/a/b.js', 'src/**/*.{js,ts}') && !path.matchesGlob('src/b.css', 'src/*.js'));
});
test('url and querystring', () => {
  const u = url.parse('http://user:pa%20ss@Host.com:8080/p/a?x=1&y=2#h', true);
  assert.deepStrictEqual([u.protocol, u.auth, u.host, u.pathname, u.query.x, u.hash], ['http:', 'user:pa ss', 'host.com:8080', '/p/a', '1', '#h']);
  assert.strictEqual(url.resolve('/one/two/three', 'four'), '/one/two/four');
  assert.strictEqual(url.resolve('http://example.com/one', '/two'), 'http://example.com/two');
  assert.strictEqual(url.format({ protocol: 'https', host: 'a.b', pathname: 'c', query: { d: 1 } }), 'https://a.b/c?d=1');
  assert.strictEqual(url.fileURLToPath('file:///a%20b/c'), '/a b/c');
  assert.strictEqual(url.pathToFileURL('/a b/#c').href, 'file:///a%20b/%23c');
  assert.deepStrictEqual({ ...qs.parse('a=1&a=2&b=%20x+y&c') }, { a: ['1', '2'], b: ' x y', c: '' });
  assert.strictEqual(qs.stringify({ a: [1, 2], b: 'x y', c: '' }), 'a=1&a=2&b=x%20y&c=');
  assert.strictEqual(require('punycode').toASCII('mañana.com'), 'xn--maana-pta.com');
  assert.strictEqual(url.domainToUnicode('xn--maana-pta.com'), 'mañana.com');
});
test('timers', async () => {
  const t = setTimeout(() => {}, 1e6);
  assert.ok(t.hasRef() && !t.unref().hasRef() && +t > 0);
  clearTimeout(+t);
  const { setTimeout: wait, setInterval: every } = require('timers/promises');
  assert.strictEqual(await wait(1, 'v'), 'v');
  await assert.rejects(wait(1000, null, { signal: AbortSignal.timeout(1) }), { name: 'AbortError' });
  let n = 0;
  for await (const v of every(1, 'x')) if (++n === 3) { assert.strictEqual(v, 'x'); break; }
});
test('AsyncLocalStorage', async () => {
  const als = new AsyncLocalStorage(), seen = {};
  const note = (k) => { seen[k] = als.getStore(); };
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  await Promise.all([1, 2].map((id) => als.run(id, async () => {
    await wait(3 - id); note(`await${id}`);
    await new Promise((r) => setImmediate(() => { note(`immediate${id}`); r(); }));
    await new Promise((r) => process.nextTick(() => { note(`tick${id}`); r(); }));
    await new Promise((r) => require('fs').stat('.', () => { note(`fs${id}`); r(); }));
    await { then(r) { note(`thenable${id}`); r(); } };
    queueMicrotask(() => note(`micro${id}`));
    await null;
    als.run('inner', () => note(`inner${id}`));
    als.exit(() => note(`exit${id}`));
    note(`end${id}`);
  })));
  for (const id of [1, 2]) {
    for (const k of ['await', 'immediate', 'tick', 'fs', 'thenable', 'micro', 'end']) assert.strictEqual(seen[k + id], id, k + id);
    assert.deepStrictEqual([seen[`inner${id}`], seen[`exit${id}`]], ['inner', undefined]);
  }
  assert.strictEqual(als.getStore(), undefined);
  const r = als.run('res', () => new AsyncResource('X'));
  assert.strictEqual(r.runInAsyncScope(() => als.getStore()), 'res');
  assert.strictEqual(als.run('snap', () => AsyncLocalStorage.snapshot())(() => als.getStore()), 'snap');
});
test('performance', async () => {
  const { performance, PerformanceObserver } = require('perf_hooks');
  const seen = new Promise((r) => { const o = new PerformanceObserver((l) => { o.disconnect(); r(l.getEntries()); }); o.observe({ entryTypes: ['measure'] }); });
  performance.mark('a');
  performance.measure('m', 'a');
  assert.strictEqual((await seen)[0].name, 'm');
  assert.strictEqual(performance.getEntriesByType('mark').length, 1);
});
test('Error.prepareStackTrace, console.Console and modules that are only stubs', () => {
  const { prepareStackTrace: before } = Error;
  Error.prepareStackTrace = (e, sites) => sites;
  const own = {};
  Error.captureStackTrace(own);
  const [site] = own.stack, [other] = (function named() { return new Error('x').stack; })();
  Error.prepareStackTrace = before;
  assert.equal(site.getFileName(), __filename);
  assert.equal(typeof site.getLineNumber(), 'number');
  assert.equal(other.getFunctionName(), 'named');
  assert.equal(typeof new Error('x').stack, 'string');
  let out = '';
  const stream = { write(s) { out += s; } }, c = new console.Console(stream, stream);
  c.log('a %d', 1);
  c.error('b');
  assert.equal(out, 'a 1\nb\n');
  assert.equal(require('node:http2').constants.HTTP2_HEADER_PATH, ':path');
  for (const m of ['cluster', 'dgram', 'inspector', 'trace_events', 'console']) assert.ok(require(`node:${m}`));
});

test('Intl.Segmenter', () => {
  const cut = (s, granularity) => [...new Intl.Segmenter('en', { granularity }).segment(s)];
  assert.deepEqual(cut('ae\u0301👨‍👩‍👧🇸🇪z').map((x) => [x.segment, x.index]), [['a', 0], ['e\u0301', 1], ['👨‍👩‍👧', 3], ['🇸🇪', 11], ['z', 15]]);
  assert.deepEqual(cut('Hello, big 3.5 a_b', 'word').filter((x) => x.isWordLike).map((x) => x.segment), ['Hello', 'big', '3.5', 'a_b']);
  assert.deepEqual(cut('One. Two? Three', 'sentence').map((x) => x.segment), ['One. ', 'Two? ', 'Three']);
  const s = new Intl.Segmenter().segment('ae\u0301b');
  assert.deepEqual(s.containing(2), { segment: 'e\u0301', index: 1, input: 'ae\u0301b' });
  assert.equal(s.containing(4), undefined);
});
