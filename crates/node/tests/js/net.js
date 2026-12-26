const assert = require('node:assert/strict');
const net = require('node:net'), tls = require('node:tls'), dns = require('node:dns'), fs = require('node:fs'), path = require('node:path');
const { once } = require('node:events');
const { text } = require('node:stream/consumers');
const { pipeline } = require('node:stream/promises');
const test = require('./fixtures/harness');
const pem = (f) => fs.readFileSync(path.join(__dirname, 'fixtures/tls', f));
const listen = async (server, ...args) => { server.listen(...args); await once(server, 'listening'); return server.address(); };
const closed = (server) => new Promise((r) => server.close(r));

test('echo, addresses and half-open ends', async () => {
  const server = net.createServer({ allowHalfOpen: true }, (s) => { s.on('data', (d) => s.write(d)); s.on('end', () => s.end('bye')); });
  const { port, family, address } = await listen(server, 0, '127.0.0.1');
  assert.equal(family, 'IPv4');
  assert.equal(address, '127.0.0.1');
  const c = net.connect(port, '127.0.0.1');
  assert.equal(c.connecting, true);
  assert.equal(c.write('hello '), true);
  await once(c, 'connect');
  assert.equal(c.remotePort, port);
  assert.equal(c.remoteAddress, '127.0.0.1');
  assert.equal(c.readyState, 'open');
  c.end('there');
  assert.equal(await text(c), 'hello therebye');
  if (!c.closed) await once(c, 'close');
  assert.equal(c.bytesRead, 14);
  assert.equal(c.bytesWritten, 11);
  await closed(server);
  assert.equal(server.listening, false);
});
test('localhost through a lookup, dual-stack listener', async () => {
  const server = net.createServer((s) => s.end(s.remoteFamily));
  const { port } = await listen(server, 0);
  assert.match(await text(net.connect({ port })), /^IPv[46]$/);
  assert.match(await text(net.connect(port, '127.0.0.1')), /^IPv[46]$/);
  await closed(server);
});
test('a lot of data under backpressure', async () => {
  const size = 8 << 20, server = net.createServer((s) => {
    let left = size;
    const more = () => { while (left > 0) { const n = Math.min(left, 65536); left -= n; if (!s.write(Buffer.alloc(n, 7))) { s.once('drain', more); return; } } s.end(); };
    more();
  });
  const { port } = await listen(server, 0, '127.0.0.1');
  let n = 0;
  await pipeline(net.connect(port, '127.0.0.1'), async function (source) { for await (const b of source) { n += b.length; if (n < 1 << 20) await new Promise((r) => setTimeout(r, 1)); } });
  assert.equal(n, size);
  await closed(server);
});
test('errors', async () => {
  const server = net.createServer();
  const { port } = await listen(server, 0, '127.0.0.1');
  const second = net.createServer().listen(port, '127.0.0.1');
  const [e] = await once(second, 'error');
  assert.equal(e.code, 'EADDRINUSE');
  assert.equal(e.message, `listen EADDRINUSE: address already in use 127.0.0.1:${port}`);
  await closed(server);
  const c = net.connect(port, '127.0.0.1');
  const [[refused], [hadError]] = await Promise.all([once(c, "error"), new Promise((r) => c.once("close", (...a) => r(a)))]);
  assert.equal(refused.message, `connect ECONNREFUSED 127.0.0.1:${port}`);
  assert.equal(refused.syscall, 'connect');
  assert.equal(hadError, true);
  assert.throws(() => net.connect(70000), { code: 'ERR_SOCKET_BAD_PORT' });
});
test('unix sockets', async () => {
  const server = net.createServer((s) => s.pipe(s));
  await listen(server, './echo.sock');
  assert.equal(server.address(), './echo.sock');
  const c = net.connect('./echo.sock');
  c.end('over a file');
  assert.equal(await text(c), 'over a file');
  await closed(server);
  assert.equal(fs.existsSync('./echo.sock'), false);
});
test('timeouts, unref and server.close waiting for connections', async () => {
  const server = net.createServer(() => {});
  const { port } = await listen(server, 0, '127.0.0.1');
  const c = net.connect(port, '127.0.0.1');
  c.setTimeout(30);
  await once(c, 'timeout');
  let done = false;
  const all = closed(server).then(() => { done = true; });
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(done, false);
  c.destroy();
  await all;
  // Neither of these keeps the process alive.
  const forgotten = net.createServer().listen(0);
  forgotten.unref();
});
test('addresses', async () => {
  assert.deepEqual([net.isIP('1.2.3.4'), net.isIP('::1'), net.isIP('1.2.3'), net.isIP('x')], [4, 6, 0, 0]);
  const l = new net.BlockList();
  l.addSubnet('10.0.0.0', 8);
  l.addAddress('::1', 'ipv6');
  assert.deepEqual([l.check('10.2.3.4'), l.check('11.0.0.0'), l.check('::1', 'ipv6')], [true, false, true]);
  assert.deepEqual(await dns.promises.lookup('127.0.0.1'), { address: '127.0.0.1', family: 4 });
  assert.equal((await dns.promises.lookup('localhost', { family: 4 })).address, '127.0.0.1');
  assert.ok((await dns.promises.lookup('localhost', { all: true })).length > 0);
  await assert.rejects(dns.promises.resolveMx('localhost'), { code: 'ENOTIMP' });
});
test('tls', async () => {
  const seen = [];
  const server = tls.createServer({ cert: pem('cert.pem'), key: pem('key.pem'), ALPNProtocols: ['b', 'a'] }, (s) => { seen.push(s.servername, s.alpnProtocol); s.pipe(s); });
  const { port } = await listen(server, 0, '127.0.0.1');
  const c = tls.connect({ port, host: 'localhost', ca: pem('ca.pem'), ALPNProtocols: ['a'] });
  await once(c, 'secureConnect');
  assert.equal(c.authorized, true);
  assert.equal(c.getProtocol(), 'TLSv1.3');
  assert.equal(c.alpnProtocol, 'a');
  assert.match(c.getPeerCertificate().fingerprint256, /^([0-9A-F]{2}:){31}/);
  const big = 'x'.repeat(300000);
  c.end(big);
  assert.equal(await text(c), big);
  assert.deepEqual(seen, ['localhost', 'a']);

  // Unknown authority, wrong name, and not caring.
  const [e] = await once(tls.connect({ port, host: 'localhost' }), 'error');
  assert.equal(e.code, 'UNABLE_TO_VERIFY_LEAF_SIGNATURE');
  const [wrong] = await once(tls.connect({ port, host: '127.0.0.1', servername: 'example.org', ca: pem('ca.pem') }), 'error');
  assert.equal(wrong.code, 'ERR_TLS_CERT_ALTNAME_INVALID');
  const lax = tls.connect({ port, host: '127.0.0.1', rejectUnauthorized: false, ALPNProtocols: ['a'] });
  lax.end('ok');
  assert.equal(await text(lax), 'ok');
  assert.equal(lax.authorized, false);
  assert.equal(lax.authorizationError, 'UNABLE_TO_VERIFY_LEAF_SIGNATURE');
  // What was written is not sent to the wrong server.
  const received = [];
  server.on('secureConnection', (s) => s.on('data', (b) => received.push(b)));
  const early = tls.connect({ port, host: '127.0.0.1', servername: 'example.org', ca: pem('ca.pem') });
  early.write('secret', () => {});
  await once(early, 'close').catch(() => {});
  const own = tls.connect({ port, host: '127.0.0.1', ca: pem('ca.pem'), checkServerIdentity: (host, cert) => { seen.push(host, cert.subject.CN); } });
  own.end('mine');
  assert.equal(await text(own), 'mine');
  assert.equal(String(received), 'mine');

  // Inside another stream than a socket.
  const { Duplex } = require('stream');
  const raw = net.connect(port, '127.0.0.1');
  const around = new Duplex({ read() { raw.resume(); }, write(b, enc, cb) { raw.write(b, cb); }, final(cb) { raw.end(cb); } });
  raw.on('data', (b) => { if (!around.push(b)) raw.pause(); }).on('end', () => around.push(null));
  const inside = tls.connect({ socket: around, servername: 'localhost', ca: pem('ca.pem') });
  inside.end(big);
  assert.equal(await text(inside), big);

  // Upgrading a plain socket.
  const plain = net.connect(port, '127.0.0.1');
  await once(plain, 'connect');
  const up = tls.connect({ socket: plain, servername: 'localhost', ca: pem('ca.pem') });
  up.end('upgraded');
  assert.equal(await text(up), 'upgraded');
  await closed(server);
});
