// `session` and `net`, with a server of our own.
const { app, session, net, BrowserWindow } = require('electron');
const assert = require('assert');
const fs = require('fs');
const http = require('http');
const os = require('os');
const path = require('path');
const { once } = require('events');
const { sleep, within, runAll } = require('./harness');

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'newww-session-'));
app.setPath('userData', dir);
app.setPath('sessionData', dir);
const file = path.join(dir, 'cookies.txt');
fs.writeFileSync(file, `localhost\tFALSE\t/\tFALSE\t${Math.floor(Date.now() / 1000) + 1000}\told\t1\tlax\nlocalhost\tFALSE\t/\tFALSE\t10\tgone\t1\tlax\n`);

const seen = [];
const server = http.createServer((q, r) => {
  seen.push({ url: q.url, method: q.method, headers: q.headers });
  if (q.url === '/login') r.setHeader('set-cookie', ['sid=1; HttpOnly; Path=/', 'keep=2; Max-Age=100; SameSite=Strict', 'bad=1; Domain=other.org']);
  if (q.url === '/there') return r.writeHead(302, { location: '/login' }).end();
  q.on('data', (b) => r.write(b));
  q.on('end', () => r.end(`${q.method} ${q.url}`));
});
let url;
const last = () => seen.at(-1);
const names = async (filter) => (await session.defaultSession.cookies.get(filter)).map((c) => c.name).sort();
const text = async (...args) => (await net.fetch(...args)).text();

runAll({
  async 'cookies'() {
    server.listen(0, 'localhost');
    await once(server, 'listening');
    url = `http://localhost:${server.address().port}`;
    const { cookies } = session.defaultSession;
    assert.deepStrictEqual(await names({}), ['old']);
    const changes = [];
    cookies.on('changed', (_e, c, cause, removed) => changes.push([c.name, cause, removed]));

    // Also from answers that redirect, and to where they lead.
    await text(`${url}/there`);
    assert.strictEqual(last().headers.cookie, 'old=1');
    await text(url);
    assert.strictEqual(last().headers.cookie, 'old=1; sid=1; keep=2');
    await text(url, { credentials: 'omit' });
    await fetch(url).then((r) => r.text());
    assert.ok(seen.slice(-2).every((r) => !r.headers.cookie));

    const [sid] = await cookies.get({ url, name: 'sid' });
    assert.deepStrictEqual(sid, { name: 'sid', value: '1', domain: 'localhost', hostOnly: true, path: '/', secure: false, httpOnly: true, session: true, sameSite: 'unspecified' });
    await cookies.set({ url: 'https://a.example.com/x/y', name: 'n', value: 'v', domain: 'example.com', secure: true, expirationDate: 4e9 });
    assert.deepStrictEqual(await names({ url: 'https://example.com/x' }), ['n']);
    assert.deepStrictEqual(await names({ url: 'http://example.com/x' }), []);
    assert.deepStrictEqual(await names({ domain: 'example.com' }), ['n']);
    assert.deepStrictEqual(await names({ session: true }), ['sid']);
    await assert.rejects(cookies.set({ url, name: 'a', value: 'b', domain: 'example.com' }), /invalid domain/);
    await assert.rejects(cookies.set({ name: 'a' }));
    await cookies.set({ url, name: 'sid', value: '2' });
    await cookies.remove(url, 'sid');
    await cookies.flushStore();
    await sleep(0);
    assert.deepStrictEqual(changes, [
      ['sid', 'explicit', false], ['keep', 'explicit', false], ['n', 'explicit', false],
      ['sid', 'overwrite', true], ['sid', 'explicit', false], ['sid', 'explicit', true],
    ]);
    const saved = fs.readFileSync(file, 'utf8');
    assert.ok(/\tkeep\t2\tstrict\n/.test(saved) && !saved.includes('sid'), saved);
    assert.strictEqual(fs.statSync(file).mode & 0o777, 0o600);
  },
  async 'pages'() {
    session.defaultSession.setUserAgent('mine/1');
    const script = (name, text) => (fs.writeFileSync(path.join(dir, name), text), path.join(dir, name));
    session.defaultSession.registerPreloadScript({ type: 'frame', id: 'a', filePath: script('a.js', "require('fs'); globalThis.order = ['a', typeof process];") });
    const win = new BrowserWindow({ show: false, webPreferences: { preload: script('b.js', "order.push('b', typeof process)") } });
    session.defaultSession.unregisterPreloadScript('a');
    assert.deepStrictEqual(session.defaultSession.getPreloadScripts(), []);
    fs.writeFileSync(path.join(dir, 'page.html'), '<p>x');
    await win.loadFile(path.join(dir, 'page.html'));
    const get = (path, options = {}) => win.webContents.executeJavaScript(`fetch(${JSON.stringify(url + path)}, ${JSON.stringify(options)}).then((r) => r.text())`);
    assert.strictEqual(await win.webContents.executeJavaScript('navigator.userAgent'), 'mine/1');
    assert.deepStrictEqual(await win.webContents.executeJavaScript('[...order, typeof process]'), ['a', 'object', 'b', 'object', 'undefined']);
    await get('/a');
    assert.strictEqual(last().headers.cookie, undefined);
    assert.strictEqual(last().headers['user-agent'], 'mine/1');
    await get('/a', { credentials: 'include' });
    assert.match(last().headers.cookie, /keep=2/);

    const { webRequest } = session.defaultSession;
    webRequest.onBeforeRequest({ urls: [`${url.replace(/\d+$/, '*')}/x*`] }, (d, done) => {
      assert.strictEqual(d.webContentsId, win.webContents.id);
      done(d.url.endsWith('/x1') ? { cancel: true } : { redirectURL: `${url}/other` });
    });
    webRequest.onBeforeSendHeaders((d, done) => done({ requestHeaders: { ...d.requestHeaders, 'User-Agent': 'changed', Extra: '1' } }));
    webRequest.onHeadersReceived((d, done) => done({ responseHeaders: { ...d.responseHeaders, 'X-Added': ['yes'] } }));
    const done = new Promise((resolve) => webRequest.onCompleted(resolve));
    await assert.rejects(get('/x1'));
    assert.strictEqual(await get('/x2', { method: 'POST', body: 'b' }), 'bPOST /other');
    assert.deepStrictEqual([last().headers['user-agent'], last().headers.extra], ['changed', '1']);
    assert.strictEqual((await done).statusCode, 200);
    assert.strictEqual(await win.webContents.executeJavaScript(`fetch('${url}').then((r) => r.headers.get('x-added'))`), 'yes');
    // The same for `net`.
    webRequest.onBeforeRequest((d, done) => done({ cancel: d.webContentsId === undefined }));
    await assert.rejects(net.fetch(url), (e) => e.cause.code === 'ERR_BLOCKED_BY_CLIENT');
    for (const event of ['onBeforeRequest', 'onBeforeSendHeaders', 'onHeadersReceived', 'onCompleted']) webRequest[event](null);
    await get('/a');
    assert.strictEqual(last().headers['user-agent'], 'mine/1');

    // Frames are under the same rules, and scripts see the cookies of the session.
    const remote = `(async () => {
      const frame = document.body.appendChild(document.createElement('iframe'));
      const said = new Promise((resolve) => (onmessage = (e) => resolve(e.data)));
      frame.srcdoc = '<script>fetch("${url}/framed", { credentials: "include" }).then((r) => r.text(), String).then((t) => parent.postMessage(t, "*"))<\/script>';
      return said;
    })()`;
    webRequest.onBeforeSendHeaders((d, done) => done({ requestHeaders: { ...d.requestHeaders, Extra: '2' } }));
    assert.strictEqual(await win.webContents.executeJavaScript(remote), 'GET /framed');
    assert.strictEqual(last().headers.extra, '2');
    assert.match(last().headers.cookie, /keep=2/);
    // So are workers, and those they start.
    const worker = `(() => {
      const code = 'fetch("${url}/worked", { credentials: "include" }).then((r) => r.text(), String).then((t) => postMessage(t))';
      const outer = 'const w = new Worker(URL.createObjectURL(new Blob([' + JSON.stringify(code) + ']))); w.onmessage = (e) => postMessage(e.data)';
      const run = (code) => new Promise((resolve) => (new Worker(URL.createObjectURL(new Blob([code]))).onmessage = (e) => resolve(e.data)));
      return run(code).then(async (first) => [first, await run(outer)]);
    })()`;
    assert.deepStrictEqual(await win.webContents.executeJavaScript(worker), ['GET /worked', 'GET /worked']);
    assert.strictEqual(last().headers.extra, '2');
    assert.match(last().headers.cookie, /keep=2/);
    webRequest.onBeforeRequest((d, done) => done({ cancel: true }));
    assert.deepStrictEqual(await win.webContents.executeJavaScript(worker), ['TypeError: Failed to fetch', 'TypeError: Failed to fetch']);
    webRequest.onBeforeRequest(null);
    webRequest.onBeforeSendHeaders(null);
    // A form can send something to a new window.
    const [, opened] = await Promise.all([
      win.webContents.executeJavaScript(`document.body.innerHTML = '<form method=post target=_blank action="${url}/form"><input name=a value=1></form>'; document.forms[0].submit()`),
      new Promise((resolve) => win.webContents.once('did-create-window', (w, details) => w.webContents.once('did-finish-load', () => resolve([w, details])))),
    ]);
    assert.strictEqual(opened[1].postBody.contentType, 'application/x-www-form-urlencoded');
    assert.strictEqual(await opened[0].webContents.executeJavaScript('document.body.textContent'), 'a=1POST /form');
    opened[0].destroy();
    await net.fetch(`${url}/login`).then((r) => r.text());
    await win.loadURL(`${url}/a`);
    assert.strictEqual(await win.webContents.executeJavaScript('document.cookie = "mine=3"; document.cookie = "sid=9"; document.cookie'), 'old=1; keep=2; mine=3');
    await get('/a');
    assert.strictEqual(last().headers.cookie, 'old=1; keep=2; sid=1; mine=3');
    await win.loadFile(path.join(dir, 'page.html'));

    await win.webContents.executeJavaScript(`localStorage.a = 1; new Promise((done) => (indexedDB.open('db').onsuccess = done)).then(() => {})`);
    assert.ok(fs.existsSync(path.join(dir, 'Local Storage/IndexedDB/file/db.db')));
    await session.defaultSession.clearStorageData();
    assert.deepStrictEqual(await names({}), []);
    assert.strictEqual(await win.webContents.executeJavaScript('localStorage.length'), 0);
    assert.ok(!fs.existsSync(path.join(dir, 'Local Storage/IndexedDB')));
    await session.defaultSession.clearCache();
  },
  async 'partitions and storage clearing'() {
    const a = session.fromPartition('a'), b = session.fromPartition('persist:b');
    assert.strictEqual(session.fromPartition(''), session.defaultSession);
    assert.strictEqual(session.fromPath(b.storagePath), b);
    assert.strictEqual(a.storagePath, null);
    assert.ok(b.isPersistent() && !a.isPersistent());
    await a.cookies.set({ url, name: 'account', value: 'a' });
    await b.cookies.set({ url, name: 'account', value: 'b', expirationDate: 4e9 });
    await b.cookies.flushStore();
    assert.match(fs.readFileSync(path.join(b.storagePath, 'cookies.txt'), 'utf8'), /account\tb/);
    a.setUserAgent('private');
    await a.fetch(url).then(r => r.text());
    assert.strictEqual(last().headers.cookie, 'account=a');
    assert.strictEqual(last().headers['user-agent'], 'private');
    assert.deepStrictEqual(await names({}), []);
    const open = webPreferences => new BrowserWindow({ show: false, webPreferences });
    const first = open({ partition: 'a' }), second = open({ session: b }), other = open({ session: a });
    const read = w => w.webContents.executeJavaScript('[document.cookie, localStorage.getItem("key1")]');
    try {
      assert.strictEqual(first.webContents.session, a);
      await first.loadURL(url);
      assert.strictEqual(last().headers.cookie, 'account=a');
      await first.webContents.executeJavaScript('localStorage.key1 = "a"');
      await other.loadURL(url);
      assert.deepStrictEqual(await read(other), ['account=a', 'a']);
      await second.loadURL(url);
      assert.deepStrictEqual(await read(second), ['account=b', null]);
      await second.webContents.executeJavaScript('localStorage.key1 = "b"');
      a.webRequest.onBeforeRequest((_, done) => done({ cancel: true }));
      await assert.rejects(first.webContents.executeJavaScript('fetch("/blocked")'));
      await second.webContents.executeJavaScript('fetch("/allowed").then(r => r.text())');
      assert.strictEqual(last().headers.cookie, 'account=b');
      await first.webContents.executeJavaScript("new Promise(done => indexedDB.open('a').onsuccess = () => done())");
      const databases = w => w.webContents.executeJavaScript('indexedDB.databases().then(list => list.map(db => db.name))');
      assert.deepStrictEqual(await databases(other), ['a']);
      assert.deepStrictEqual(await databases(second), []);
      await a.clearStorageData({ origin: url, storages: ['localstorage'] });
      assert.deepStrictEqual(await databases(first), ['a']);
      await a.clearData({ origins: [url], dataTypes: ['indexedDB'] });
      assert.deepStrictEqual(await databases(other), []);
      assert.deepStrictEqual(await read(first), ['account=a', null]);
      assert.deepStrictEqual(await read(second), ['account=b', 'b']);
      await second.loadFile(path.join(dir, 'page.html'));
      await second.webContents.executeJavaScript('localStorage.key1 = "local"');
      await b.clearData({ origins: [url], dataTypes: ['localStorage'] });
      assert.deepStrictEqual(await read(second), ['', 'local']);
      await second.loadURL(url);
      assert.deepStrictEqual(await read(second), ['account=b', null]);
      await second.webContents.executeJavaScript('localStorage.key1 = "again"');
      await second.loadFile(path.join(dir, 'page.html'));
      await b.clearStorageData();
      await second.loadURL(url);
      assert.deepStrictEqual(await read(second), ['', null]);
      assert.deepStrictEqual(await read(first), ['account=a', null]);
    } finally {
      for (const w of [first, second, other]) w.destroy();
    }
  },
  async 'modules that only say so'() {
    const { crashReporter, autoUpdater, systemPreferences, desktopCapturer, netLog, contentTracing } = require('electron');
    crashReporter.start({ uploadToServer: false, extra: { a: '1' } });
    assert.deepStrictEqual([crashReporter.getParameters(), crashReporter.getUploadedReports()], [{ a: '1' }, []]);
    autoUpdater.setFeedURL({ url: 'https://example.com' });
    autoUpdater.checkForUpdates();
    assert.match((await within(once(autoUpdater, 'error'), 'an error'))[0].message, /not supported/);
    assert.strictEqual(systemPreferences.getMediaAccessStatus, undefined);
    for (const f of [desktopCapturer.getSources, netLog.startLogging, contentTracing.startRecording]) await assert.rejects(f({}), { code: 'ERR_NOT_SUPPORTED' });
  },
  async 'net.request'() {
    const request = net.request({ method: 'POST', url: `${url}/there`, redirect: 'manual', headers: { A: 'b' } });
    request.write('x');
    request.end();
    request.on('redirect', (status, method, to) => {
      assert.deepStrictEqual([status, method, to], [302, 'GET', `${url}/login`]);
      request.followRedirect();
    });
    const [response] = await within(once(request, 'response'), 'the response');
    assert.strictEqual(response.statusCode, 200);
    assert.strictEqual(response.headers['set-cookie'].length, 3);
    let body = '';
    for await (const b of response) body += b;
    assert.strictEqual(body, 'GET /login');
    assert.strictEqual(last().headers.a, 'b');
    const failing = net.request('http://localhost:1/');
    failing.end();
    assert.match((await within(once(failing, 'error'), 'an error'))[0].message, /REFUSED/);
    server.close();
    server.closeAllConnections();
  },

  /** What websites could do to the user's files. */
  async 'files are for files'() {
    const secret = path.join(dir, 'secret.js');
    fs.writeFileSync(secret, 'globalThis.got = 1; export default 1;');
    fs.writeFileSync(path.join(dir, 'page.html'), '<title>Local</title>');
    const at = `file://${secret}`;
    const reads = `(async () => {
      const tried = (p) => p.then(() => true, () => false);
      const loads = (tag, set) => tried(new Promise((yes, no) => document.body.append(Object.assign(document.createElement(tag), { onload: yes, onerror: no, ...set }))));
      const xhr = () => new Promise((yes, no) => { const x = new XMLHttpRequest(); x.onload = yes; x.onerror = no; x.open('GET', '${at}'); x.send(); });
      const inWorker = (code, url = URL.createObjectURL(new Blob([code]))) => new Promise((yes, no) => { const w = new Worker(url); w.onmessage = (e) => (e.data ? yes() : no()); w.onerror = no; });
      const inFrame = (sandbox) => new Promise((yes, no) => {
        addEventListener('message', (e) => (e.data === 'read' ? yes() : no()), { once: true });
        const frame = document.createElement('iframe');
        if (sandbox) frame.sandbox = 'allow-scripts';
        frame.srcdoc = '<script>fetch("${at}").then(() => parent.postMessage("read", "*"), () => parent.postMessage("no", "*"))</' + 'script>';
        document.body.append(frame);
      });
      return {
        fetch: await tried(fetch('${at}')), upper: await tried(fetch('FILE://${secret}')), xhr: await tried(xhr()), module: await tried(import('${at}')),
        script: await loads('script', { src: '${at}', type: 'module' }), worker: await tried(inWorker('fetch("${at}").then(() => postMessage(1), () => postMessage(0))')),
        nested: await tried(inWorker('import("${at}").then(() => postMessage(1), () => postMessage(0))')),
        frame: await tried(inFrame(false)), sandboxed: await tried(inFrame(true)),
      };
    })()`;
    const read = async (page, options) => {
      const win = new BrowserWindow({ show: false, webPreferences: options });
      await win.loadURL(page);
      const got = await win.webContents.executeJavaScript(reads);
      const left = once(win.webContents, 'did-navigate');
      await win.webContents.executeJavaScript(`location.href = 'file://${dir}/page.html'; 0`);
      await Promise.race([left, sleep(options ? 4000 : 300)]);
      got.navigation = win.webContents.getURL().startsWith('file:') && !page.startsWith('file:');
      win.destroy();
      return Object.keys(got).filter((k) => got[k]);
    };
    const all = ['fetch', 'upper', 'xhr', 'module', 'script', 'worker', 'nested', 'frame', 'sandboxed'];
    const html = await new Promise((r) => { const s = http.createServer((_q, r) => r.writeHead(200, { 'content-type': 'text/html' }).end('<body>')).listen(0, 'localhost', () => r(s)); });
    const site = `http://localhost:${html.address().port}/`;
    assert.deepStrictEqual(await read(site), []);
    assert.deepStrictEqual(await read('data:text/html,<body>'), []);
    assert.deepStrictEqual(await read(site, { webSecurity: false }), [...all, 'navigation']);
    assert.deepStrictEqual(await read(`file://${dir}/page.html`), all);
    // The app itself may always go from one to the other.
    const win = new BrowserWindow({ show: false });
    await win.loadURL(site);
    await win.loadFile(path.join(dir, 'page.html'));
    assert.strictEqual(win.getTitle(), 'Local');
    win.destroy();
    html.close();
  },
}).finally(() => fs.rmSync(dir, { recursive: true, force: true }));
