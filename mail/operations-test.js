// Run inside the network-isolated test sandbox with a disposable local directory.
const assert = require('assert');
const fs = require('fs');
const { check, parseList } = require('./protocol.ts');
const { perform, criteria } = require('./operations.ts');
const { archivePath, defaults } = require('./archive.ts');
const { LocalStore } = require('./local.ts');
const fake = require('./fake');
const path = require('path');
fs.mkdirSync(path.join(__dirname, '.private'), { recursive: true, mode: 0o700 });
const dir = fs.mkdtempSync(path.join(__dirname, '.private/test-'));
const account = fake.accounts[0];
const trace = [];
const events = [];
const step = async (label, fn) => {
  trace.push(label);
  return fn(new AbortController().signal);
};
const query = { field: 'TEXT', text: 'lighthouse', flag: 'ALL', since: '', before: '' };
async function headerIndex() {
  const { HeaderIndex, indexFile } = require('./header-index.ts');
  const { readHeaders } = require('./read.ts');
  const file = indexFile(dir, account, 'INBOX');
  assert.notEqual(file, indexFile(dir, fake.accounts[1], 'INBOX'));
  assert.notEqual(file, indexFile(dir, account, 'Projects'));
  let validity = 7, fail = false, rejectSearch = false;
  const uids = Array.from({ length: 503 }, (_, i) => 2 * i + 1);
  const pages = [], commands = [], seen = new Set();
  const send = async line => {
    const cmd = line.slice(line.indexOf(' ') + 1);
    commands.push(cmd);
    if (cmd.startsWith('EXAMINE')) return ['* ' + uids.length + ' EXISTS', '* OK [UIDVALIDITY ' + validity + ']', '* OK [UIDNEXT ' + (uids.at(-1) + 1) + ']'];
    if (cmd === 'LOGOUT') return [];
    if (fail) return ['* 1 EXPUNGE'];
    if (cmd.startsWith('UID SEARCH ')) {
      if (rejectSearch) throw new Error(cmd + ' rejected (A4 NO)');
      const low = Number(/UID (\d+):/.exec(cmd)?.[1] ?? 1);
      return ['* SEARCH ' + uids.filter(id => id >= low && (cmd.endsWith('UNSEEN') ? !seen.has(id) :
        !cmd.endsWith('FLAGGED') || seen.has(id))).reverse().join(' ')];
    }
    const [, uid, ids] = /^(UID )?FETCH ([\d,:]+)/.exec(cmd);
    const [first, last] = ids.split(':').map(Number);
    const selected = uid ? ids.split(',').map(Number) : uids.slice(first - 1, last);
    return selected.map(id => {
      const flags = seen.has(id) ? '\\Seen \\Flagged' : '';
      const meta = '* ' + (uids.indexOf(id) + 1) + ' FETCH (UID ' + id + ' FLAGS (' + flags + ')';
      if (!cmd.includes('BODY.PEEK')) return meta + ')';
      const raw = 'Subject: Test ' + id + '\r\nFrom: A <a@example.org>\r\n\r\n';
      return meta + ' BODY[HEADER] {' + raw.length + '}\r\n' + raw + ')';
    });
  };
  async function sync() {
    pages.length = commands.length = 0;
    const index = new HeaderIndex(file, page => pages.push(page));
    await index.restore(step);
    await readHeaders(send, 'INBOX', uids.length - seen.size, (rows, counts) => index.page(rows, counts), index.cached, undefined, index.point);
    await index.commit(step);
    return pages.filter(p => !p.cached).flatMap(p => p.headers);
  }
  const first = await sync();
  assert.deepStrictEqual(first.map(h => h.id), [...uids].reverse());
  const partialFile = indexFile(dir, account, 'Partial');
  const interrupted = new HeaderIndex(partialFile, () => {});
  interrupted.page(first.slice(0, 50), { total: first.length, unseen: first.length });
  assert(HeaderIndex.pending(partialFile));
  const resumed = new HeaderIndex(partialFile, () => {});
  // A torn tail and a changed flag in the saved prefix must not prevent
  // subsequent pages surviving another interruption.
  fs.appendFileSync(partialFile, '{"headers":[');
  seen.add(first[0].id);
  await resumed.restore(step);
  assert.equal(resumed.cached.size, 50);
  commands.length = 0;
  // A second interruption must not strand the reader at the original 50 rows.
  let restored = 0;
  await assert.rejects(readHeaders(send, 'INBOX', uids.length, (rows, counts) => {
    resumed.page(rows, counts);
    restored += rows.length;
    if (restored > 50) throw Error('Navigate');
  }, resumed.cached), /Navigate/);
  assert.equal(restored, 150);
  const again = new HeaderIndex(partialFile, () => {});
  await again.restore(step);
  assert.equal(again.cached.size, 150);
  assert(again.cached.get(first[0].id).star);
  seen.clear();
  await readHeaders(send, 'INBOX', uids.length, (rows, counts) => again.page(rows, counts), again.cached);
  await again.commit(step);
  const ranges = commands.filter(c => c.includes('BODY.PEEK')).map(c => c.split(' ')[2]);
  assert.equal(ranges.length, 5);
  assert.equal(ranges[0], first.slice(50, 150).map(h => h.id).join(','));
  assert(!HeaderIndex.pending(partialFile));
  const complete = new HeaderIndex(partialFile, () => {});
  await complete.restore(step);
  assert.deepStrictEqual([...complete.cached.keys()], first.map(h => h.id));
  assert.equal(pages[0].headers.length, 50);
  assert.equal(pages.at(-1).start + pages.at(-1).headers.length, first.length);
  assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  assert.deepStrictEqual(await sync(), JSON.parse(JSON.stringify(first)));
  assert(pages[0].cached);
  assert.deepStrictEqual(commands.slice(1), ['UID SEARCH UNSEEN', 'UID SEARCH FLAGGED']);
  assert(!commands.some(c => c.includes('BODY.PEEK')));
  uids.splice(5, 1);
  uids.push(2011);
  seen.add(1);
  const changed = await sync();
  assert.deepStrictEqual(changed.map(h => h.id), [...uids].reverse());
  assert(changed.at(-1).star && !changed.at(-1).unread);
  assert.deepStrictEqual(commands.filter(c => c.includes('BODY.PEEK')).map(c => c.split(' ')[2]), ['2011']);
  assert(commands.includes('UID SEARCH ALL')); // Arrival obscured a removal.
  const unchanged = fs.readFileSync(file, 'utf8');
  assert.deepStrictEqual(await sync(), JSON.parse(JSON.stringify(changed)));
  assert.equal(fs.readFileSync(file, 'utf8'), unchanged);
  seen.add(3);
  await sync();
  const updated = fs.readFileSync(file, 'utf8');
  assert(updated.startsWith(unchanged) && updated.length - unchanged.length < 1024);
  assert(!commands.some(c => c.includes('BODY.PEEK')));
  rejectSearch = true;
  const fallback = await sync();
  assert(fallback.at(-2).star);
  assert.equal(commands.filter(c => c.endsWith('(UID FLAGS)')).length, 2);
  rejectSearch = false;
  fail = true;
  const saved = fs.readFileSync(file, 'utf8');
  await assert.rejects(sync(), /Mailbox changed/);
  assert.equal(fs.readFileSync(file, 'utf8'), saved);
  fail = false;
  validity++;
  uids.length = 2;
  assert.equal((await sync())[0].validity, validity);
  assert(commands.some(c => c.startsWith('FETCH 1:2 ') && c.includes('BODY.PEEK')));
  await sync();
  assert.deepStrictEqual(commands.slice(1), ['FETCH 1:2 (UID FLAGS)']);
  fs.writeFileSync(file, 'broken\n');
  assert.equal((await sync()).length, 2);
  uids.length = 0;
  validity++;
  assert.deepStrictEqual(await sync(), []);
  assert.equal(pages.at(-1).counts.total, 0);
  const empty = new HeaderIndex(file, () => {});
  await empty.restore(step);
  assert.equal(empty.cached.size, 0);
  console.log('ok 503 headers, cached restart, UID and flags refresh, expunge, UIDVALIDITY, corrupt cache and empty folder');
}
async function test() {
  await headerIndex();
  let local = new LocalStore(dir);
  let folders;
  const transport = fake.transport(account.email);
  await check(account, 'IMAP', 'fixture', step, transport, { list: rows => { folders = rows; } });
  const remote = (_, run) => check(account, 'IMAP', 'fixture', step, transport, {
    run: command => run(command, folders),
  });
  const act = request => perform(request, local, step, remote, event => {
    events.push(event);
    if (event.added) folders.push(...event.added);
  });
  const search = { op: 'search', account, query, serial: 1 };
  await act(search);
  const hits = events.filter(e => e.hits?.length);
  assert.deepStrictEqual(hits.map(e => e.path), ['Inbox', 'Projects']);
  const source = { account, id: 1, validity: 87, path: 'Projects' };
  assert.equal(hits[1].hits[0].id, source.id);
  assert(trace.some(line => line.includes('UID SEARCH')));
  await act({ ...search, path: 'Inbox', query: { ...query, field: 'BODY', text: 'café' } });
  assert.equal(events.at(-1).hits.length, 1);
  await act({ ...search, path: 'Inbox', query: { ...query, since: '2024-06-01', before: '2024-06-02', flag: 'SEEN' } });
  assert.equal(events.at(-1).hits.length, 0);
  const broad = { ...search, path: 'Inbox', query: { ...query, field: 'FROM', text: 'robin' } };
  await act(broad);
  assert.equal(events.at(-1).hits.length, 50);
  assert(events.at(-1).more);
  await act({ ...broad, older: { uid: events.at(-1).hits.at(-1).id, validity: 87 } });
  assert.equal(events.at(-1).hits.length, 13);
  assert(!events.at(-1).more);
  assert(criteria({ ...query, field: 'X-GM-RAW', text: 'has:attachment' }).line.endsWith('X-GM-RAW "has:attachment"'));
  const partial = [];
  await assert.rejects(perform(search, local, step, (_, run) => run(async cmd => {
    if (cmd === 'EXAMINE "Projects"') throw Error('EXAMINE rejected');
    return cmd.startsWith('EXAMINE') ? ['* OK [UIDVALIDITY 87]'] : ['* SEARCH'];
  }, folders), event => partial.push(event.path)), /Could not search Projects/);
  assert(partial.includes('Trash'));
  assert.throws(() => criteria({ ...query, text: 'a\r\nLOGOUT' }), /Invalid/);
  assert.throws(() => criteria({ ...query, since: '2025-02-30' }), /YYYY/);
  assert(criteria({ ...query, text: 'a"b\\c' }).line.endsWith('"a\\"b\\\\c"'));
  await assert.rejects(act({ op: 'mark', source: { ...source, validity: 99 }, unread: false }), /Mailbox changed/);
  assert(!trace.some(line => line.includes('UID STORE')));
  await act({ op: 'mark', source, unread: false });
  assert.equal(events.at(-1).unread, false);
  await act({ op: 'copy', source, target: { path: 'Records/June' } });
  local = new LocalStore(dir);
  const saved = local.data.messages[0];
  assert.equal(saved.folder, 'Records/June');
  assert(!saved.unread);
  const ref = { path: saved.folder, id: saved.id, validity: 1 };
  const raw = await local.read(ref);
  assert(raw.toString().includes('café'));
  await act({ op: 'localBody', source: ref });
  assert(events.at(-1).content.parts[0].text.includes('Breakwater'));
  const aborted = new AbortController();
  aborted.abort(new Error('Cancelled'));
  const files = fs.readdirSync(dir).sort();
  await assert.rejects(local.add('Cancelled', saved, raw, aborted.signal), /Cancelled/);
  assert.deepStrictEqual(fs.readdirSync(dir).sort(), files);
  const stale = new LocalStore(dir);
  await act({ op: 'mark', source: ref, unread: true });
  await assert.rejects(stale.add('Old', saved, raw, new AbortController().signal), /another window/);
  assert.deepStrictEqual(fs.readdirSync(dir).sort(), files);
  await act({ op: 'copy', source: ref, target: { account, path: 'Archives' } });
  await act({ ...search, path: 'Archives' });
  assert(events.at(-1).hits[0].unread);
  const uploaded = { account, path: 'Archives', id: events.at(-1).hits[0].id, validity: 87 };
  await act({ op: 'copy', source: uploaded, target: { path: 'Again' } });
  const copy = local.data.messages[0];
  assert.deepStrictEqual(await local.read({ id: copy.id, path: 'Again', validity: 1 }), raw);
  assert(!trace.join(' ').includes('Breakwater'));
  // A MIME attachment extending past the preview limit must survive a copy.
  const mime = Buffer.from([
    'From: Robin <robin@example.org>', 'Subject: Attachment', 'MIME-Version: 1.0',
    'Content-Type: multipart/mixed; boundary="parts"', '', '--parts',
    'Content-Type: text/plain', '', 'See attached', '--parts',
    'Content-Type: application/octet-stream', 'Content-Disposition: attachment; filename="data.bin"',
    'Content-Transfer-Encoding: base64', '', ('AAEC/f7/'.repeat(9) + '\r\n').repeat(7400), '--parts--', '',
  ].join('\r\n'));
  assert(mime.length > 512 * 1024);
  await local.add('Attachments', { ...saved, subject: 'Attachment' }, mime, new AbortController().signal);
  const attached = { path: 'Attachments', id: local.data.messages[0].id, validity: 1 };
  await act({ op: 'copy', source: attached, target: { account, path: 'Trash' } });
  await act({ ...search, path: 'Trash', query: { ...query, field: 'SUBJECT', text: 'Attachment' } });
  const result = events.at(-1).hits[0];
  await act({ op: 'copy', source: { path: 'Trash', account, id: result.id, validity: result.validity }, target: { path: 'Returned' } });
  assert.deepStrictEqual(await local.read({ path: 'Returned', id: local.data.messages[0].id, validity: 1 }), mime);
  console.log('ok server search, pagination, UID checks, local restart and exact IMAP round trip with attachment');

  assert.equal(archivePath(defaults(account), 'Inbox', saved.date), 'Archives/2024');
  assert.equal(archivePath({ ...defaults(account), mode: 'flat' }, 'Inbox'), 'Archives');
  assert.equal(archivePath(defaults(account), 'Inbox'), 'Archives/Undated');
  local.configure(account, { mode: 'month', base: 'Archives', local: false, preserve: true });
  local = new LocalStore(dir);
  await act({ op: 'archive', source, date: saved.date });
  assert(trace.some(s => s.includes('UID MOVE 1 "Archives/2024/2024-06/Projects"')));
  await assert.rejects(act({ op: 'mark', source, unread: true }), /no longer/);
  await act({ op: 'archive', source: ref, date: saved.date });
  assert.equal(local.data.messages.find(m => m.id === ref.id).folder, 'Archives/2024');
  await act({ op: 'copy', source: { ...source, path: 'Inbox' }, target: { account, path: 'Projects' } });
  assert(trace.some(s => s.includes('UID COPY')));
  local.configure(account, { ...defaults(account), local: true });
  await act({ op: 'archive', source: uploaded, date: saved.date });
  assert.equal(local.data.messages[0].folder, 'Archives/2024');
  assert(trace.some(s => s.endsWith('UID EXPUNGE ' + uploaded.id)));
  assert(!trace.some(s => /^A\d+ EXPUNGE/.test(s)));
  const failure = async (_, run) => run(async cmd => {
    if (cmd.startsWith('SELECT')) return ['* OK [UIDVALIDITY 87]'];
    if (cmd === 'CAPABILITY') return ['* CAPABILITY UIDPLUS'];
    if (cmd.includes('RFC822.SIZE')) return ['* 1 FETCH (UID 1 RFC822.SIZE 400 BODY[] {2}\r\nab)'];
    if (cmd.startsWith('UID FETCH')) return ['* 1 FETCH (UID 1 FLAGS ())'];
    throw Error('Unexpected write ' + cmd);
  }, folders);
  await assert.rejects(perform({ op: 'archive', source, date: saved.date }, local, step, failure, () => {}), /Incomplete/);
  assert.throws(() => local.configure(account, { ...defaults(account), base: '../escape' }), /folder names/);
  assert.equal(parseList(['* LIST () "." "A.B"'])[0].delimiter, '.');
  const { liveSlots, watchFolders } = require('./watch.ts');
  const settings = { limit: 5, hidden: ['Trash'], live: ['Inbox', 'Projects'], poll: [] };
  local.preferHtml(true);
  assert.equal(new LocalStore(dir).data.preferHtml, true);
  local.configureFolders(account, settings);
  assert.deepStrictEqual(new LocalStore(dir).data.folders['gmail:' + account.email], settings);
  for (let limit = 4; limit <= 10; limit++) {
    for (let n = 0; n <= 12; n++) for (const poll of [[], ['Trash']]) {
      const slots = liveSlots({ limit, poll, live: Array(n) });
      const connections = Math.min(slots, n) + Number(n > slots || poll.length > 0);
      assert(connections + 3 <= limit && slots >= 0);
    }
  }
  const changes = [], requests = [];
  let rounds = 0;
  const command = async line => {
    requests.push(line);
    if (line === 'CAPABILITY') return ['* CAPABILITY IMAP4rev1 IDLE UNSELECT'];
    if (line.startsWith('STATUS')) return ['* STATUS INBOX (MESSAGES 1 UNSEEN 1 UIDNEXT 4 UIDVALIDITY 7)'];
    if (line.startsWith('EXAMINE')) return ['* 0 EXISTS']; // Persistent STATUS discrepancy still enters IDLE.
    assert.equal(line, 'UNSELECT');
  };
  const peer = { idle: async () => {
    if (rounds++ === 2) throw new Error('Disconnected');
    return rounds === 1;
  } };
  const state = { previous: new Map() };
  await assert.rejects(watchFolders(command, peer, step, state, [{ wire: 'INBOX', path: 'Inbox' }], 'Inbox',
    (_, counts, refresh) => changes.push(refresh)), /Disconnected/);
  assert.deepStrictEqual(changes, [false, true, false]);
  assert.equal(requests.filter(c => c === 'CAPABILITY').length, 1);
  assert.equal(requests.filter(c => c === 'UNSELECT').length, 2);
  console.log('ok folder persistence, connection budgets, repeated IDLE and disconnect');
  console.log('ok mark, copy, archive options, missing messages and incomplete download protection');
}
test().catch(e => { console.error(e, e.stack); process.exitCode = 1; }).finally(() => {
  for (const name of fs.readdirSync(dir)) fs.unlinkSync(path.join(dir, name));
  fs.rmdirSync(dir);
});
