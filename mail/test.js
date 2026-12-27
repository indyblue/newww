// Offline regression checks. All sockets are bound to loopback.
const assert = require('assert');
const { once } = require('events');
const fs = require('fs');
const path = require('path');
const net = require('net');
const tls = require('tls');
const crypto = require('crypto');
const { Jobs } = require('./jobs.ts');
const { accounts, simulate, messageData } = require('./demo');
const { authorize, exchange } = require('./oauth');
const { check, connection, xoauth } = require('./protocol.ts');
const { google, outlook } = require('./clients');

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const step = (_, fn) => fn(new AbortController().signal);
async function scheduler() {
  const jobs = new Jobs(() => {}, 40);
  const stuck = step => step('blocked', () => new Promise(() => {}));
  const order = [], record = value => async () => { order.push(value); };
  jobs.add('a', 'blocked', stuck);
  jobs.add('a', 'background', record(3), { background: true });
  jobs.add('a', 'manual', record(2));
  jobs.add('b', 'unrelated', record(1));
  await wait(10);
  assert.deepStrictEqual(order, [1]);
  await wait(70);
  assert.deepStrictEqual(order, [1, 2, 3]);
  assert.equal(jobs.snapshot().find(j => j.label === 'blocked').state, 'Timed out');
  jobs.add('b', 'preempt', stuck, { background: true });
  jobs.add('b', 'high', record(4));
  await wait(10);
  assert.equal(order[3], 4);
  assert.equal(jobs.snapshot().find(j => j.label === 'preempt').state, 'Cancelled');
  const id = jobs.add('a', 'one', stuck);
  jobs.add('a', 'two', stuck);
  jobs.add('b', 'three', stuck);
  jobs.cancel(id);
  await wait(5);
  assert.equal(jobs.active.size, 2);
  jobs.cancel('all');
  await wait(5);
  assert.equal(jobs.active.size, 0);
  assert.equal(jobs.queue.length, 0);
  const inbox = { key: 'sync', folder: 'Inbox' };
  const check = jobs.add('a', 'first', stuck, inbox);
  assert.equal(jobs.add('a', 'duplicate', stuck, inbox), check);
  assert.notEqual(jobs.add('a', 'nested', stuck, { key: 'sync', folder: 'Inbox/Later' }), check);
  assert.equal(jobs.queue.length, 1);
  jobs.cancel('all');
  await wait(5);
}

async function oauth() {
  assert.throws(() => google({ web: {} }));
  assert.throws(() => outlook('invalid'));
  const client = google({ installed: { client_id: 'demo.apps.googleusercontent.com', client_secret: 'test', token_uri: 'untrusted' } });
  assert(!client.token_uri);
  for (const account of [accounts[0], accounts[2]]) {
    let query, response;
    const controller = new AbortController();
    const grant = await authorize(account, client, controller.signal, async url => {
      query = new URL(url).searchParams;
      const callback = new URL(query.get('redirect_uri'));
      assert.equal(callback.hostname, account.provider === 'gmail' ? '127.0.0.1' : 'localhost');
      assert.equal(query.get('code_challenge_method'), 'S256');
      const invalid = await fetch(callback.href + '?code=foo&state=unexpected');
      assert.equal(invalid.status, 400);
      response = fetch(callback.href + '?code=demo&state=' + query.get('state'));
    });
    assert.equal((await response).status, 200);
    assert.equal(grant.code, 'demo');
    assert.equal(crypto.createHash('sha256').update(grant.code_verifier).digest('base64url'), query.get('code_challenge'));
  }
  const controller = new AbortController();
  let cancelled;
  await assert.rejects(authorize(accounts[0], client, controller.signal, url => {
    cancelled = new URL(url).searchParams.get('redirect_uri');
    controller.abort(new Error('cancelled'));
  }), /cancelled/);
  assert(cancelled.startsWith('http://127.0.0.1:'));
  await assert.rejects(fetch(cancelled));
  const original = globalThis.fetch;
  try {
    globalThis.fetch = async (url, options) => {
      assert.equal(url, 'https://oauth2.googleapis.com/token');
      assert.equal(options.redirect, 'error');
      assert.equal(new URLSearchParams(options.body).get('refresh_token'), 'old');
      return { ok: true, json: async () => ({ access_token: 'one', refresh_token: 'new', expires_in: 3600 }) };
    };
    const result = await exchange('gmail', client, { grant_type: 'refresh_token', refresh_token: 'old' }, new AbortController().signal);
    assert.equal(result.refresh, 'new');
  } finally { globalThis.fetch = original; }
}

async function protocol() {
  const data = messageData('a@example.org', { email: 'b@example.org', subject: 'Hi', body: '.\n.test\r\nlast' });
  assert(data.endsWith('\r\n\r\n..\r\n..test\r\nlast\r\n.\r\n'));
  assert.equal(Buffer.from(xoauth('me', 'secret'), 'base64').toString(), 'user=me\x01auth=Bearer secret\x01\x01');
  const sent = [], visible = [];
  const peer = () => ({
    connect: () => ['220 ready'],
    request(command) {
      sent.push(command);
      if (command.startsWith('EHLO')) return ['250-STARTTLS', '250 AUTH XOAUTH2'];
      return [{ STARTTLS: '220 OK', AUTH: '235 OK', NOOP: '250 ok', QUIT: '221 bye' }[command.split(' ')[0]]];
    },
    upgrade() { sent.push('secure'); },
    close() { sent.push('closed'); },
  });
  await check(accounts[2], 'SMTP', 'secret', (name, fn) => { visible.push(name); return step(name, fn); }, peer);
  assert.deepStrictEqual(sent.map(s => s.split(' ')[0]), ['EHLO', 'STARTTLS', 'secure', 'EHLO', 'AUTH', 'NOOP', 'QUIT', 'closed']);
  assert(!visible.join(' ').includes(xoauth(accounts[2].email, 'secret')));
  let count = 0;
  await assert.rejects(check(accounts[2], 'SMTP', 'secret', step, () => ({
    ...peer(), request() { count++; return ['250 AUTH XOAUTH2']; },
  })), /STARTTLS/);
  assert.equal(count, 1);
  const jobs = new Jobs(() => {}, 10);
  jobs.add('demo', 'abort', s => check(accounts[0], 'IMAP', 'demo', s, simulate(true)));
  await wait(30);
  assert.equal(jobs.snapshot()[0].state, 'Timed out');
}

const pem = name => fs.readFileSync(path.join(__dirname, '../crates/node/tests/js/fixtures/tls', name + '.pem'));
const keys = { key: pem('key'), cert: pem('cert') };
async function localImap() {
  const header = 'Subject: =?UTF-8?Q?Caf=C3=A9?=\r\nFrom: Alice <alice@example.org>\r\nTo: Bob <bob@example.org>\r\n\r\n';
  const raw = header + 'First\r\nA4 OK fake tag\r\nLast';
  const server = tls.createServer(keys, socket => {
    socket.write('* OK local test\r\n');
    socket.on('data', chunk => {
      const tag = chunk.toString().slice(0, 2);
      const command = chunk.toString();
      if (command.startsWith('A3 EXAMINE ')) {
        socket.write('* 1 EXISTS\r\n* OK [UIDVALIDITY 123] valid\r\nA3 OK [READ-ONLY] ready\r\n');
      } else if (tag === 'A4') {
        assert(command.includes('BODY.PEEK['));
        const body = command.startsWith('A4 UID FETCH 321 ');
        if (!body) assert(command.startsWith('A4 FETCH 1:1 '));
        const data = body ? raw : header;
        socket.write('* 1 FETCH (FLAGS (\\Flagged) BODY[]<0> {' + data.length + '}\r\n' + data.slice(0, -4));
        setTimeout(() => socket.write(data.slice(-4) + ' UID 321)\r\nA4 OK done\r\n'), 5);
      } else if (command.startsWith('A2 STATUS INBOX')) {
        socket.write('* STATUS INBOX (MESSAGES 1 UNSEEN 1)\r\nA2 OK\r\n');
      } else if (tag === 'A5') {
        socket.end('* BYE logout\r\nA5 OK logout\r\n');
      } else if (chunk.toString().startsWith('A2 LIST ')) {
        socket.write('* LIST (\\Noselect) "." "Archive"\r\n* LIST () "." "Archive.Caf&AOk- &- Tea"\r\n');
        setTimeout(() => socket.write('* LIST () "." INBOX\r\nA2 OK listed\r\n'), 5);
      } else if (tag === 'A2') {
        assert.equal(chunk.toString(), 'A2 STATUS "Archive.Caf&AOk- &- Tea" (MESSAGES UNSEEN)\r\n');
        socket.write('* STATUS "Archive.Caf&AOk- &- Tea" (UNSEEN 3 MESS');
        setTimeout(() => socket.write('AGES 18)\r\nA2 OK\r\n'), 5);
      } else if (tag === 'A3') {
        socket.write('* BYE logout\r\n');
        setTimeout(() => socket.end('A3 OK logout\r\n'), 5);
      } else socket.write('A1 OK\r\n');
    });
  });
  await once(server.listen(0, '127.0.0.1'), 'listening');
  const connect = tls.connect;
  try {
    tls.connect = options => connect({ ...options, ca: pem('ca'), servername: 'localhost' });
    const peer = () => connection('127.0.0.1', server.address().port, 'IMAP');
    let listed, totals;
    await check(accounts[0], 'IMAP', 'fake-token', step, peer, { list: folders => { listed = folders; } });
    assert.deepStrictEqual(listed.map(f => f.path), ['Archive', 'Archive/Café & Tea', 'Inbox']);
    assert.equal(listed[0].selectable, false);
    const result = await check(accounts[0], 'IMAP', 'fake-token', step, peer,
      { folder: listed[1].wire, counts: value => { totals = value; } });
    assert.equal(result, '18 messages · 3 unread');
    assert.deepStrictEqual(totals, { total: 18, unseen: 3 });
    let headers, content;
    const read = options => check(accounts[0], 'IMAP', 'fake-token', step, peer, options);
    await read({ headers: rows => { headers = rows; } });
    assert.equal(headers[0].subject, 'Café');
    assert.equal(headers[0].name, 'Alice');
    assert(headers[0].unread && headers[0].star);
    const body = { uid: headers[0].id, validity: headers[0].validity, publish: value => { content = value; } };
    await read({ body });
    assert(content.text.includes('A4 OK fake tag\nLast'));
    await assert.rejects(read({ body: { ...body, validity: 9 } }), /Mailbox changed/);
  } finally {
    tls.connect = connect;
    server.close();
  }
}

async function localSmtp() {
  const seen = [];
  const server = net.createServer(socket => {
    socket.write('220 local\r\n');
    socket.once('data', hello => {
      seen.push(hello.toString().trim());
      socket.write('250-local\r\n250 STARTTLS\r\n');
      socket.once('data', upgrade => {
        seen.push(upgrade.toString().trim());
        socket.write('220 Go ahead\r\n');
        const secure = new tls.TLSSocket(socket, { ...keys, isServer: true });
        secure.on('data', chunk => {
          const command = chunk.toString().split(/\s/)[0];
          seen.push(command);
          if (command === 'EHLO') {
            secure.write('250-local\r\n');
            setTimeout(() => secure.write('250 AUTH XOAUTH2\r\n'), 5);
          } else if (command === 'AUTH') secure.write('235 ok\r\n');
          else if (command === 'QUIT') secure.end('221 bye\r\n');
          else secure.write('250 ok\r\n');
        });
      });
    });
  });
  await once(server.listen(0, '127.0.0.1'), 'listening');
  const connect = tls.connect, plain = net.connect;
  try {
    net.connect = () => plain({ host: '127.0.0.1', port: server.address().port });
    tls.connect = options => connect({ ...options, ca: pem('ca'), servername: 'localhost' });
    await check(accounts[2], 'SMTP', 'demo', step);
    assert.deepStrictEqual(seen, ['EHLO [127.0.0.1]', 'STARTTLS', 'EHLO', 'AUTH', 'NOOP', 'QUIT']);
  } finally {
    net.connect = plain;
    tls.connect = connect;
    server.close();
  }
}

async function run() {
  for (const test of [scheduler, oauth, protocol, localImap, localSmtp]) {
    await test();
    console.log('ok', test.name);
  }
}
run().catch(e => { console.error(e); process.exitCode = 1; });
