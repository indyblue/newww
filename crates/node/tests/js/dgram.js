const assert = require('node:assert/strict');
const dgram = require('node:dgram');
const { once } = require('node:events');
const test = require('./fixtures/harness');

const bound = async (options, ...args) => {
  const s = dgram.createSocket(options);
  s.bind(...args);
  await once(s, 'listening');
  return s;
};

test('packets both ways', async () => {
  const server = await bound('udp4', 0, '127.0.0.1');
  server.on('message', (m, from) => server.send(`${m}!`, from.port, from.address));
  const { port, address, family } = server.address();
  assert.deepEqual([address, family], ['127.0.0.1', 'IPv4']);
  const client = dgram.createSocket('udp4');
  assert.throws(() => client.send('x'), { code: 'ERR_SOCKET_BAD_PORT' });
  const [e, size] = await new Promise((ok) => client.send(['a', Buffer.from('b')], port, 'localhost', (...r) => ok(r)));
  assert.deepEqual([e, size], [null, 2]);
  const [m, from] = await once(client, 'message');
  assert.deepEqual([String(m), from], ['ab!', { address: '127.0.0.1', family: 'IPv4', port, size: 3 }]);
  client.send(Buffer.from('0123'), 1, 2, port);
  assert.equal(String((await once(client, 'message'))[0]), '12!');
  const big = Buffer.alloc(60000, 7);
  client.send(big, port, '127.0.0.1');
  assert.equal((await once(client, 'message'))[0].length, 60001);
  await new Promise((ok) => client.close(ok));
  assert.throws(() => client.address(), { code: 'ERR_SOCKET_DGRAM_NOT_RUNNING' });
  await server[Symbol.asyncDispose]();
});

test('connected sockets', async () => {
  const server = await bound('udp6', { port: 0, address: '::1' });
  const client = dgram.createSocket('udp6');
  client.connect(server.address().port, '::1');
  client.send('early');
  assert.equal(String((await once(server, 'message'))[0]), 'early');
  assert.deepEqual(client.remoteAddress(), server.address());
  assert.throws(() => client.send('x', 1), { code: 'ERR_SOCKET_DGRAM_IS_CONNECTED' });
  // Nobody listens there any more.
  await new Promise((ok) => server.close(ok));
  client.send('late');
  assert.equal((await once(client, 'error'))[0].code, 'ECONNREFUSED');
  client.close();
});

test('multicast and options', async () => {
  const a = await bound({ type: 'udp4', reuseAddr: true }), { port } = a.address();
  const b = await bound({ type: 'udp4', reuseAddr: true }, port);
  const got = [a, b].map((s) => {
    s.addMembership('239.255.77.77', '127.0.0.1');
    return once(s, 'message').then(([m]) => String(m));
  });
  const sender = await bound('udp4');
  sender.setMulticastInterface('127.0.0.1');
  sender.setMulticastTTL(1);
  assert.equal(sender.setMulticastLoopback(true), true);
  sender.setBroadcast(true);
  assert.equal(sender.setTTL(9), 9);
  sender.setRecvBufferSize(20000);
  assert.ok(sender.getRecvBufferSize() >= 20000);
  sender.send('to all', port, '239.255.77.77');
  assert.deepEqual(await Promise.all(got), ['to all', 'to all']);
  a.dropMembership('239.255.77.77', '127.0.0.1');
  assert.throws(() => a.dropMembership('239.255.77.77', '127.0.0.1'), { code: 'EADDRNOTAVAIL' });
  for (const s of [a, b, sender]) s.close();
});

test('errors', async () => {
  const a = await bound('udp4', 0, '127.0.0.1');
  const b = dgram.createSocket('udp4');
  b.bind(a.address().port, '127.0.0.1');
  assert.equal((await once(b, 'error'))[0].code, 'EADDRINUSE');
  assert.throws(() => a.bind(), { code: 'ERR_SOCKET_ALREADY_BOUND' });
  assert.throws(() => dgram.createSocket('udp5'), { code: 'ERR_SOCKET_BAD_TYPE' });
  a.close();
  b.close();
  // One that does not keep the process running.
  (await bound('udp4')).unref();
});
