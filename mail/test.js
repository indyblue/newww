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
  const searching = jobs.add('a', 'Search', stuck, { search: true });
  jobs.add('a', 'Open result', record(5));
  await wait(5);
  assert.equal(order.at(-1), 5);
  assert.equal(jobs.snapshot().find(job => job.id === searching).state, 'Running');
  jobs.cancel(searching);
  await wait(5);
  const indexing = jobs.add('a', 'Index', stuck, { index: true, folder: 'Inbox' });
  jobs.add('a', 'Open message', record(6));
  await wait(5);
  assert.equal(order.at(-1), 6);
  assert.equal(jobs.snapshot().find(job => job.id === indexing).state, 'Running');
  jobs.invalidateIndex('a', 'Inbox');
  await wait(5);
  assert.equal(jobs.snapshot().find(job => job.id === indexing).state, 'Cancelled');
  jobs.cancel('all');
  await wait(5);
  const archive = { index: true, folder: 'Archive', key: 'index' };
  let runs = 0;
  jobs.add('a', 'Archive', async step => {
    if (++runs === 1) return stuck(step);
    order.push('resumed');
  }, archive);
  jobs.add('a', 'Inbox', record('newest'), { ...archive, folder: 'Inbox' });
  await wait(10);
  assert.deepStrictEqual(order.slice(-2), ['newest', 'resumed']);
  const again = jobs.add('a', 'Archive', async () => { runs++; await wait(3); }, archive);
  for (let i = 0; i < 3; i++) assert.equal(jobs.add('a', 'Archive', stuck, archive), again);
  await wait(15);
  assert.equal(runs, 4);
  assert.equal(jobs.active.size, 0);
  jobs.add('a', 'Archive', stuck, archive);
  jobs.add('a', 'Inbox', stuck, { ...archive, folder: 'Inbox' });
  jobs.cancel('all');
  await wait(5);
  assert.equal(jobs.queue.length + jobs.active.size, 0);
}

async function credentials() {
  const { Credentials } = require('./credentials.ts');
  const root = path.join(__dirname, '.private');
  fs.mkdirSync(root, { recursive: true, mode: 0o700 });
  const dir = fs.mkdtempSync(path.join(root, 'signins-'));
  const key = path.join(dir, 'login-key.json'), file = path.join(dir, 'logins.json');
  const first = 'gmail:client:a@example.org', second = 'outlook:other:b@example.org';
  const reopen = () => new Credentials(dir);
  try {
    const profile = reopen();
    assert.equal(profile.state, 'standard');
    assert.equal(profile.get(first), undefined);
    profile.save(first, 'fake-first');
    profile.save(second, 'fake-second');
    assert.equal(reopen().get(first), 'fake-first');
    assert.equal(reopen().get('gmail:different:a@example.org'), undefined);
    assert.equal(fs.statSync(dir).mode & 0o777, 0o700);
    for (const name of [key, file]) {
      assert.equal(fs.statSync(name).mode & 0o777, 0o600);
      assert(!fs.readFileSync(name, 'utf8').includes('fake-'));
    }
    const before = fs.readFileSync(file, 'utf8');
    await profile.password('', 'sample password');
    assert.equal(fs.readFileSync(file, 'utf8'), before);
    assert(!fs.readFileSync(key, 'utf8').includes('sample password'));
    const locked = reopen();
    assert.equal(locked.state, 'locked');
    assert.throws(() => locked.get(first), /Unlock/);
    assert.throws(() => locked.save(first, 'overwrite'), /Unlock/);
    await assert.rejects(locked.password('wrong'), /Incorrect/);
    assert.equal(await locked.password('sample password'), 'unlocked');
    locked.save(first, 'rotated');
    assert.equal(locked.get(second), 'fake-second');
    await locked.password('sample password', 'changed');
    const moved = reopen();
    await assert.rejects(moved.password('sample password'), /Incorrect/);
    assert.equal(await moved.password('changed', ''), 'standard');
    assert.equal(reopen().get(first), 'rotated');
    assert.equal(reopen().get(second), 'fake-second');
    const damaged = JSON.parse(fs.readFileSync(file, 'utf8'));
    damaged.tag = Buffer.alloc(16).toString('base64');
    fs.writeFileSync(file, JSON.stringify(damaged));
    assert.throws(() => reopen().get(first), /backup/);
    assert.throws(() => reopen().save(first, 'overwrite'), /backup/);
    fs.unlinkSync(key);
    assert.equal(reopen().state, 'unavailable');
    assert.throws(() => reopen().save(first, 'overwrite'), /backup/);
    assert(!fs.existsSync(key));
  } finally {
    for (const name of fs.readdirSync(dir)) fs.unlinkSync(path.join(dir, name));
    fs.rmdirSync(dir);
  }
}

async function oauth() {
  assert.throws(() => google({ web: {} }));
  assert.throws(() => outlook('invalid'));
  const client = google({ installed: { client_id: 'demo.apps.googleusercontent.com', client_secret: 'test', token_uri: 'untrusted' } });
  assert(!client.token_uri);
  const { forAccount, addPersonal } = require('./clients');
  const registrations = { outlook: { client_id: 'outlook' } };
  const other = { ...client, client_id: 'second.apps.googleusercontent.com' };
  const first = { provider: 'gmail', email: 'First@example.org' };
  const second = { provider: 'gmail', email: 'next@example.org' };
  addPersonal(registrations, first.email, client);
  assert.throws(() => addPersonal(registrations, second.email, client), /another address/);
  addPersonal(registrations, second.email, other);
  assert.equal(forAccount(registrations, first), client);
  assert.equal(forAccount(registrations, second), other);
  assert.equal(forAccount(registrations, { ...second, email: 'missing@example.org' }), undefined);
  assert.equal(forAccount(registrations, { ...first, provider: 'outlook' }), registrations.outlook);
  const work = { provider: 'outlook', email: 'first@example.org' };
  const tenant = '11111111-1111-4111-a111-111111111111';
  const appId = '22222222-2222-4222-a222-222222222222';
  const { addWork } = require('./clients');
  assert.throws(() => addWork(registrations, work.email, appId, '../common'), /tenant/);
  addWork(registrations, work.email, appId, tenant);
  const registered = forAccount(registrations, work);
  assert.equal(registered.tenant, tenant);
  assert.equal(forAccount(registrations, { ...work, email: 'test@hotmail.com' }), registrations.outlook);
  assert.equal(forAccount(registrations, first), client);
  for (const account of [accounts[0], accounts[2], work]) {
    let query, response;
    const controller = new AbortController();
    const grant = await authorize(account, account === work ? registered : client, controller.signal, async url => {
      if (account.provider === 'outlook') assert.equal(new URL(url).pathname,
        '/' + (account === work ? tenant : 'consumers') + '/oauth2/v2.0/authorize');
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
    globalThis.fetch = async (url, options) => {
      assert.equal(url, 'https://login.microsoftonline.com/' + tenant + '/oauth2/v2.0/token');
      const form = new URLSearchParams(options.body);
      assert.equal(form.get('client_id'), appId);
      assert(!form.has('client_secret') && !form.has('tenant'));
      return { ok: true, json: async () => ({ access_token: 'one', refresh_token: 'rotated' }) };
    };
    const rotated = await exchange('outlook', registered, { refresh_token: 'old' }, new AbortController().signal);
    assert.equal(rotated.refresh, 'rotated');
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
  let attempts = 0, closed = 0, mailboxCommands = 0;
  const imap = () => {
    const attempt = ++attempts;
    return {
      connect: () => ['* OK ready'],
      request(line) {
        if (line.startsWith('A1 ')) return attempt === 1 ? new Promise(() => {}) : ['A1 OK authenticated'];
        mailboxCommands++;
        if (line.startsWith('A2 STATUS ')) return ['* STATUS INBOX (MESSAGES 2 UNSEEN 1)', 'A2 OK counts'];
        return ['A3 OK logout'];
      },
      close() { closed++; },
    };
  };
  const log = [];
  const result = await check(accounts[0], 'IMAP', 'secret', (name, fn) => { log.push(name); return step(name, fn); }, imap);
  assert.equal(result, '2 messages · 1 unread');
  assert.deepStrictEqual([attempts, closed, mailboxCommands], [2, 2, 2]);
  assert(log.some(line => line.includes('reconnect')));
  assert(!log.join(' ').includes(xoauth(accounts[0].email, 'secret')));
  attempts = 0;
  await assert.rejects(check(accounts[0], 'IMAP', 'secret', step, () => ({
    ...imap(), request() { return ['A1 NO denied']; },
  })), /rejected/);
  assert.equal(attempts, 1);
  attempts = 0;
  const cancel = new Jobs(() => {});
  const id = cancel.add('test', 'IMAP', s => check(accounts[0], 'IMAP', 'secret', s, imap));
  await wait(10);
  cancel.cancel(id);
  await wait(10);
  assert.equal(cancel.snapshot()[0].state, 'Cancelled');
  assert.equal(attempts, 1);
  const jobs = new Jobs(() => {}, 10);
  jobs.add('demo', 'abort', s => check(accounts[0], 'IMAP', 'demo', s, simulate(true)));
  await wait(30);
  assert.equal(jobs.snapshot()[0].state, 'Timed out');
}

const pem = name => fs.readFileSync(path.join(__dirname, '../crates/node/tests/js/fixtures/tls', name + '.pem'));
const keys = { key: pem('key'), cert: pem('cert') };
async function readConnections() {
  const { ReadConnections } = require('./protocol.ts');
  const sizes = [], steps = [], commands = [];
  const reads = new ReadConnections(n => sizes.push(n));
  let connections = 0, closed = 0, fail = '', latest;
  function peer() {
    const id = ++connections;
    return latest = {
      async connect() { return ['* OK ready']; },
      async request(line) {
        const [tag, op] = line.split(' ');
        commands.push([id, op]);
        if (fail === op) { fail = ''; throw Error('Disconnected'); }
        if (op === 'LIST') return ['* LIST () "/" INBOX', tag + ' OK'];
        if (op === 'STATUS') return ['* STATUS INBOX (MESSAGES 0 UNSEEN 0)', tag + ' OK'];
        if (op === 'EXAMINE') return ['* 0 EXISTS', '* OK [UIDVALIDITY 1]', tag + ' OK'];
        if (op === 'UID') return ['* 1 FETCH (UID 1 BODYSTRUCTURE ("IMAGE" "PNG" NIL NIL NIL "BASE64" 25))', tag + ' OK'];
        assert(['AUTHENTICATE', 'UNSELECT'].includes(op));
        return [tag + ' OK'];
      },
      close() { closed++; },
    };
  }
  const read = (options, a = accounts[0], token = 'first') => check(a, 'IMAP', token,
    (name, fn) => { steps.push(name); return step(name, fn); }, peer, { reads, ...options });
  const headers = { headers() {} };
  const body = { body: { uid: 1, validity: 1, publish() {} } };
  await read({ list() {} });
  await read(headers);
  await read(body);
  assert.equal(connections, 1);
  assert.equal(commands.filter(c => c[1] === 'UNSELECT').length, 2);
  await read(body, accounts[1]);
  assert.equal(sizes.at(-1), 2);
  await read(body, accounts[0], 'rotated');
  assert.equal(connections, 3);
  assert.equal(closed, 1);
  latest.onDisconnect();
  assert.equal(sizes.at(-1), 1);
  fail = 'EXAMINE';
  await read(body, accounts[1]);
  assert.equal(connections, 4);
  assert(steps.some(s => s.startsWith('Reconnect')));
  fail = 'UID';
  await assert.rejects(read(body, accounts[1]), /Disconnected/);
  assert.equal(connections, 4);
  assert.equal(sizes.at(-1), 0);
  fail = 'UNSELECT';
  await read(headers);
  assert.equal(sizes.at(-1), 0);
  await read(headers);
  reads.clear();
  assert.equal(closed, connections);
  const short = new ReadConnections(n => sizes.push(n), 15);
  await read({ ...headers, reads: short });
  await wait(40);
  assert.equal(sizes.at(-1), 0);
  assert.equal(closed, connections);
}

async function sections() {
  const { fields, bodyParts } = require('./sections.ts');
  const { readMail } = require('./read.ts');
  assert.throws(() => fields(['* 1 FETCH (BODY[1] {6}\r\nUID 41 UID 2)'], 41), /no longer available/);
  assert.throws(() => fields(['* 1 FETCH (UID 41 BODY[1] {50}\r\nbad)'], 41), /Invalid/);
  assert.throws(() => bodyParts([]), /Invalid/);
  const text = ['TEXT', 'PLAIN', null, '<body>', null, '8BIT', '30', '1'];
  assert.equal(bodyParts([['IMAGE', 'JPEG'], text, 'RELATED', ['START', '<body>']])[0].section, '2');
  assert.deepStrictEqual(bodyParts([text, 'MIXED', null, ['ATTACHMENT', null]]), []);
  let content;
  const read = structure => readMail(async command => {
    if (command.startsWith('A3 ')) return ['* OK [UIDVALIDITY 9] ready'];
    if (command.startsWith('A4 ')) return ['* 1 FETCH (UID 41 BODYSTRUCTURE ' + structure + ')'];
    if (command === 'A6 LOGOUT') return [];
    assert.equal(command, 'A5 UID FETCH 41 (UID BODY.PEEK[1]<0.524288>)');
    return ['* 1 FETCH (UID 41 BODY[1]<0> "caf=C3=A9")'];
  }, 'INBOX', { uid: 41, validity: 9, publish: c => { content = c; } });
  await read('("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "QUOTED-PRINTABLE" 800000 30)');
  assert(content.partial && content.parts[0].text.includes('café'));
  await read('("APPLICATION" "PDF" NIL NIL NIL "BASE64" 10000000)');
  assert.equal(content.parts.length, 0);

  const calendar = ['TEXT', 'CALENDAR', null, null, null, 'BASE64', '20', '2'];
  assert.deepStrictEqual(bodyParts([...calendar, null, ['ATTACHMENT', null]]), []);
  assert.deepStrictEqual(bodyParts([['TEXT', 'HTML', ...text.slice(2)], calendar, 'ALTERNATIVE']).map(p => p.kind), ['html']);
  const encoded = Buffer.from(['BEGIN:VCALENDAR', 'BEGIN:VEVENT', 'SUMMARY:Standup',
    'DTSTART;TZID="Eastern Standard Time":20261229T100000', 'DTEND:20261229T154500Z',
    'LOCATION:One\\, two', 'DESCRIPTION:Folded', ' text\\nMore', 'ATTACH:ignored',
    'BEGIN:VALARM', 'DESCRIPTION:alarm', 'END:VALARM', 'END:VEVENT', 'END:VCALENDAR'].join('\r\n')).toString('base64');
  const invitation = '(("text" "html" NIL NIL NIL "base64" 0 0)' +
    '("text" "calendar" ("charset" "utf-8" "method" "REQUEST") NIL NIL "base64" ' + encoded.length + ' 10) "alternative")';
  await readMail(async command => {
    if (command === 'A3 EXAMINE INBOX') return ['* OK [UIDVALIDITY 9] ready'];
    if (command === 'A4 UID FETCH 41 (UID BODYSTRUCTURE)') return ['* 1 FETCH (UID 41 BODYSTRUCTURE ' + invitation + ')'];
    assert.equal(command, 'A5 UID FETCH 41 (UID BODY.PEEK[2]<0.' + encoded.length + '>)');
    return ['* 1 FETCH (UID 41 BODY[2]<0> {' + encoded.length + '}\r\n' + encoded + ')'];
  }, 'INBOX', { uid: 41, validity: 9, publish: c => { content = c; } });
  assert.equal(content.parts[0].text, 'Standup\nStarts  2026-12-29 10:00:00 Eastern Standard Time\n' +
    'Ends  2026-12-29 15:45:00Z\nLocation  One, two\n\nFoldedtext\nMore');
}

async function localImap() {
  const header = 'Subject: =?UTF-8?Q?Caf=C3=A9?=\r\nFrom: Alice <alice@example.org>\r\nTo: Bob <bob@example.org>\r\n\r\n';
  const text = 'First\r\nA4 OK fake tag\r\nLast';
  const raw = header + text;
  const html = Buffer.from('<p>Real content · café</p>').toString('base64');
  const structure = '(("APPLICATION" "PDF" NIL NIL NIL "BASE64" 12000000)' +
    '(("TEXT" "PLAIN" NIL NIL NIL "7BIT" ' + text.length + ' 3)' +
    '(("TEXT" "HTML" ("CHARSET" {5}\r\nUTF-8) NIL NIL "BASE64" ' + html.length + ' 1)' +
    '("IMAGE" "PNG" NIL NIL NIL "BASE64" 450000) "RELATED") "ALTERNATIVE")' +
    '("TEXT" "PLAIN" NIL NIL NIL "8BIT" 10 1 NIL ("ATTACHMENT" ("FILENAME" "UID 1.txt"))) "MIXED")';
  const server = tls.createServer(keys, socket => {
    socket.write('* OK local test\r\n');
    let literal, waits = 0;
    socket.on('data', chunk => {
      const tag = chunk.toString().slice(0, 2);
      const command = chunk.toString();
      if (command === 'W1 IDLE\r\n') {
        socket.write('+ idling\r\n');
        if (!waits++) setTimeout(() => socket.write('* 2 EXISTS\r\n'), 10);
      } else if (command === 'DONE\r\n') {
        socket.write('W1 OK idle complete\r\n');
      } else if (literal) {
        literal.data = Buffer.concat([literal.data, chunk]);
        if (literal.data.length < literal.expected.length + 2) return;
        assert.deepStrictEqual(literal.data, Buffer.concat([literal.expected, Buffer.from('\r\n')]));
        socket.write(literal.tag + ' OK accepted\r\n');
        literal = undefined;
      } else if (command.startsWith('A2 APPEND ') || command.startsWith('A3 UID SEARCH ')) {
        const expected = tag === 'A2' ? Buffer.from(raw + ' · café') : Buffer.from('café');
        assert(command.endsWith('{' + expected.length + '}\r\n'));
        literal = { tag, data: Buffer.alloc(0), expected };
        socket.write('+ send literal\r\n');
      } else if (command.startsWith('A3 EXAMINE ')) {
        socket.write('* 1 EXISTS\r\n* OK [UIDVALIDITY 123] valid\r\nA3 OK [READ-ONLY] ready\r\n');
      } else if (command.startsWith('A4 UID FETCH 321 ')) {
        assert.equal(command, 'A4 UID FETCH 321 (UID BODYSTRUCTURE)\r\n');
        socket.write('* 1 FETCH (BODYSTRUCTURE ' + structure + ' UID 321)\r\nA4 OK structure\r\n');
      } else if (command.startsWith('A5 UID FETCH 321 ')) {
        assert.equal(command, 'A5 UID FETCH 321 (UID BODY.PEEK[2.1]<0.' + text.length +
          '> BODY.PEEK[2.2.1]<0.' + html.length + '>)\r\n');
        socket.write('* 1 FETCH (BODY[2.2.1]<0> {' + html.length + '}\r\n' + html +
          ' BODY[2.1]<0> {' + text.length + '}\r\n' + text.slice(0, -4));
        setTimeout(() => socket.write(text.slice(-4) + ' UID 321)\r\nA5 OK done\r\n'), 5);
      } else if (tag === 'A6') {
        socket.end('* BYE logout\r\nA6 OK logout\r\n');
      } else if (tag === 'A4') {
        assert(command.includes('BODY.PEEK['));
        assert(command.startsWith('A4 FETCH 1:1 '));
        const data = header;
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
    await read({ run: async (_, wire) => {
      assert.equal(await wire.idle(step, 1500), true);
      assert.equal(await wire.idle(step, 30), false);
      return 'ok';
    } });
    await read({ headers: rows => { headers = rows; } });
    assert.equal(headers[0].subject, 'Café');
    assert.equal(headers[0].name, 'Alice');
    assert(headers[0].unread && headers[0].star);
    const body = { uid: headers[0].id, validity: headers[0].validity, publish: value => { content = value; } };
    await read({ body });
    assert(content.parts[0].text.includes('A4 OK fake tag\nLast'));
    assert(content.parts[1].html.includes('Real content · café'));
    assert.deepStrictEqual(content.parts.map(p => p.version), ['plain', 'html']);
    assert(!content.partial);
    await assert.rejects(read({ body: { ...body, validity: 9 } }), /Mailbox changed/);
    await read({ run: async command => {
      const message = Buffer.from(raw + ' · café');
      await command('APPEND "INBOX" () {' + message.length + '}', message);
      await command('UID SEARCH CHARSET UTF-8 TEXT {5}', Buffer.from('café'));
      await assert.rejects(async () => command('NOOP\r\nLOGOUT'), /Invalid/);
      return 'ok';
    } });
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
  for (const test of [scheduler, oauth, protocol, readConnections, sections, localImap, localSmtp, credentials]) {
    await test();
    console.log('ok', test.name);
  }
}
run().catch(e => { console.error(e); process.exitCode = 1; });
