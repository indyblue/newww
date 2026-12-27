// newww --headless --require mail/ui-test.js mail
const { app, shell, ipcMain } = require('newww');
const assert = require('assert');
const fs = require('fs');

// Never use saved clients, leave the machine, or open a real browser.
require('./clients').load = () => ({ gmail: { client_id: 'test.apps.googleusercontent.com' } });
require('./clients').saved = () => [];
let opened;
shell.openExternal = async url => { opened = url; };
require('net').connect = require('tls').connect = () => { throw new Error('Unexpected external connection'); };

app.once('browser-window-created', (_, win) => {
  win.webContents.once('did-finish-load', () => run(win).then(() => {
    console.log('ok fire-chicken desktop flow');
    app.exit(0);
  }, e => { console.error(e); app.exit(1); }));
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
  if (!process.argv.includes('--demo')) {
    const calls = mockConnection();
    assert.equal(await count('.message, .job, #stall, #compose'), 0);
    assert.equal(await count('.tree-row.root'), 1);
    assert.equal(await text('.tree-row.root .name'), 'Local Folders');
    assert.equal(await count('[data-folder="Personal/2025"]'), 0);
    assert.equal(await text('#setup'), 'Add account');
    const live = { email: 'test@example.org', provider: 'gmail' };
    const send = async data => { win.webContents.send('mail', { ...live, ...data }); await wait(100); };
    await send({ folders: [{ path: 'Inbox', wire: 'INBOX', selectable: true }] });
    assert.equal(await text('#title'), 'Inbox');
    const header = { id: 321, validity: 123, name: 'Alice', email: 'alice@example.org',
      to: live.email, subject: 'New message', time: 'Now', unread: true, star: false };
    await send({ path: 'Inbox', counts: { total: 1, unseen: 1 }, headers: [header] });
    assert.equal(await count('.message'), 1);
    assert.equal(await count('.copy'), 0);
    await click('.message');
    assert.deepStrictEqual(calls.map(a => a.slice(2)), [
      ['HEADERS', false, 'Inbox'], ['BODY', false, 'Inbox', 321, 123],
    ]);
    await send({ path: 'Inbox', content: { id: 321, validity: 123,
      html: '<style>bad</style><script>bad</script><p>Only text</p><img src="cid:sample">', partial: false } });
    assert.equal(await text('.copy'), 'Only text');
    assert.equal(await count('#reader img, #reader script, #reader [data-op], #reply'), 0);
    assert.equal(await text(folder(-2, 'Inbox') + ' .badge'), '1');
    await click('#cancelAll');
    await click('#setup');
    assert.equal(await text('#list'), 'Add account');
    console.log('ok clean startup, folder selection, read-only HTML mail and unread counts');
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
