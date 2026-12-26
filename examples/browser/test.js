// Drives the browser with pages of a server of its own:
//   newww --headless --require examples/browser/test.js examples/browser
const { app, session } = require('newww');
const assert = require('assert');
const http = require('http');

const pages = {
  '/': '<title>One</title><body style="margin:0"><a href="/two" style="display:block;height:40px">To the second page</a><p>one two one</p><a id="out" href="/two" target="_blank" style="display:block;height:40px">In a new tab</a>',
  '/two': '<title>Two</title><input autofocus>',
};
const server = http.createServer((request, response) => {
  const html = pages[request.url];
  if (html) response.writeHead(200, { 'content-type': 'text/html' }).end(html);
  else if (request.url === '/notes.txt') response.writeHead(200, { 'content-type': 'text/plain; charset=iso-8859-1' }).end(Buffer.from('caf\xe9 <b>', 'latin1'));
  else if (request.url === '/data.bin') response.writeHead(200, { 'content-type': 'application/octet-stream' }).end('data');
  else response.writeHead(404, { 'content-type': 'text/html' }).end(request.url === '/gone' ? '<title>Gone</title>' : '');
});

app.once('browser-window-created', (_event, win) => {
  server.listen(0, '127.0.0.1', () => {
    run(win, `http://127.0.0.1:${/** @type {import('net').AddressInfo} */ (server.address()).port}`).then(
      () => (console.log('All steps passed.'), app.exit(0)),
      (e) => (console.log(e), app.exit(1)),
    );
  });
});

async function run(win, base) {
  const bar = (code) => win.webContents.executeJavaScript(code);
  /** Waits until `f` holds, since pages load in their own time. */
  const until = async (what, f) => {
    for (const end = Date.now() + 5000; ; await new Promise((r) => setTimeout(r, 10))) {
      if (await f()) return console.log(`ok ${what}`);
      assert(Date.now() < end, what);
    }
  };
  const tabs = () => bar(`[...document.querySelectorAll('#tabs > div')].map((e) => e.textContent + (e.className.includes('active') ? '*' : '')).join()`);
  const key = (keyCode, ...modifiers) => {
    for (const type of ['keyDown', 'keyUp']) win.webContents.sendInputEvent({ type, keyCode, modifiers });
  };
  /** The page of the tab in front. */
  const front = () => win.contentView.children.find((v) => v.getVisible()).webContents;
  const click = (page, x, y) => {
    for (const type of ['mouseMove', 'mouseDown', 'mouseUp']) page.sendInputEvent({ type, x, y, button: 'left' });
  };

  await until('starts with a tab', async () => /^[^,]+\*$/.test(await tabs()));
  await bar(`$('address').value = '${base}/'; $('address').focus()`);
  key('Enter');
  await until('address', async () => (await tabs()) === 'One*');
  click(front(), 20, 20);
  await until('link', async () => (await tabs()) === 'Two*');
  assert.strictEqual(await bar(`$('address').value`), base + '/two');
  await bar(`$('back').click()`);
  await until('back', async () => (await tabs()) === 'One*' && !(await bar(`$('forward').disabled`)));

  const [x, y] = await front().executeJavaScript(`(r => [r.x + 5, r.y + 5])(document.getElementById('out').getBoundingClientRect())`);
  click(front(), x, y);
  await until('new tab', async () => (await tabs()) === 'One,Two*');
  key('Tab', 'control');
  await until('next tab', async () => (await tabs()) === 'One*,Two');

  const found = new Promise((resolve) => front().once('found-in-page', (_event, result) => resolve(result)));
  await bar(`$('find').hidden = false; $('find').value = 'one'; $('find').dispatchEvent(new Event('input'))`);
  assert.strictEqual((await found).matches, 2);
  console.log('ok find');

  await bar(`document.querySelector('#tabs button').click()`);
  await until('close', async () => (await tabs()) === 'Two*');
  const go = (path) => bar(`send('go', '${base}${path}')`);
  const text = () => front().executeJavaScript('document.body.textContent');
  await go('/gone');
  await until('error page of the server', async () => (await tabs()) === 'Gone*');
  await go('/<b>none');
  await until('error without a page', async () => (await tabs()) === 'Not loaded*' && (await text()).includes('404'));
  await go('/notes.txt');
  await until('text', async () => (await text()) === 'café <b>');
  const downloads = new Promise((resolve) => session.defaultSession.once('will-download', (event, item) => (event.preventDefault(), resolve(item.getFilename()))));
  await go('/data.bin');
  assert.strictEqual(await downloads, 'data.bin');
  assert.strictEqual(await text(), 'café <b>');
  console.log('ok download');
}
