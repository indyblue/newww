// newww --headless --require mail/ui-test.js mail
const { app, shell, ipcMain } = require('newww');
const assert = require('assert');
const fs = require('fs');

// Never use saved clients, leave the machine, or open a real browser.
const clients = require('./clients');
fs.mkdirSync(clients.privateDir, { recursive: true, mode: 0o700 });
const scratch = fs.mkdtempSync(clients.privateDir + '/ui-');
clients.privateDir = scratch;
function finish(status) {
  for (const folder of fs.readdirSync(scratch)) {
    const dir = scratch + '/' + folder;
    if (fs.statSync(dir).isFile()) { fs.unlinkSync(dir); continue; }
    for (const file of fs.readdirSync(dir)) fs.unlinkSync(dir + '/' + file);
    fs.rmdirSync(dir);
  }
  fs.rmdirSync(scratch);
  app.exit(status);
}
clients.load = () => process.argv.includes('--test-profile') ? { personal: {
  'login@example.org': { client_id: 'test.apps.googleusercontent.com' },
  'next@example.org': { client_id: 'second.apps.googleusercontent.com' },
} } : { gmail: { client_id: 'test.apps.googleusercontent.com' } };
clients.saved = () => [];
let opened;
shell.openExternal = async url => { opened = url; };
require('net').connect = require('tls').connect = () => { throw new Error('Unexpected external connection'); };

app.once('browser-window-created', (_, win) => {
  win.webContents.once('did-finish-load', () => run(win).then(() => {
    console.log('ok fire-chicken desktop flow');
    finish(0);
  }, e => { console.error(e); finish(1); }));
});

async function run(win) {
  const page = win.webContents;
  const js = source => page.executeJavaScript(source);
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
  const element = selector => 'document.querySelector(' + JSON.stringify(selector) + ')';
  const click = async selector => {
    await js(element(selector) + '.click()');
    await wait(35);
  };
  const text = selector => js(element(selector) + '.textContent');
  const count = selector => js('document.querySelectorAll(' + JSON.stringify(selector) + ').length');
  const shot = async name => {
    if (process.env.SHOTS) fs.writeFileSync(process.env.SHOTS + '/' + name + '.png', (await win.capturePage()).toPNG());
  };
  const folder = (index, path) => '[data-index="' + index + '"] [data-folder="' + path + '"]';
  const toggle = (index, path) => '[data-index="' + index + '"][data-path="' + path + '"] > .tree-row > .twist';
  function mockConnection() {
    const calls = [];
    ipcMain.removeHandler('connect');
    ipcMain.handle('connect', (_, ...args) => calls.push(args));
    return calls;
  }
  await wait(200);
  if (process.argv.includes('--test-profile')) {
    const { Credentials } = require('./credentials.ts');
    const profile = new Credentials(scratch);
    const id = 'gmail:test.apps.googleusercontent.com:login@example.org';
    profile.save(id, 'old-fixture');
    await profile.password('', 'test-unlock');
    clients.saved = () => [{ provider: 'gmail', email: 'login@example.org' }];
    let refreshes = 0;
    globalThis.fetch = async (_, options) => {
      refreshes++;
      assert.equal(new URLSearchParams(options.body).get('refresh_token'), 'old-fixture');
      assert.equal(new URLSearchParams(options.body).get('client_id'), 'test.apps.googleusercontent.com');
      return { ok: true, json: async () => ({ access_token: 'fake-access', refresh_token: 'new-fixture', expires_in: 3600 }) };
    };
    await win.loadFile('index.html');
    await wait(180);
    assert.equal(await count('#password input[type=password]'), 1);
    assert.equal(refreshes, 0);
    await click('#password header button');
    assert.equal(await text('#setup'), 'Unlock accounts');
    await click('#setup');
    await js('document.querySelector("#password input").value="test-unlock"');
    await click('#savePassword');
    const deadline = Date.now() + 10000;
    while (await count('#password, .cancel') || !refreshes) {
      if (await count('#password .error')) throw new Error(await text('#password .error'));
      if (Date.now() >= deadline) throw new Error('Timed out unlocking saved accounts');
      await wait(50);
    }
    assert.equal(refreshes, 1);
    assert.equal(opened, undefined);
    assert.equal(profile.get(id), 'new-fixture');
    assert(!(await text('#log')).match(/fixture|test-unlock|fake-access/));
    const calls = mockConnection();
    await click('#setup');
    assert.equal(await count('#pending button'), 1);
    await click('#pending button');
    assert.equal(await js('document.querySelector("#email").value'), 'next@example.org');
    assert.equal(await count('#list'), 1);
    await click('.saved button');
    assert.deepStrictEqual(calls[0], ['gmail', 'login@example.org', 'LIST', true]);
    console.log('ok deferred restore, password unlock, refresh rotation and activity privacy');
    return;
  }
  if (process.argv.includes('--fake-imap')) {
    const set = (selector, value) => js('(() => {const field=' + element(selector) + '; field.value=' +
      JSON.stringify(value) + ';field.dispatchEvent(new Event("change",{bubbles:true}))})()');
    const key = k => js('document.dispatchEvent(new KeyboardEvent("keydown", {key:' + JSON.stringify(k) + ',bubbles:true}))');
    const idle = async (allowFailures = false) => {
      await wait(80);
      const deadline = Date.now() + 5000;
      while (await count('.cancel')) {
        if (Date.now() > deadline) throw new Error('Activity timeout: ' + (await text('#log')).slice(0, 400));
        await wait(50);
      }
      await wait(60);
      const failure = await count('.job .error');
      if (failure && !allowFailures) throw new Error('Activity failure: ' + (await text('#log')).slice(0, 450));
    };
    await idle();
    // A concurrent append or expunge invalidates the current selection.
    // Reopen once, then finish against the stable fixture.
    const imap = require('./fake');
    const original = imap.transport;
    for (const change of ['* 64 EXISTS', '* 3 EXPUNGE']) {
      let attempts = 0;
      imap.transport = email => () => {
        const peer = original(email)();
        const request = peer.request.bind(peer);
        peer.request = async (cmd, ...args) => {
          const lines = await request(cmd, ...args);
          if (cmd.includes(' FETCH 1:13 ') && ++attempts === 1) lines.unshift(change);
          return lines;
        };
        return peer;
      };
      await click('#refresh');
      await idle();
      assert.equal(attempts, 2);
    }
    imap.transport = original;
    await shot('fake');
    assert.equal(await count('.message'), 50);
    assert((await text('#pages')).includes('1–50 of 63'));
    await click('#quick');
    await js('document.querySelector("#messages").scrollTop = 920; document.querySelector("#search").value = "report"; document.querySelector("#search").dispatchEvent(new Event("input"))');
    await wait(80);
    assert.equal(await js('document.querySelector("#messages").scrollTop'), 0);
    await click('#quick');
    await click('#older');
    assert.equal(await count('.message'), 13);
    await click('.message[data-id="1"]');
    await idle();
    assert((await text('.copy')).includes('INBOX / work@example.org / 1'));
    await click('#newer');
    assert.equal(await count('#reader .copy, #reader #mark, .message.chosen'), 0);
    assert.equal(await count('.message'), 50);
    await js('document.querySelectorAll(".message")[1].click(); document.querySelectorAll(".message")[2].click()');
    await idle();
    assert((await text('#reader .copy')).includes('INBOX / work@example.org / 61'));
    assert((await text('#log')).includes('Cancelled'));
    await js('document.querySelectorAll(".message")[3].click(); document.querySelector("#older").click()');
    await idle();
    assert.equal(await count('#reader .copy, #reader #mark, .message.chosen'), 0);
    await click('#newer');
    assert.equal(await count('.tree-row.root'), 3);
    await set('#scope', 'all');
    await set('#terms', 'lighthouse');
    await click('#runSearch');
    await idle();
    await shot('results');
    assert.equal(await count('.message'), 4);
    assert.equal(await count('#reader .copy'), 0);
    const pick = async (location) => {
      const match = await js('Array.from(document.querySelectorAll(".message")).findIndex(m=>m.textContent.includes(' + JSON.stringify(location) + '))');
      assert(match >= 0, location);
      await click('.message:nth-child(' + (match + 1) + ')');
      await idle();
    };
    await pick('work@example.org / Projects');
    assert((await text('.copy')).includes('Projects / work@example.org / 1'));
    await pick('home@example.org / Inbox');
    assert((await text('.copy')).includes('INBOX / home@example.org / 1'));
    await shot('result-reader');
    await js('document.dispatchEvent(new KeyboardEvent("keydown", {key:"k",ctrlKey:true}))');
    assert.equal(await js('document.activeElement.id'), 'terms');
    await key('m');
    await key('a');
    await wait(75);
    assert.equal(await text('#mark'), 'Mark read');
    assert.equal(await count('.message'), 4);
    await js('document.querySelector("#terms").blur()');
    await key('m');
    await idle();
    assert.equal(await text('#mark'), 'Mark unread');
    await key('m');
    await idle();
    assert.equal(await text('#mark'), 'Mark read');
    await key('c');
    await wait(100);
    await shot('copy');
    await set('#newFolder', 'Local/Saved');
    await click('#confirmCopy');
    await idle();
    assert.equal(await count(folder(-1, 'Local/Saved')), 1);
    await click('#archiveOptions');
    await set('#group', 'month');
    await click('#preserve');
    await wait(100);
    await shot('options');
    await click('#saveArchive');
    await wait(100);
    await key('a');
    await idle();
    assert.equal(await count('.message'), 3);
    assert.equal(await count('[data-folder="Archives/2024/2024-06/Inbox"]'), 1);
    await click(folder(-1, 'Local/Saved'));
    await click('.message');
    await idle();
    assert((await text('.copy')).includes('Breakwater'));
    await click('#copy');
    await set('#destination', '-2');
    await wait(100);
    await set('#copyFolder', 'Projects');
    await click('#confirmCopy');
    await idle();
    await click(folder(-2, 'Projects'));
    await idle();
    assert.equal(await count('.message'), 4);
    await click('.message');
    await idle();
    assert((await text('.copy')).includes('INBOX / home@example.org / 1'));
    await set('#terms', 'robin');
    await set('#scope', 'all');
    await click('#runSearch');
    await click('#cancelAll');
    await wait(200);
    assert.equal(await count('.cancel'), 0);
    assert((await text('#log')).includes('Cancelled'));
    // Another client moves an older search hit before this window opens it.
    await click('#exitSearch');
    await set('#terms', 'Lighthouse');
    await set('#scope', 'folder');
    await click('#runSearch');
    await idle(true);
    const peer = require('./fake').transport('work@example.org')();
    const signal = new AbortController().signal;
    await peer.request('A1 SELECT "Projects"', signal);
    await peer.request('A2 UID MOVE 1 "Trash"', signal);
    await click('.message[data-id="1"]');
    await idle(true);
    assert((await text('#reader .error')).includes('no longer available'));
    assert.equal(await count('#reader .copy'), 0);
    await click('#exitSearch');
    await click(folder(-2, 'Inbox'));
    await idle(true);
    await click('#manageFolders');
    assert.equal(await js(element('#connectionLimit') + '.value'), '5');
    await click('[data-show="Archives"]');
    await set('[data-watch="Inbox"]', 'live');
    await set('[data-watch="Projects"]', 'live');
    await set('[data-watch="Trash"]', 'poll');
    await wait(90);
    assert.equal(await count('.folder-option small'), 1);
    await shot('folders');
    const nameLeft = path => js(element('[data-show="' + path + '"]') + '.nextElementSibling.getBoundingClientRect().left');
    assert((await nameLeft('Archives/2024')) > (await nameLeft('Archives')));
    await click('#saveFolders');
    await wait(150);
    assert.equal(await count(folder(-2, 'Archives')), 0);
    assert.equal(await count(folder(-2, 'Archives/2024')), 0);
    assert.equal(await count(folder(-3, 'Archives')), 1);
    assert.equal(await count('.cancel'), 2);
    await wait(2700);
    assert((await text('#log')).includes('checking every minute'));
    await click('#cancelAll');
    await wait(150);
    assert.equal(await count('.cancel'), 0);
    await click('#manageFolders');
    assert.equal(await js(element('[data-watch="Inbox"]') + '.value'), 'live');
    await set('#connectionLimit', '6');
    await click('#showAll');
    assert.equal(await count('.folder-option small'), 0);
    await click('#saveFolders');
    await wait(100);
    assert.equal(await count(folder(-2, 'Archives')), 1);
    assert.equal(await count('.cancel'), 3);
    await click('#cancelAll');
    await wait(1800);
    assert.equal(await count('.cancel'), 0);
    console.log('ok folder visibility, overflow, polling fallback, resume and cancel all');
    console.log('ok offline IMAP UI, result identity, shortcut focus, copies, archive, cancellation and stale results');
    return;
  }
  if (!process.argv.includes('--demo')) {
    const calls = mockConnection();
    assert.equal(await count('.message, .job, #stall, #compose'), 0);
    assert.equal(await count('.tree-row.root'), 1);
    assert.equal(await text('.tree-row.root .name'), 'Local Folders');
    assert.equal(await count('[data-folder="Personal/2025"]'), 0);
    assert.equal(await text('#setup'), 'Add account');
    const live = { email: 'test@example.org', provider: 'gmail' };
    const send = async data => { win.webContents.send('mail', { ...live, ...data }); await wait(100); };
    await click('#fold');
    await send({ folders: [{ path: 'Inbox', wire: 'INBOX', selectable: true }] });
    assert.equal(await text('#title'), 'Inbox');
    await send({ path: 'Inbox', counts: { total: 2, unseen: 1 } });
    assert.equal(await text('#messages .empty'), 'Refresh to load messages');
    assert.equal(await count('#indexStatus'), 0);
    const header = { id: 321, validity: 123, name: 'Alice', email: 'alice@example.org',
      to: live.email, subject: 'New message', time: 'Now', unread: true, star: false };
    await send({ path: 'Inbox', counts: { total: 2, unseen: 1 }, start: 0, cached: true,
      headers: [header, { ...header, id: 320, subject: 'Deleted elsewhere' }] });
    assert.equal(await count('.message'), 2);
    assert((await text('#indexStatus')).includes('Cached'));
    await send({ path: 'Inbox', counts: { total: 1, unseen: 1 }, start: 0, headers: [header] });
    assert.equal(await count('#indexStatus'), 0);
    assert.equal(await count('.message'), 1);
    assert.equal(await count('.copy'), 0);
    await click('.message');
    assert.equal(await count('#activity.folded'), 1);
    await click('#fold');
    assert.deepStrictEqual(calls.map(a => a.slice(2)), [
      ['HEADERS', false, 'Inbox', undefined, undefined, false], ['BODY', false, 'Inbox', 321, 123],
    ]);
    await send({ path: 'Inbox', content: { id: 321, validity: 123,
      parts: [{ html: '<style>bad</style><script>bad</script><p>Only text</p><img src="cid:sample">' }], partial: false } });
    assert.equal(await text('.copy'), 'Only text');
    assert.equal(await count('#reader img, #reader script, #reader [data-op], #reply'), 0);
    const alternatives = (text, html) => send({ path: 'Inbox', content: { id: 321, validity: 123, partial: false,
      parts: [{ text, version: 'plain' }, { html, version: 'html' }] } });
    await alternatives('Please see HTML', '<p>Actual message</p><script>bad</script>');
    assert.equal(await text('.copy'), 'Please see HTML');
    await click('.versions button:last-child');
    assert.equal(await text('.copy'), 'Actual message');
    assert.equal(await js('fireChicken.start().then(data => data.local.preferHtml)'), true);
    await alternatives('Only   text', '<p>Only text</p>');
    assert.equal(await count('.versions'), 1);
    assert.equal(await text('.copy'), 'Only text');
    await click('.versions button');
    assert.equal(await text('.copy'), 'Only   text');
    await send({ path: 'Inbox', content: { id: 321, validity: 123, parts: [{ text: 'Only text' }], partial: false } });
    await send({ path: 'Inbox', counts: { total: 2, unseen: 1 }, start: 0,
      headers: [{ ...header, id: 322, subject: 'New arrival' }] });
    await send({ path: 'Inbox', counts: { total: 2, unseen: 1 }, start: 1, headers: [header] });
    assert.equal(await count('.message'), 2);
    assert.equal(await text('.copy'), 'Only text');
    assert.equal(await text(folder(-2, 'Inbox') + ' .badge'), '1');
    await click('#cancelAll');
    await click('#setup');
    assert.equal(await text('#list'), 'Add account');
    await click('#primaryPassword');
    const pass = 'example password';
    const fill = async (name, value) => js(element('#password input[name="' + name + '"]') + '.value=' + JSON.stringify(value));
    await fill('next', pass);
    await fill('confirm', 'mismatch');
    await click('#savePassword');
    assert((await text('#password .error')).includes('twice'));
    await fill('confirm', pass);
    await click('#savePassword');
    async function saved() {
      const deadline = Date.now() + 10000;
      while (await count('#password')) {
        if (await count('#password .error')) throw new Error(await text('#password .error'));
        if (Date.now() > deadline) throw new Error('Password dialog timeout');
        await wait(50);
      }
    }
    await saved();
    const { Credentials } = require('./credentials.ts');
    assert.equal(new Credentials(scratch).state, 'locked');
    await click('#setup');
    await click('#primaryPassword');
    await fill('current', pass);
    await click('#password input[type=checkbox]');
    await click('#savePassword');
    await saved();
    assert.equal(new Credentials(scratch).state, 'standard');
    console.log('ok clean startup, folder selection, read-only HTML mail, unread counts and primary password');
    return;
  }
  await shot('inbox');
  assert.equal(await count('.message'), 3);
  assert.equal(await count('.cancel'), 3);
  assert.equal(await text('.path'), 'Personal  /  Inbox');
  assert.equal(await text(folder(0, 'Inbox') + ' .badge'), '2');
  await click('#stall');
  await wait(80);
  await click('.jobline .cancel');
  await wait(80);
  assert((await text('#log')).includes('Cancelled'));
  await click('#cancelAll');
  await wait(120);
  assert.equal(await count('.cancel'), 0);
  await click('#setup');
  await wait(100);
  await shot('setup');
  assert(await js('document.querySelector("#settings").open'));
  assert.equal(opened, undefined);
  await js('document.querySelector("#email").value = "test@example.org"');
  await click('#imap');
  await wait(120);
  assert.equal(new URL(opened).host, 'accounts.google.com');
  assert((await text('#log')).includes('Sign in'));
  await click('#cancelAll');
  await wait(100);
  assert.equal(await count('.cancel'), 0);
  console.log('ok activity and sign-in cancellation');

  await click('.message');
  assert.equal(await text(folder(0, 'Inbox') + ' .badge'), '1');
  assert.equal(await text(folder(0, 'All Mail') + ' .badge'), '2');
  assert.equal(await count(folder(0, 'Starred') + ' .badge'), 0);
  assert.equal(await text(folder(1, 'Inbox') + ' .badge'), '2');
  await click('[data-op="star"]');
  await click(folder(0, 'Starred'));
  assert.equal(await count('.message'), 0);
  await click(folder(1, 'Starred'));
  assert.equal(await count('.message'), 1);
  assert.equal(await text('.subject'), 'New type specimens');
  await click(folder(1, 'Inbox'));
  await click('#quick');
  await js('document.querySelector("#search").value = "checklist"; document.querySelector("#search").dispatchEvent(new Event("input"))');
  await wait(50);
  assert.equal(await count('.message'), 1);
  await click(folder(0, 'Inbox'));
  assert.equal(await count('.message'), 3);
  await click('#quick');
  await click('[data-op="copy"]');
  await click(folder(-1, 'Personal'));
  assert.equal(await text('.subject'), 'Postcards from the coast');
  assert(await js('document.querySelector("#refresh").disabled'));
  await click('[data-op="delete"]');
  await click(folder(-1, 'Trash'));
  assert.equal(await count('.message'), 1);
  await click(folder(0, 'Inbox'));
  assert.equal(await count('.message'), 3);
  console.log('ok folder isolation and local archive');

  const old = toggle(2, 'Archives/Old');
  await click(old);
  await click(toggle(2, ''));
  const leaf = folder(2, 'Archives/Old/2025');
  assert(await js(element(leaf) + '.closest("[hidden]") !== null'));
  await click(toggle(2, ''));
  assert(await js(element(leaf) + '.closest("[hidden]") === null'));
  await click(leaf);
  assert.equal(await text('.subject'), 'Old train tickets');
  await click('#refresh');
  await wait(800);
  assert((await text('#log')).includes('STATUS "Archives/Old/2025"'));
  assert.equal(await count(leaf + ' .sync'), 1);
  assert.equal(await count(folder(2, 'Inbox') + ' .sync'), 0);
  await shot('nested');
  await click('#cancelAll');
  await wait(100);
  assert.equal(await count('.sync'), 0);
  console.log('ok nested folder refresh');

  await click(folder(2, 'Inbox'));
  await click('#reply');
  await shot('compose');
  assert.equal(await js('document.querySelector("#from").value'), '2');
  assert.equal(await js('document.querySelector("#to").value'), 'nora.patel@example.org');
  await js('document.querySelector("#body").value = "sample <b>plain text</b>"');
  await click('#send');
  await wait(1100);
  await shot('delivery');
  assert((await text('#log')).includes('smtp-mail.outlook.com'));
  await wait(3800);
  await click(folder(2, 'Sent'));
  assert.equal(await count('.message'), 1);
  assert((await text('.copy')).includes('<b>plain text</b>'));
  await click(folder(0, 'Sent'));
  assert.equal(await count('.message'), 1);
  assert.equal(await text('.subject'), 'Dinner plans');
  mockConnection();
  const live = { email: 'other@example.org', provider: 'gmail' };
  win.webContents.send('mail', { ...live, folders: [
    { path: 'Project/Notes/Jan', wire: 'Project.Notes.Jan', selectable: true },
    { path: 'Inbox', wire: 'INBOX', selectable: true },
  ] });
  await wait(80);
  await click(folder(-2, 'Project/Notes/Jan'));
  assert.equal(await count('.message'), 0);
  assert(await js('document.querySelector("#stall").disabled'));
  win.webContents.send('mail', { ...live, path: 'Project/Notes/Jan', counts: { total: 18, unseen: 3 } });
  await wait(80);
  assert.equal(await text(folder(-2, 'Project/Notes/Jan') + ' .badge'), '3');
  assert.equal(await text('#count'), '18 messages');
  assert.equal(await text(folder(0, 'Inbox') + ' .badge'), '1');
}
