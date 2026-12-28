// Opt-in stress check. Run with newww in the offline test sandbox.
const assert = require('assert');
const fs = require('fs');
const { HeaderIndex } = require('./header-index.ts');
const { readHeaders } = require('./read.ts');
const { Account, MessageList } = require('./model.ts');
const count = 100000;
const folder = new Account(1, 'test', ['Archive'], { value: [] }, undefined, [{ path: 'Archive', selectable: true }]).folder('Archive');
const list = new MessageList(folder);
const step = (_, fn) => fn(new AbortController().signal);
const wait = () => new Promise(resolve => setTimeout(resolve, 0));
const uids = Array.from({ length: count }, (_, i) => 1000000001 + 2 * i);
let sent = 0, fetched = 0, first = 0, last = 0, worst = 0, changed = false;
const unread = id => id % 101 === 0;
const star = id => id % 347 === 0 || (changed && id === uids[333]);
async function send(request) {
  sent++;
  const cmd = request.slice(request.indexOf(' ') + 1);
  if (cmd === 'EXAMINE INBOX') return ['* ' + count + ' EXISTS', '* OK [UIDVALIDITY 17]', '* OK [UIDNEXT ' + (uids.at(-1) + 1) + ']'];
  const [, start, end, operation] = /^(?:UID SEARCH |FETCH )(\d+):(\d+) (.+)/.exec(cmd);
  const ids = uids.slice(Number(start) - 1, Number(end));
  if (cmd.startsWith('UID SEARCH ')) {
    assert(['ALL', 'UNSEEN', 'FLAGGED'].includes(operation));
    const result = operation === 'ALL' ? ids : ids.filter(operation === 'UNSEEN' ? unread : star);
    const reply = '* SEARCH ' + result.reverse().join(' ');
    assert(reply.length < 1024 * 1024);
    return [reply];
  }
  assert(operation.includes('BODY.PEEK'));
  fetched += ids.length;
  await wait();
  return ids.map((id, i) => {
    const raw = 'From: Test <sender@example.org>\r\nSubject: Report ' + id + '\r\nDate: Mon, 4 May 2026 13:21:00 +0000\r\n\r\n';
    const flags = (unread(id) ? '' : '\\Seen') + (star(id) ? ' \\Flagged' : '');
    return '* ' + (Number(start) + i) + ' FETCH (UID ' + id + ' FLAGS (' + flags + ') BODY[HEADER] {' + raw.length + '}\r\n' + raw + ')';
  });
}
function tick() {
  const now = Date.now();
  worst = Math.max(worst, now - last);
  last = now;
}
async function sync(file, name) {
  if (name === 'cold') list.search('report 1000000667');
  const start = Date.now();
  last = start;
  sent = fetched = worst = 0;
  first = undefined;
  const timer = setInterval(tick, 10);
  try {
    const index = new HeaderIndex(file, page => {
      folder.receivePage(page);
      first ??= Date.now() - start;
      if (name === 'cold') assert(list.visible.value.rows.length <= 1);
      else assert(list.visible.value.rows.length >= page.start + page.headers.length);
    });
    await index.restore(step);
    const restore = Date.now() - start;
    if (name === 'audit') index.point.audited = 0;
    await readHeaders(send, 'INBOX', 0, (rows, counts) => index.page(rows, counts), index.cached, undefined, index.point);
    await index.commit(step);
    tick();
    console.log(name, { first, restore, elapsed: Date.now() - start, worst, sent, fetched });
    assert.equal(fetched, name === 'cold' ? count : 0);
    if (name === 'cold') assert(sent >= 402 && sent <= 2001);
    else assert.equal(sent, name === 'audit' ? 10 : 7);
    assert.equal(folder.messages.value.length, count);
    if (name === 'cold') {
      assert.equal(list.visible.value.rows[0].id, uids[333]);
      list.search('');
    }
    for (const i of [0, 333, 49999, count - 1]) {
      const m = folder.messages.value[count - i - 1];
      assert.equal(m.id, uids[i]);
      assert.equal(m.star, star(m.id));
      list.select(m);
      assert.equal(list.current.value.id, m.id);
    }
  } finally { clearInterval(timer); }
}
async function main() {
  fs.mkdirSync(__dirname + '/.private', { recursive: true, mode: 0o700 });
  const dir = fs.mkdtempSync(__dirname + '/.private/large-');
  const file = dir + '/archive.jsonl';
  try {
    await sync(file, 'cold');
    await sync(file, 'warm');
    changed = true;
    await sync(file, 'flags');
    await sync(file, 'audit');
  } finally {
    for (const name of fs.readdirSync(dir)) fs.unlinkSync(dir + '/' + name);
    fs.rmdirSync(dir);
  }
}
main().catch(e => { console.error(e, e.stack); process.exitCode = 1; });
