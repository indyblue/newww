// The shell's own features, each as one test. Run by tests/js.rs.
const { app, BrowserWindow, ipcMain, dialog, Menu, webFrameMain, nativeTheme, protocol, net, nativeImage, globalShortcut, shell, MessageChannelMain, MessagePortMain, utilityProcess } = require('electron');
const { spawn } = require('child_process');
const { pathToFileURL } = require('url');
const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'newww-shell-'));
app.setPath('userData', path.join(dir, 'data'));
app.on('window-all-closed', () => {});
const write = (name, text) => (fs.writeFileSync(path.join(dir, name), text), path.join(dir, name));
const { sleep, within } = require('./harness.js');
const { once } = require('events');

async function open(html, options = {}, preload) {
  const webPreferences = { ...options.webPreferences };
  if (preload) webPreferences.preload = write('preload.js', preload);
  const win = new BrowserWindow({ width: 400, height: 300, ...options, webPreferences });
  await win.loadFile(write('index.html', `<!doctype html><title>t</title><body>${html}`));
  win.js = (code) => win.webContents.executeJavaScript(code);
  return win;
}

const tests = {
  async 'preload keeps Node to itself'() {
    const win = await open(
      '<p id=v></p><script>const seen = [typeof process, typeof require, typeof Buffer]</script>',
      {},
      `const path = require('path');
       addEventListener('DOMContentLoaded', () => { document.getElementById('v').innerText = process.versions.node + Buffer.from('a').toString('hex') + path.sep; });`,
    );
    assert.strictEqual(await win.js('v.textContent'), process.versions.node + '61/');
    assert.deepStrictEqual(await win.js('seen'), ['undefined', 'undefined', 'undefined']);
    await assert.rejects(win.js(`import('fs')`), /nodeIntegration/);
    await assert.rejects(win.js(`document.head.append(Object.assign(document.createElement('script'), { type: 'importmap', text: '{"imports":{"mapped":"node:fs"}}' })); import('mapped')`), /nodeIntegration/);
  },
  async 'preload scripts as modules'() {
    write('part.mjs', `export const late = async () => [process.type, typeof Buffer.from, typeof (await import('electron')).ipcRenderer].join();`);
    write('mixed.js', `import 'node:path'; module.exports = [typeof process.pid, __dirname].join();`);
    const preload = write('preload.mjs', `
      import { contextBridge } from 'electron';
      import { late } from './part.mjs';
      contextBridge.exposeInMainWorld('process', { late, dir: import.meta.dirname, mixed: require('./mixed') });`);
    const win = await open('<script>const seen = [typeof require, typeof Buffer, typeof global]</script>', { webPreferences: { preload } });
    assert.deepStrictEqual(await win.js('seen'), ['undefined', 'undefined', 'undefined']);
    assert.strictEqual(await win.js('process.late()'), 'renderer,function,object');
    assert.strictEqual(await win.js('process.dir'), dir);
    assert.strictEqual(await win.js('process.mixed'), `number,${dir}`);
    // Also in a page from elsewhere, where relative addresses are its own.
    protocol.handle('far', () => new Response('<p>far', { headers: { 'content-type': 'text/html' } }));
    await win.loadURL('far://away/page');
    assert.strictEqual(await win.js('process.late()'), 'renderer,function,object');
    protocol.unhandle('far');
  },
  async 'nodeIntegration'() {
    const win = await open(`<script>const v = require('fs').existsSync(process.cwd())</script>`, { webPreferences: { nodeIntegration: true } });
    assert.strictEqual(await win.js('v'), true);
    write('near.js', 'exports.x = 5');
    assert.deepStrictEqual(await win.js(`[require('./near').x, __dirname, __filename]`), [5, dir, path.join(dir, 'index.html')]);
    assert.strictEqual(await win.js(`import('path').then((p) => p.basename('/a/b'))`), 'b');
  },
  async 'messages'() {
    ipcMain.handle('add', (_e, a, b) => a + b);
    ipcMain.handle('fail', () => { throw new RangeError('no'); });
    ipcMain.on('sync', (e, x) => { e.returnValue = { twice: x * 2 }; });
    ipcMain.on('ping', (e, data) => e.reply('pong', data));
    const win = await open('', {}, `
      const { contextBridge, ipcRenderer } = require('electron');
      contextBridge.exposeInMainWorld('api', {
        add: (a, b) => ipcRenderer.invoke('add', a, b), fail: () => ipcRenderer.invoke('fail'), none: () => ipcRenderer.invoke('none'),
        sync: (x) => ipcRenderer.sendSync('sync', x), silent: () => ipcRenderer.sendSync('nobody'),
        ping: (data) => new Promise((resolve) => { ipcRenderer.once('pong', (_e, d) => resolve(d)); ipcRenderer.send('ping', data); }),
      });`);
    assert.strictEqual(await win.js('api.add(2, 3)'), 5);
    await assert.rejects(win.js('api.fail()'), /Error invoking remote method 'fail': RangeError: no/);
    await assert.rejects(win.js('api.none()'), /No handler registered for 'none'/);
    assert.deepStrictEqual(await win.js('api.sync(21)'), { twice: 42 });
    assert.strictEqual(await win.js('api.silent()'), null);
    const got = await win.js(`api.ping({ map: new Map([[1, new Date(5)]]), bytes: new Uint8Array([1, 2]) })`);
    assert.deepStrictEqual(got, { map: new Map([[1, new Date(5)]]), bytes: new Uint8Array([1, 2]) });
  },
  async 'message ports'() {
    const { port1, port2 } = new MessageChannelMain();
    const win = await open('<script>onmessage = (e) => { [window.port] = e.ports; port.onmessage = (m) => port.postMessage([e.data, e.origin === origin, m.data, m.ports.length]); }</script>', {}, `
      const { ipcRenderer } = require('electron');
      ipcRenderer.on('port', (e, message) => window.postMessage(message, '*', e.ports));
      ipcRenderer.on('make', () => { const { port1, port2 } = new MessageChannel(); port1.onmessage = (e) => port1.postMessage(e.data + 1); ipcRenderer.postMessage('made', { a: 1 }, [port2]); });`);
    const next = (port, event = 'message') => within(once(port, event), event);
    win.webContents.postMessage('port', 'hello', [port1]);
    // Waits until the port is started.
    port2.postMessage(new Map([[1, 2]]));
    port2.postMessage('more', [new MessageChannelMain().port1]);
    port2.start();
    assert.deepStrictEqual((await next(port2))[0].data, ['hello', true, new Map([[1, 2]]), 0]);
    assert.deepStrictEqual((await next(port2))[0].data, ['hello', true, 'more', 1]);
    assert.throws(() => win.webContents.postMessage('port', '', [{}]), /Port at index 0 is not a valid port/);

    const made = within(once(ipcMain, 'made'), 'the port');
    win.webContents.send('make');
    const [event, message] = await made;
    assert.deepStrictEqual([message, event.ports.length, event.ports[0] instanceof MessagePortMain], [{ a: 1 }, 1, true]);
    event.ports[0].start();
    event.ports[0].postMessage(41);
    assert.strictEqual((await next(event.ports[0]))[0].data, 42);
    const closed = next(port2, 'close');
    win.destroy();
    await closed;
  },
  async 'the language of the system'() { // js.rs sets it
    const used = () => new Intl.NumberFormat().resolvedOptions().locale;
    assert.deepStrictEqual([app.getLocale(), app.getLocaleCountryCode(), used()], ['en-GB', 'GB', 'en-GB']);
    const win = new BrowserWindow({ show: false });
    await win.loadURL('about:blank');
    assert.deepStrictEqual(await win.webContents.executeJavaScript(`[navigator.language, ...navigator.languages, (${used})()]`), ['en-GB', 'en-GB', 'en-GB']);
    win.destroy();
  },
  async 'handlers for files, and older forms'() {
    write('real.html', '<title>real</title><script src="more.js"></script>');
    write('more.js', 'document.title += "?"');
    protocol.handle('file', async (request) => {
      const text = await (await net.fetch(request.url, { bypassCustomProtocolHandlers: true })).text();
      return new Response(text.replace('?', '!'));
    });
    const win = new BrowserWindow({ show: false });
    await win.loadFile(path.join(dir, 'real.html'));
    assert.strictEqual(await win.webContents.executeJavaScript('document.title'), 'real!');
    protocol.unhandle('file');
    await win.loadFile(path.join(dir, 'real.html'));
    assert.strictEqual(await win.webContents.executeJavaScript('document.title'), 'real?');

    protocol.interceptStringProtocol('file', (request, done) => done({ mimeType: 'text/html', data: `<title>${path.basename(request.url)}</title>` }));
    await win.loadFile(path.join(dir, 'none.html'));
    assert.strictEqual(await win.webContents.executeJavaScript('document.title'), 'none.html');
    assert.ok(protocol.isProtocolIntercepted('file') && protocol.uninterceptProtocol('file'));
    protocol.registerBufferProtocol('old', (request, done) => done(Buffer.from(request.url)));
    assert.strictEqual(await (await net.fetch('old://x/y')).text(), 'old://x/y');
    protocol.unregisterProtocol('old');
  },
  async 'utility processes'() {
    const script = write('helper.js', `
      require('electron').net.isOnline();
      const { parentPort } = process;
      parentPort.on('message', ({ data, ports: [port] }) => {
        if (data === 'leave') process.exit(3);
        if (!port) return parentPort.postMessage([data, process.argv.slice(2), process.env.A, process.type, typeof process.send]);
        port.on('message', (e) => { port.postMessage([data, e.data, e.ports.length]); e.ports[0]?.postMessage('nested'); });
        port.start();
      });`);
    const child = utilityProcess.fork(script, ['x'], { env: { A: '1' }, serviceName: 'helper' });
    child.postMessage(new Set([1n]));
    await within(once(child, 'spawn'), 'the start');
    assert.ok(child.pid > 0);
    assert.deepStrictEqual((await within(once(child, 'message'), 'an answer'))[0], [new Set([1n]), ['x'], '1', 'utility', 'undefined']);

    // A window talks with the process directly.
    const { port1, port2 } = new MessageChannelMain();
    const win = await open('', {}, `require('electron').ipcRenderer.on('port', (e) => {
      const { port1, port2 } = new MessageChannel();
      window.got = []; port1.onmessage = (m) => got.push(m.data);
      e.ports[0].onmessage = (m) => got.push(m.data);
      e.ports[0].postMessage('from the page', [port2]);
    });`);
    child.postMessage('hello', [port1]);
    win.webContents.postMessage('port', null, [port2]);
    for (let i = 0; i < 100 && (await win.js('window.got?.length ?? 0')) < 2; i++) await sleep(10);
    assert.deepStrictEqual(await win.js('got'), [['hello', 'from the page', 1], 'nested']);

    const gone = once(app, 'child-process-gone');
    child.postMessage('leave');
    assert.deepStrictEqual(await within(once(child, 'exit'), 'the end'), [3]);
    assert.strictEqual((await gone)[1].name, 'helper');
    assert.strictEqual(child.pid, undefined);
    // Our own program as Node.
    const node = require('child_process').fork(write('plain.js', 'process.send([process.argv.length, process.type])'), { serialization: 'advanced' });
    assert.deepStrictEqual((await within(once(node, 'message'), 'fork'))[0], [2, undefined]);
  },
  async 'remote'() {
    globalThis.shared = { list: [1, 2], later: async (x) => x * 2, fail() { throw new RangeError('no'); } };
    const win = await open('', { webPreferences: { nodeIntegration: true }, title: 'far' });
    const js = (code) => win.js(`(async () => { const { remote } = require('electron'); ${code} })()`);
    assert.strictEqual(await js('return remote.getCurrentWindow().id'), win.id);
    assert.strictEqual(await js('return remote.getCurrentWindow() === remote.BrowserWindow.fromId(remote.getCurrentWindow().id)'), true);
    assert.strictEqual(await js('return remote.app.getPath("userData")'), app.getPath('userData'));
    assert.deepStrictEqual(await js('const s = remote.getGlobal("shared"); return [s.list, await s.later(4)]'), [[1, 2], 8]);
    await assert.rejects(js('remote.getGlobal("shared").fail()'), /RangeError: no|no/);
    // Such a module contains itself.
    assert.strictEqual(await js('return remote.require("path").posix.posix.join("a", "b")'), 'a/b');
    assert.deepStrictEqual(await js('remote.getGlobal("shared").more = 1; return Object.keys({ ...remote.getGlobal("shared") })'), ['list', 'later', 'fail', 'more']);
    assert.strictEqual(globalThis.shared.more, 1);
    await js(`window.sizes = []; const w = remote.getCurrentWindow(); w.on('resize', () => sizes.push(w.getSize()[0])); w.setSize(500, 300)`);
    await sleep(50);
    assert.deepStrictEqual(await win.js('sizes'), [500]);
    await js(`const { Menu } = require('@electron/remote');
      Menu.setApplicationMenu(Menu.buildFromTemplate([{ label: 'A', submenu: [{ label: 'B', click: (item) => { window.picked = item.label } }] }]))`);
    Menu.getApplicationMenu().items[0].submenu.items[0].click(Menu.getApplicationMenu().items[0].submenu.items[0]);
    await sleep(50);
    assert.strictEqual(await win.js('picked'), 'B');
    Menu.setApplicationMenu(null);
  },
  async 'custom protocols'() {
    write('style.css', 'p { color: rgb(1, 2, 3) }');
    protocol.handle('app', async (request) => {
      const { pathname } = new URL(request.url);
      if (pathname === '/') return new Response('<!doctype html><title>x</title><link rel=stylesheet href=/style.css><p>hi<script type=module>import v from "./v.js"; window.v = v</script>');
      if (pathname === '/v.js') return new Response('export default 42');
      if (pathname === '/style.css') return net.fetch(pathToFileURL(path.join(dir, pathname)).href);
      return new Response('', { status: 404 });
    });
    const win = new BrowserWindow();
    await win.loadURL('app://bundle/');
    const js = (code) => win.webContents.executeJavaScript(code);
    assert.strictEqual(win.webContents.getURL(), 'app://bundle/');
    assert.strictEqual(await js('getComputedStyle(document.querySelector("p")).color'), 'rgb(1, 2, 3)');
    assert.strictEqual(await js('window.v'), 42);
    await assert.rejects(win.loadURL('app://bundle/none'), /404/);
    await assert.rejects(win.loadURL('other://x/'), /unsupported URL scheme 'other'/);
    assert.strictEqual((await net.fetch(pathToFileURL(path.join(dir, 'style.css')).href)).headers.get('content-type'), 'text/css');
  },
  async 'single instance'() {
    const main = write('second.js', `
      const { app } = require('electron');
      app.setPath('userData', ${JSON.stringify(app.getPath('userData'))});
      const first = app.requestSingleInstanceLock({ hello: 1 });
      console.log(first);
      app.exit(0);`);
    const run = (...args) => new Promise((resolve, reject) => {
      const child = spawn(process.execPath, ['--headless', main, ...args]);
      let out = '';
      child.stdout.on('data', (d) => (out += d));
      child.stderr.on('data', (d) => (out += d));
      child.on('error', reject).on('close', () => resolve(out.trim()));
    });
    assert.strictEqual(app.requestSingleInstanceLock(), true);
    assert.strictEqual(app.requestSingleInstanceLock(), true);
    const second = new Promise((resolve) => app.once('second-instance', (_e, ...rest) => resolve(rest)));
    assert.strictEqual(await run('--open', 'x'), 'false');
    const [argv, cwd, data] = await second;
    assert.deepStrictEqual(argv.slice(-2), ['--open', 'x']);
    assert.strictEqual(cwd, process.cwd());
    assert.deepStrictEqual(data, { hello: 1 });
    app.releaseSingleInstanceLock();
    assert.strictEqual(await run(), 'true');
  },
  async 'frameless windows'() {
    const win = await open(`<style>body { margin: 0 } header { height: 40px; -webkit-app-region: drag } button { -webkit-app-region: no-drag }</style>
      <header><button id=b>x</button></header><script>var clicks = []; onclick = (e) => clicks.push(e.target.id || e.target.localName)</script>`, { frame: false });
    const click = (x, y) => {
      for (const type of ['mouseDown', 'mouseUp']) win.webContents.sendInputEvent({ type, x, y });
    };
    click(10, 15); // the button
    click(200, 20); // the header, which moves the window
    assert.deepStrictEqual(await win.js('clicks'), ['b']);
    assert.strictEqual(win.isMaximized(), false);
    click(200, 20);
    await sleep(20);
    assert.strictEqual(win.isMaximized(), true);
  },
  async 'hidden menu bars'() {
    let picked = 0;
    const menu = Menu.buildFromTemplate([{ label: 'A', submenu: [{ label: 'B', accelerator: 'Ctrl+B', click: () => picked++ }] }]);
    const win = await open('', { autoHideMenuBar: true });
    const height = () => win.js('innerHeight');
    win.setMenu(menu);
    assert.strictEqual(await height(), 300);
    win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'B', modifiers: ['control'] });
    for (const type of ['keyDown', 'keyUp']) win.webContents.sendInputEvent({ type, keyCode: 'Alt' });
    assert.ok((await height()) < 300);
    assert.strictEqual(picked, 1);
    win.setMenuBarVisibility(false);
    assert.strictEqual(await height(), 300);
  },
  async 'keys before the page'() {
    const win = await open('<script>var keys = []; onkeydown = (e) => keys.push(e.key)</script>');
    const press = (keyCode, ...modifiers) => win.webContents.sendInputEvent({ type: 'keyDown', keyCode, modifiers });
    let count = 0;
    assert.strictEqual(globalShortcut.register('Ctrl+Shift+K', () => count++), true);
    assert.strictEqual(globalShortcut.isRegistered('Ctrl+Shift+K'), true);
    const seen = [];
    const listener = (e, input) => (seen.push(input.key), input.key === 'x' && e.preventDefault());
    win.webContents.on('before-input-event', listener);
    await sleep(5);
    press('K', 'control', 'shift');
    press('x');
    press('y');
    assert.deepStrictEqual(await win.js('keys'), ['y']);
    assert.deepStrictEqual([count, seen], [1, ['x', 'y']]);
    win.webContents.off('before-input-event', listener);
    globalShortcut.unregisterAll();
    await sleep(5);
    press('x');
    press('K', 'control', 'shift');
    assert.deepStrictEqual(await win.js('keys'), ['y', 'x', 'K']);
    assert.strictEqual(seen.length, 2);
  },
  async 'before unload'() {
    const { app, ipcMain } = require('newww');
    const win = await open('<title>a</title>');
    const closes = (w) => new Promise((resolve) => w.once('closed', resolve));
    const prevented = () => new Promise((resolve) => win.webContents.once('will-prevent-unload', resolve));
    await win.js(`(onbeforeunload = () => false, 0)`);
    let stays = prevented();
    await assert.rejects(win.webContents.loadHTML('<title>b</title>'), /ERR_ABORTED/);
    await stays;
    stays = prevented();
    app.quit();
    await stays;
    await sleep(5);
    assert.ok(!win.isDestroyed(), 'a page can stop the app from quitting');
    await win.js(`(onbeforeunload = null, addEventListener('beforeunload', (e) => (e.returnValue = 'no')), 0)`);
    win.webContents.once('will-prevent-unload', (e) => e.preventDefault());
    let closed = closes(win);
    win.close();
    await closed;

    const saving = await open('', {}, `addEventListener('beforeunload', () => require('electron').ipcRenderer.send('last-words', 'bye'))`);
    const words = new Promise((resolve) => ipcMain.once('last-words', (_event, text) => resolve(text)));
    closed = closes(saving);
    saving.close();
    await closed;
    assert.strictEqual(await words, 'bye');
  },
  async 'trash'() {
    process.env.XDG_DATA_HOME = path.join(dir, 'share');
    for (const text of ['one', 'two']) await shell.trashItem(write('old ä.txt', text));
    const trash = path.join(dir, 'share/Trash');
    assert.strictEqual(fs.readFileSync(path.join(trash, 'files/old ä.2.txt'), 'utf8'), 'two');
    assert.match(fs.readFileSync(path.join(trash, 'info/old ä.txt.trashinfo'), 'utf8'), /^\[Trash Info\]\nPath=\/.*old%20%C3%A4\.txt\nDeletionDate=\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\n$/);
    assert.ok(!fs.existsSync(path.join(dir, 'old ä.txt')));
    await assert.rejects(shell.trashItem(path.join(dir, 'none')), /ENOENT/);
    assert.deepStrictEqual(fs.readdirSync(path.join(trash, 'info')).length, 2);
  },
  async 'pictures'() {
    const win = await open('<style>html { background: #f00 }</style>');
    const all = await win.capturePage();
    assert.deepStrictEqual(all.getSize(), { width: 400, height: 300 });
    const part = await win.capturePage({ x: 10, y: 10, width: 40, height: 20 });
    assert.deepStrictEqual(part.getSize(), { width: 40, height: 20 });
    assert.deepStrictEqual(part.resize({ width: 20 }).getSize(), { width: 20, height: 10 });
    assert.deepStrictEqual(nativeImage.createFromDataURL(part.toDataURL()).getSize(), part.getSize());
    assert.ok(nativeImage.createFromPath('/does/not/exist').isEmpty());
  },
  async 'paper'() {
    const win = await open(`<style>body { margin: 0; transition: color 1s } p { height: 100px; margin: 0 }
      @media print { .screen { display: none } p { color: #0000ff } }</style>
      <a href="https://example.com/a">link</a><p class=screen>hidden</p>` + '<p>Words</p>'.repeat(20) + `<script>
      var told = []; onbeforeprint = () => told.push('before'); onafterprint = () => told.push('after'); onresize = () => told.push('resize');</script>`);
    await win.js(`document.title = 'Zwölf'`);
    const { inflateSync } = require('zlib');
    const read = (pdf) => {
      const raw = pdf.toString('latin1');
      const streams = [...raw.matchAll(/FlateDecode\/Length (\d+)>>stream\n/g)].map((m) => inflateSync(pdf.subarray(m.index + m[0].length, m.index + m[0].length + +m[1])).toString('latin1'));
      return { raw, streams, pages: +/\/Count (\d+)/.exec(raw)[1] };
    };
    const all = read(await win.webContents.printToPDF({ pageSize: 'A4' }));
    assert.strictEqual(all.pages, 2);
    assert.match(all.raw, /MediaBox\[0 0 595\.\d+ 841\.\d+\]/);
    assert.match(all.raw, /\/URI\(https:\/\/example\.com\/a\)/);
    assert.ok(all.raw.includes(`feff${Buffer.from('Zwölf', 'utf16le').swap16().toString('hex')}`));
    assert.strictEqual(all.streams.filter((s) => s.includes('0 0 1 rg')).length, 2);
    assert.strictEqual(all.streams.join().match(/<0057>/g).length, 1, 'W can be found as text');
    assert.strictEqual(read(await win.webContents.printToPDF({ pageSize: 'A4', pageRanges: '2' })).pages, 1);
    await win.js(`document.head.insertAdjacentHTML('beforeend', '<style>@page { size: 100px 200px; margin: 0 }</style>')`);
    const small = await win.webContents.printToPDF({ preferCSSPageSize: true });
    assert.match(small.toString('latin1'), /MediaBox\[0 0 75\.0+ 150\.0+\]/);
    await assert.rejects(win.webContents.printToPDF({ pageSize: 'B9' }), /pageSize/);
    await win.webContents.settle();
    assert.deepStrictEqual(await win.js('told'), ['before', 'after', 'before', 'after', 'before', 'after']);
    assert.strictEqual(await win.js(`getComputedStyle(document.querySelector('p')).display + getComputedStyle(document.querySelector('p:last-of-type')).color`), 'blockrgb(0, 0, 0)');
    const key = await win.webContents.insertCSS('p { color: red }');
    assert.strictEqual(await win.js(`getComputedStyle(document.querySelector('p')).color`), 'rgb(255, 0, 0)');
    await win.webContents.removeInsertedCSS(key);
    assert.strictEqual(await win.js(`getComputedStyle(document.querySelector('p')).color`), 'rgb(0, 0, 0)');
  },
  async 'clipboard'() {
    const { clipboard } = require('electron');
    const red = await (await open('<style>html { background: #f00 }</style>', { backgroundColor: '#800000ff' })).capturePage({ x: 0, y: 0, width: 4, height: 2 });
    assert.strictEqual(BrowserWindow.getAllWindows().at(-1).getBackgroundColor(), '#0000ff');
    clipboard.write({ text: 'plain', html: '<b>rich</b>', image: red });
    assert.deepStrictEqual(clipboard.availableFormats(), ['text/plain', 'text/html', 'image/png']);
    assert.strictEqual(clipboard.read('text/html'), '<b>rich</b>');
    assert.deepStrictEqual([clipboard.readText(), clipboard.readHTML(), clipboard.readImage().getSize()], ['plain', '<b>rich</b>', { width: 4, height: 2 }]);
    const win = await open(
      `<div id=e contenteditable></div><script>var got; e.addEventListener('paste', (ev) => got = [...ev.clipboardData.types])</script>`,
      {},
      `const { clipboard } = require('electron'); globalThis.board = clipboard;`,
    );
    await win.js('e.focus()');
    win.webContents.paste();
    await win.webContents.settle();
    assert.deepStrictEqual(await win.js('[got, e.innerHTML, board.readHTML()]'), [['text/plain', 'text/html', 'Files'], '<b>rich</b>', '<b>rich</b>']);
    win.webContents.pasteAndMatchStyle();
    await win.webContents.settle();
    assert.strictEqual(await win.js('e.textContent'), 'richplain');
    clipboard.writeBuffer('application/x-mine', Buffer.from([1, 2]));
    assert.ok(clipboard.has('application/x-mine') && !clipboard.has('text/plain'));
    assert.deepStrictEqual([...clipboard.readBuffer('application/x-mine')], [1, 2]);
    clipboard.writeBookmark('Title', 'https://example.com/');
    assert.deepStrictEqual(clipboard.readBookmark(), { title: 'Title', url: 'https://example.com/' });
    clipboard.clear();
    assert.deepStrictEqual([clipboard.readText(), clipboard.readImage().isEmpty(), clipboard.availableFormats()], ['', true, []]);
  },
  async 'settling in spite of an endless animation'() {
    const win = await open('<style>@keyframes a { to { transform: rotate(1turn) } } p { animation: a 1s infinite }</style><p>x</p>');
    await win.webContents.settle();
  },
  async 'dropped files'() {
    const win = await open(`<div id=zone style="height:200px"></div><script>
      var names = [];
      zone.ondragover = (e) => e.preventDefault();
      zone.ondrop = async (e) => { e.preventDefault(); for (const f of e.dataTransfer.files) names.push(f.name, await f.text()); };
    </script>`);
    win.webContents.sendInputEvent({ type: 'dropFiles', x: 50, y: 50, files: [write('note.txt', 'hello')] });
    await sleep(50);
    assert.deepStrictEqual(await win.js('names'), ['note.txt', 'hello']);
  },
  async 'page events reach the window'() {
    const win = await open('');
    const titles = [];
    win.on('page-title-updated', (_e, t) => titles.push(t));
    await win.js(`document.title = 'new'`);
    await sleep(20);
    assert.deepStrictEqual([titles, win.getTitle()], [['new'], 'new']);
    const stop = new Promise((resolve) => win.webContents.on('will-navigate', (e, url) => (e.preventDefault(), resolve(url))));
    await win.js(`location.href = 'https://example.com/'`);
    assert.strictEqual(await stop, 'https://example.com/');
    win.webContents.setWindowOpenHandler(({ url }) => (titles.push(url), { action: 'deny' }));
    await win.js(`void window.open('https://example.com/a')`);
    await sleep(20);
    assert.strictEqual(titles[1], 'https://example.com/a');
  },
  async 'closing can be prevented'() {
    const win = await open('');
    win.once('close', (e) => e.preventDefault());
    win.close();
    assert.strictEqual(win.isDestroyed(), false);
    const closed = new Promise((resolve) => win.once('closed', resolve));
    win.close();
    await closed;
    assert.strictEqual(win.isDestroyed(), true);
  },
  async 'message box'() {
    app.once('dialog-created', (_e, box) => box.webContents.once('did-finish-load', async () => {
      await box.webContents.settle();
      box.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' });
    }));
    const { response } = await dialog.showMessageBox({ message: 'Sure?', buttons: ['Yes', 'No'], cancelId: 1 });
    assert.strictEqual(response, 1);
  },
  async 'menu shortcuts'() {
    let hits = 0;
    const win = await open('');
    win.setMenu(Menu.buildFromTemplate([{ label: 'A', submenu: [{ label: 'Hit', accelerator: 'CmdOrCtrl+Shift+K', click: () => hits++ }] }]));
    win.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'k', modifiers: ['control', 'shift'] });
    await sleep(50);
    assert.strictEqual(hits, 1);
  },
  async 'theme'() {
    const win = await open('');
    const dark = `matchMedia('(prefers-color-scheme: dark)').matches`;
    assert.strictEqual(await win.js(dark), false);
    nativeTheme.themeSource = 'dark';
    await sleep(20);
    assert.strictEqual(await win.js(dark), true);
    nativeTheme.themeSource = 'system';
  },
  async 'find in page'() {
    const win = await open('<p>One fish, two FISH<p>red fi<b>sh</b><p>blue');
    const find = (...args) => new Promise((resolve) => {
      win.webContents.once('found-in-page', (_e, r) => resolve(r));
      win.webContents.findInPage(...args);
    });
    const first = await find('fish');
    assert.deepStrictEqual([first.matches, first.activeMatchOrdinal], [3, 1]);
    assert.strictEqual((await find('fish')).activeMatchOrdinal, 2);
    assert.strictEqual((await find('fish', { forward: false })).activeMatchOrdinal, 1);
    assert.strictEqual((await find('FISH', { matchCase: true })).matches, 1);
    win.webContents.stopFindInPage('keepSelection');
    assert.strictEqual(await win.js('String(getSelection())'), 'FISH');
  },
  async 'downloads'() {
    const session = require('electron').session.defaultSession;
    const next = (setUp) => new Promise((resolve) => session.once('will-download', (event, item) => {
      item.once('done', (_e, state) => resolve({ item, state }));
      setUp(item, event);
    }));
    const to = path.join(dir, 'saved.csv');
    const win = await open('<a id=a download="a/b.csv">x</a>');
    let done = next((item) => item.setSavePath(to));
    await win.js(`a.href = URL.createObjectURL(new Blob(['1,2'], { type: 'text/csv' })); a.click(); URL.revokeObjectURL(a.href)`);
    const { item, state } = await done;
    assert.deepStrictEqual([state, item.getFilename(), item.getMimeType(), item.getReceivedBytes(), item.getTotalBytes()], ['completed', 'a_b.csv', 'text/csv', 3, 3]);
    assert.strictEqual(fs.readFileSync(to, 'utf8'), '1,2');

    // From a server, slowly, and given up on.
    const server = require('http').createServer((req, res) => {
      res.setHeader('content-disposition', `attachment; filename="x.txt"; filename*=UTF-8''%C3%A4.txt`);
      res.write('part');
      if (req.url === '/all') res.end(' and rest');
    }).listen(0, '127.0.0.1');
    await new Promise((resolve) => server.once('listening', resolve));
    const url = `http://127.0.0.1:${server.address().port}`;
    done = next((item) => item.setSavePath(to));
    win.webContents.downloadURL(url + '/all');
    assert.strictEqual((await done).item.getFilename(), 'ä.txt');
    assert.strictEqual(fs.readFileSync(to, 'utf8'), 'part and rest');
    done = next((item) => (item.setSavePath(to), setTimeout(() => item.cancel(), 50)));
    session.downloadURL(url + '/some');
    assert.strictEqual((await done).state, 'cancelled');
    await sleep(20);
    assert.strictEqual(fs.readFileSync(to, 'utf8'), 'part and rest');
    assert.strictEqual(fs.existsSync(to + '.part'), false);
    server.closeAllConnections();
    server.close();

    // Without a path, the user is asked.
    app.once('dialog-created', (_e, box) => box.webContents.once('did-finish-load', async () => {
      await box.webContents.settle();
      box.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' });
    }));
    done = next(() => {});
    await win.js(`a.href = 'data:text/plain,hi'; a.click()`);
    assert.strictEqual((await done).state, 'cancelled');
  },
  async 'views'() {
    const { WebContentsView, View, BrowserView } = require('electron');
    const made = [];
    app.on('web-contents-created', (_e, contents) => made.push(contents));
    const win = await open('<style>body{margin:0;background:#0000ff}</style>');
    assert.strictEqual(made.length, 1);
    const pixel = async (x, y) => {
      const image = (await win.capturePage({ x, y, width: 1, height: 1 })).toPNG();
      const probe = await win.js(`(async () => {
        const i = new Image(); i.src = 'data:image/png;base64,${image.toString('base64')}'; await i.decode();
        const c = document.createElement('canvas').getContext('2d'); c.drawImage(i, 0, 0); return [...c.getImageData(0, 0, 1, 1).data].slice(0, 3).join();
      })()`);
      return probe;
    };
    const view = new WebContentsView();
    assert.strictEqual(view.webContents.getOwnerBrowserWindow(), null);
    win.contentView.addChildView(view);
    view.setBounds({ x: 100, y: 50, width: 200, height: 100 });
    await view.webContents.loadHTML('<title>v</title><style>body{margin:0;background:#ff0000}</style>');
    assert.strictEqual(await view.webContents.executeJavaScript('innerWidth + "x" + innerHeight'), '200x100');
    assert.strictEqual(BrowserWindow.fromWebContents(view.webContents), win);
    assert(require('electron').webContents.getAllWebContents().includes(view.webContents));
    assert.strictEqual(BrowserWindow.getAllWindows().length, 1);
    await view.webContents.settle();
    await sleep(40);
    assert.deepStrictEqual([await pixel(10, 10), await pixel(110, 60), await pixel(299, 149), await pixel(301, 149)], ['0,0,255', '255,0,0', '255,0,0', '0,0,255']);
    view.setBorderRadius(20);
    await sleep(40);
    assert.deepStrictEqual([await pixel(101, 51), await pixel(298, 148), await pixel(120, 51), await pixel(108, 58)], ['0,0,255', '0,0,255', '255,0,0', '255,0,0']);
    view.setBorderRadius(0);
    const cover = new View();
    cover.setBackgroundColor('#00ff00');
    cover.setBounds({ x: 0, y: 0, width: 150, height: 300 });
    win.contentView.addChildView(cover);
    await sleep(40);
    assert.deepStrictEqual([await pixel(110, 60), await pixel(160, 60)], ['0,255,0', '255,0,0']);
    win.contentView.removeChildView(cover);
    view.setVisible(false);
    await sleep(40);
    assert.strictEqual(await pixel(160, 60), '0,0,255');
    assert.strictEqual(await view.webContents.executeJavaScript('document.visibilityState'), 'hidden');
    win.contentView.removeChildView(view);
    view.webContents.close();

    const old = new BrowserView();
    win.setBrowserView(old);
    old.setBounds({ x: 0, y: 100, width: 400, height: 200 });
    old.setAutoResize({ width: true });
    win.setSize(500, 300);
    await sleep(40);
    assert.strictEqual(old.getBounds().width, 500);
    assert.strictEqual(BrowserWindow.fromBrowserView(old), win);
    win.setBrowserView(null);
    assert.deepStrictEqual(win.getBrowserViews(), []);
    old.webContents.close();
  },
  async 'history'() {
    const win = await open('one');
    const page = win.webContents;
    const entries = [];
    page.on('did-navigate-in-page', (_e, url) => entries.push(url.split('#')[1] ?? url));
    assert.deepStrictEqual([page.canGoBack(), page.canGoForward()], [false, false]);
    await win.loadFile(write('two.html', '<title>Two</title>two'));
    await win.js(`history.pushState(null, '', '#there')`);
    await sleep(30);
    assert.deepStrictEqual(entries, ['there']);
    assert.match(page.getURL(), /two\.html#there$/);
    assert.strictEqual(page.navigationHistory.length(), 3);
    assert.strictEqual(page.navigationHistory.getActiveIndex(), 2);
    const loaded = new Promise((resolve) => page.once('did-finish-load', resolve));
    page.navigationHistory.goToIndex(0);
    await loaded;
    assert.strictEqual(await win.js('document.body.textContent'), 'one');
    await sleep(30);
    assert.deepStrictEqual([page.canGoBack(), page.canGoForward()], [false, true]);
    assert.deepStrictEqual(page.navigationHistory.getAllEntries().map((e) => e.title), ['t', 'Two', 'Two']);
    page.clearHistory();
    await sleep(30);
    assert.strictEqual(page.navigationHistory.length(), 1);
  },
  async 'context menu'() {
    const win = await open('<a href="https://example.com/a" style="display:block">A <b>link</b></a><input value=text>');
    const click = (y) => new Promise((resolve) => {
      win.webContents.once('context-menu', (_e, params) => resolve(params));
      for (const type of ['mouseDown', 'mouseUp']) win.webContents.sendInputEvent({ type, x: 20, y, button: 'right' });
    });
    const link = await click(15);
    assert.deepStrictEqual([link.linkURL, link.linkText, link.mediaType, link.isEditable], ['https://example.com/a', 'A link', 'none', false]);
    const y = await win.js(`document.querySelector('input').getBoundingClientRect().y`);
    const field = await click(y + 8);
    assert.deepStrictEqual([field.linkURL, field.isEditable, field.editFlags.canPaste], ['', true, true]);
  },
  async 'modal windows'() {
    const win = await open('<button style="position:fixed;inset:0;width:100%" onclick="window.n = (window.n ?? 0) + 1">');
    const click = async () => {
      for (const type of ['mouseDown', 'mouseUp']) win.webContents.sendInputEvent({ type, x: 50, y: 50, button: 'left' });
      await sleep(30);
      return win.js('window.n ?? 0');
    };
    const child = new BrowserWindow({ parent: win, modal: true });
    await sleep(30);
    assert.strictEqual(await click(), 0);
    win.close();
    assert.strictEqual(win.isDestroyed(), false);
    child.destroy();
    assert.strictEqual(await click(), 1);
    win.setEnabled(false);
    assert.strictEqual(await click(), 1);
    win.setEnabled(true);
    const other = new BrowserWindow({ parent: win });
    win.close();
    await once(other, 'closed');
  },
  /** What apps for Electron call without checking. */
  async 'small things from Electron'() {
    const win = await open('<title>T</title>');
    const page = win.webContents;
    assert.match(win.title, /^t$/i);
    const dot = nativeImage.createFromBitmap(Buffer.from([255, 0, 0, 255, 0, 0, 255, 255]), { width: 2, height: 1 });
    assert.deepStrictEqual([dot.getSize(), dot.isEmpty()], [{ width: 2, height: 1 }, false]);
    assert.deepStrictEqual([...dot.toBitmap()], [255, 0, 0, 255, 0, 0, 255, 255]);
    assert.deepStrictEqual(nativeImage.createFromBuffer(dot.toJPEG(90)).getSize(), { width: 2, height: 1 });
    win.resizable = false;
    assert.deepStrictEqual([win.resizable, win.isResizable(), win.kiosk], [false, false, false]);
    assert.strictEqual(webFrameMain.fromId(page.mainFrame.processId, page.mainFrame.routingId), page.mainFrame);
    assert.deepStrictEqual((await net.resolveHost('127.0.0.1')).endpoints, [{ address: '127.0.0.1', family: 'ipv4' }]);
    assert.strictEqual(win.isNormal(), true);
    assert.strictEqual(page.mainFrame.url, page.getURL());
    assert.match(page.getUserAgent(), /Electron\//);
    assert.strictEqual(app.getAppMetrics()[0].pid, process.pid);
    assert.deepStrictEqual(app.getRecentDocuments(), []);
    win.setThumbarButtons([]);
    page.setAudioMuted(true);
    const made = new Promise((resolve) => app.once('web-contents-created', (_e, contents) => resolve(contents)));
    const child = new Promise((resolve) => page.once('did-create-window', (w, { url }) => resolve([w.webContents, url])));
    await win.js(`open('about:blank#child', 'name')`).catch(() => {});
    assert.deepStrictEqual(await child, [await made, 'about:blank#child']);
    page.zoomLevel = 1;
    assert.strictEqual(page.zoomLevel, 1);
    await page.savePage(path.join(dir, 'saved.html'));
    assert.match(fs.readFileSync(path.join(dir, 'saved.html'), 'utf8'), /^<!DOCTYPE html><html>.*<title>T/s);
  },
  async 'storage survives windows'() {
    await (await open('')).js(`localStorage.setItem('a', '1')`);
    await sleep(50);
    for (const w of BrowserWindow.getAllWindows()) w.destroy();
    assert.strictEqual(await (await open('')).js(`localStorage.getItem('a')`), '1');
  },
};

app.whenReady().then(async () => {
  let failed = 0;
  for (const [name, test] of Object.entries(tests)) {
    try {
      await Promise.race([test(), sleep(5000).then(() => assert.fail('took too long'))]);
      console.log(`ok ${name}`);
    } catch (e) {
      failed++;
      console.error(`FAILED ${name}:`, e);
    }
    for (const w of BrowserWindow.getAllWindows()) w.destroy();
  }
  fs.rmSync(dir, { recursive: true });
  app.exit(failed ? 1 : 0);
});
