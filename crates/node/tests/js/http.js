const assert = require('node:assert/strict');
const http = require('node:http'), https = require('node:https'), net = require('node:net'), fs = require('node:fs'), path = require('node:path'), zlib = require('node:zlib'), crypto = require('node:crypto');
const { once } = require('node:events');
const { text, buffer } = require('node:stream/consumers');
const { pipeline } = require('node:stream/promises');
const { Readable } = require('node:stream');
const test = require('./fixtures/harness');
const pem = (f) => fs.readFileSync(path.join(__dirname, 'fixtures/tls', f));
/** Starts a server for `fn(url, server)`, which must leave nothing open. */
async function serve(handler, fn, server = http.createServer(handler)) {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try { await fn(`http://127.0.0.1:${server.address().port}`, server); } finally {
    const done = once(server, 'close');
    server.close();
    http.globalAgent.destroy();
    await done;
  }
}
const send = async (url, options = {}, body) => {
  const req = http.request(url, options);
  req.end(body);
  const [res] = await once(req, 'response');
  return { res, body: await text(res) };
};
/** Sends text as it is and gives back everything that comes until the end. */
const raw = async (url, input) => { const s = net.connect(new URL(url).port, '127.0.0.1'); s.write(input); return text(s); };

test('requests, headers and bodies', () => serve(async (req, res) => {
  if (req.url === '/none') { res.statusCode = 204; res.end(); return; }
  if (req.url === '/chunks') { res.write('one '); setTimeout(() => res.end('two'), 5); return; }
  res.setHeader('X-Two', ['a', 'b']);
  const answer = `${req.method} ${req.url} ${req.headers['x-in']} ${await text(req)}`;
  if (req.method === 'POST') { res.statusCode = 201; res.statusMessage = 'Made'; } else res.writeHead(200, { 'Content-Type': 'text/plain' });
  res.end(answer);
}, async (url) => {
  const a = await send(`${url}/p?q=1`, { method: 'POST', headers: { 'X-In': 'é' } }, 'body');
  assert.equal(a.body, 'POST /p?q=1 é body');
  assert.equal(a.res.statusCode, 201);
  assert.equal(a.res.statusMessage, 'Made');
  assert.equal(a.res.headers['x-two'], 'a, b');
  assert.equal(a.res.headers['content-length'], '19');
  assert.equal(a.res.headers.connection, 'keep-alive');
  assert.ok(a.res.headers.date);
  assert.equal(a.res.httpVersion, '1.1');
  const b = await send(`${url}/chunks`);
  assert.equal(b.body, 'one two');
  assert.equal(b.res.headers['transfer-encoding'], 'chunked');
  const c = await send(`${url}/none`);
  assert.equal(c.res.statusCode, 204);
  assert.equal(c.res.headers['content-length'], undefined);
  const d = await send(`${url}/h`, { method: 'HEAD' });
  assert.equal(d.body, '');
  // A streamed body goes out in chunks.
  const req = http.request(url, { method: 'PUT' });
  await pipeline(Readable.from(['a', 'b', 'c']), req);
  const [res] = await once(req, 'response');
  assert.equal(await text(res), 'PUT / undefined abc');
}));
test('keep-alive reuses connections', () => {
  const sockets = new Set();
  return serve((req, res) => { sockets.add(req.socket); res.end('x'); }, async (url) => {
    for (let i = 0; i < 5; i++) assert.equal((await send(url)).body, 'x');
    assert.equal(sockets.size, 1);
    const agent = new http.Agent({ maxSockets: 2 });
    await Promise.all(Array.from({ length: 6 }, () => send(url, { agent })));
    assert.ok(sockets.size > 1);
    assert.deepEqual(Object.keys(agent.requests), []);
    assert.match((await send(url, { agent: false })).res.headers.connection, /close/);
  });
});
test('pipelined and malformed requests', () => serve((req, res) => { if (req.url === '/slow') setTimeout(() => res.end('slow'), 20); else res.end('fast'); }, async (url) => {
  const out = await raw(url, 'GET /slow HTTP/1.1\r\nHost: a\r\n\r\nGET /fast HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n');
  assert.match(out, /slow[^]*fast$/);
  assert.match(await raw(url, 'nonsense\r\n\r\n'), /^HTTP\/1\.1 400 Bad Request/);
  assert.match(await raw(url, 'GET / HTTP/1.1\r\n\r\n'), /^HTTP\/1\.1 400/);
  assert.match(await raw(url, 'POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n'), /^HTTP\/1\.1 400/);
  assert.match(await raw(url, `GET / HTTP/1.1\r\nHost: a\r\nX: ${'y'.repeat(20000)}\r\n\r\n`), /^HTTP\/1\.1 431/);
  assert.match(await raw(url, 'GET / HTTP/1.0\r\n\r\n'), /Connection: close[^]*fast$/);
}));
test('failures', async () => {
  await serve((req, res) => { if (req.url === '/cut') { res.write('x'); setTimeout(() => res.destroy(), 5); } else if (req.url === '/hang') req.socket.destroy(); }, async (url) => {
    const hang = http.get(`${url}/hang`);
    const [e] = await once(hang, 'error');
    assert.equal(e.code, 'ECONNRESET');
    assert.equal(e.message, 'socket hang up');
    const [res] = await once(http.get(`${url}/cut`), 'response');
    await assert.rejects(text(res), { code: 'ECONNRESET' });
    const slow = http.get(`${url}/never`, { timeout: 20 });
    await once(slow, 'timeout');
    slow.destroy();
    await once(slow, 'close').catch(() => {});
    const ac = new AbortController(), stopped = http.get(`${url}/never`, { signal: ac.signal });
    setTimeout(() => ac.abort(), 10);
    assert.equal((await once(stopped, 'error'))[0].name, 'AbortError');
  });
  assert.throws(() => http.get('http://a/', { headers: { 'a b': 1 } }), { code: 'ERR_INVALID_HTTP_TOKEN' });
  assert.throws(() => http.get('https://a/'), { code: 'ERR_INVALID_PROTOCOL' });
  assert.throws(() => http.get({ path: '/a b' }), { code: 'ERR_UNESCAPED_CHARACTERS' });
});
test('client gone', async () => {
  let closed;
  await serve((req, res) => { closed = once(res, 'close'); res.write('x'); }, async (url) => {
    const [res] = await once(http.get(url), 'response');
    res.destroy();
    await closed;
  });
});
test('100-continue, early hints and trailers', () => serve((req, res) => {
  res.writeEarlyHints({ link: '</a.css>' });
  res.addTrailers({ 'X-Sum': '7' });
  req.pipe(res);
}, async (url) => {
  const req = http.request(url, { method: 'POST', headers: { Expect: '100-continue' } }), seen = [];
  req.on('information', (i) => seen.push(i.statusCode));
  await once(req, 'continue');
  req.end('go');
  const [res] = await once(req, 'response');
  assert.equal(await text(res), 'go');
  assert.deepEqual({ ...res.trailers }, { 'x-sum': '7' });
  assert.deepEqual(seen, [100, 103]);
}));
test('upgrade and CONNECT', () => {
  const server = http.createServer();
  server.on('upgrade', (req, socket, head) => { socket.write('HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n'); socket.write(head); socket.pipe(socket); });
  server.on('connect', (req, socket) => { socket.write('HTTP/1.1 200 OK\r\n\r\n'); socket.end(`to ${req.url}`); });
  return serve(null, async (url) => {
    const req = http.get(url, { headers: { Connection: 'Upgrade', Upgrade: 'echo' } });
    const [res, socket] = await once(req, 'upgrade');
    assert.equal(res.statusCode, 101);
    socket.end('ping');
    assert.equal(await text(socket), 'ping');
    const tunnel = http.request(url, { method: 'CONNECT', path: 'example.org:80' });
    tunnel.end();
    const [, s, head] = await once(tunnel, 'connect');
    assert.equal(head + await text(s), 'to example.org:80');
  }, server);
});
test('an unread request ends after its answer', () => {
  const log = [];
  return serve((req, res) => {
    req.on('end', () => log.push('end')).on('close', () => log.push('close'));
    setTimeout(() => { log.push('answer'); res.end('x'); }, 20);
  }, async (base) => {
    await (await fetch(base)).text();
    while (log.length < 3) await new Promise((r) => setTimeout(r, 5));
    assert.deepEqual(log, ['answer', 'end', 'close']);
  });
});

test('fetch', () => serve(async (req, res) => {
  if (req.url === '/gzip') { res.setHeader('content-encoding', 'gzip'); res.end(zlib.gzipSync('packed')); return; }
  if (req.url === '/br') { res.setHeader('content-encoding', 'br'); res.end(Buffer.from('CwKAaGVsbG8D', 'base64')); return; }
  if (req.url === '/redirect') { res.writeHead(302, { location: '/echo' }); res.end(); return; }
  if (req.url === '/slow') { res.write('a'); return; }
  res.writeHead(200, { 'content-type': 'application/json', 'set-cookie': ['a=1', 'b=2'] });
  res.end(JSON.stringify({ method: req.method, type: req.headers['content-type'], body: await text(req) }));
}, async (url) => {
  const r = await fetch(`${url}/echo`, { method: 'POST', body: JSON.stringify({ a: 1 }), headers: { 'content-type': 'application/json' } });
  assert.equal(r.status, 200);
  assert.deepEqual(r.headers.getSetCookie(), ['a=1', 'b=2']);
  assert.deepEqual(await r.json(), { method: 'POST', type: 'application/json', body: '{"a":1}' });
  assert.equal(await (await fetch(`${url}/gzip`)).text(), 'packed');
  assert.equal(await (await fetch(`${url}/br`)).text(), 'hello');
  const to = await fetch(`${url}/redirect`);
  assert.equal(to.redirected, true);
  assert.equal(to.url, `${url}/echo`);
  await to.text();
  const form = new FormData();
  form.append('k', 'v');
  assert.match((await (await fetch(url, { method: 'POST', body: form })).json()).body, /name="k"\r\n\r\nv/);
  const stream = new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode('streamed')); c.close(); } });
  assert.equal((await (await fetch(url, { method: 'POST', body: stream, duplex: 'half' })).json()).body, 'streamed');
  const slow = await fetch(`${url}/slow`, { signal: AbortSignal.timeout(30) });
  await assert.rejects(slow.text(), { name: 'TimeoutError' });
  await assert.rejects(fetch('http://127.0.0.1:1/'), TypeError);
}));
test('https', async () => {
  const server = https.createServer({ cert: pem('cert.pem'), key: pem('key.pem') }, (req, res) => res.end(`secure ${req.socket.encrypted}`));
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const agent = new https.Agent({ keepAlive: true, ca: pem('ca.pem') }), { port } = server.address();
  for (let i = 0; i < 2; i++) {
    const [res] = await once(https.get(`https://localhost:${port}/`, { agent }), 'response');
    assert.equal(await text(res), 'secure true');
  }
  const [e] = await once(https.get(`https://localhost:${port}/`), 'error');
  assert.equal(e.code, 'UNABLE_TO_VERIFY_LEAF_SIGNATURE');
  await assert.rejects(fetch(`https://localhost:${port}/`), TypeError);
  agent.destroy();
  await new Promise((r) => server.close(r));
});
test('WebSocket', () => {
  const server = http.createServer();
  server.on('upgrade', (req, socket) => {
    const accept = crypto.createHash('sha1').update(`${req.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\nSec-WebSocket-Protocol: chat\r\n\r\n`);
    // Unmasks short frames and sends them back.
    socket.on('data', (b) => {
      while (b.length) {
        const n = b[1] & 127, body = Buffer.from(b.subarray(6, 6 + n).map((x, i) => x ^ b[2 + (i % 4)]));
        socket.write(Buffer.concat([Buffer.from([b[0], n]), body]));
        if ((b[0] & 15) === 8) socket.end();
        b = b.subarray(6 + n);
      }
    });
  });
  return serve(null, async (url) => {
    const ws = new WebSocket(url.replace('http', 'ws'), ['chat']);
    await once(ws, 'open');
    assert.equal(ws.protocol, 'chat');
    ws.send('hi');
    assert.equal((await once(ws, 'message'))[0].data, 'hi');
    ws.binaryType = 'arraybuffer';
    ws.send(new Uint8Array([1, 2]));
    assert.deepEqual(new Uint8Array((await once(ws, 'message'))[0].data), new Uint8Array([1, 2]));
    ws.close(1000, 'done');
    const [e] = await once(ws, 'close');
    assert.deepEqual([e.code, e.reason, e.wasClean], [1000, 'done', true]);
  }, server);
});
test('answers before the request ends, and slow clients', () => {
  const server = http.createServer({ headersTimeout: 40, requestTimeout: 60, connectionsCheckingInterval: 10 }, (req, res) => res.end('early'));
  return serve(null, async (url) => {
    // The answer comes although the body never ends.
    const req = http.request(url, { method: 'POST', agent: false });
    req.on('error', () => {});
    req.write('x');
    const [res] = await once(req, 'response');
    assert.equal(await text(res), 'early');
    req.destroy();
    assert.match(await raw(url, 'GET / HTTP/1.1\r\nHost'), /^HTTP\/1\.1 408 Request Timeout/);
  }, server);
});
