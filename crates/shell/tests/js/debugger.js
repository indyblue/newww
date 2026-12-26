// `webContents.debugger`, without `--inspect`.
const { app, session, BrowserWindow } = require('electron');
const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { within, runAll } = require('./harness');

const page = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'newww-debugger-')), 'page.html');
fs.writeFileSync(page, `<body style="margin:0;background:#f00"><input autofocus><script>
function add(a, b) {
  debugger;
  return a + b;
}
</script>`);
let win, dbg;
const messages = [];
const message = (method) => within(new Promise((resolve) => {
  const seen = messages.find((m) => m[0] === method);
  if (seen) return resolve(seen[1]);
  dbg.on('message', function on(_e, m, params) {
    if (m === method) resolve(params), dbg.off('message', on);
  });
}), method);
const evaluate = async (expression, more) => (await dbg.sendCommand('Runtime.evaluate', { expression, returnByValue: true, ...more })).result.value;

runAll({
  async 'user agent'() {
    const agent = app.userAgentFallback;
    assert.match(agent, /^Mozilla\/5\.0 .* newww\/[\d.]+ Chrome\/[\d.]+ Electron\/[\d.]+ Safari\/537\.36$/);
    win = new BrowserWindow({ show: false, width: 200, height: 100 });
    await win.loadFile(page);
    assert.strictEqual(await win.webContents.executeJavaScript('navigator.userAgent'), agent);
    assert.deepStrictEqual([session.defaultSession.getUserAgent(), win.webContents.getUserAgent()], [agent, agent]);
    win.webContents.setUserAgent('other/1');
    await win.loadFile(page);
    assert.deepStrictEqual([await win.webContents.executeJavaScript('navigator.userAgent'), session.defaultSession.getUserAgent()], ['other/1', agent]);
  },
  async 'commands'() {
    dbg = win.webContents.debugger;
    await assert.rejects(dbg.sendCommand('Runtime.enable'), /No target available/);
    dbg.attach('1.3');
    assert.throws(() => dbg.attach(), /already attached/);
    assert.ok(dbg.isAttached());
    dbg.on('message', (_e, ...m) => messages.push(m));
    assert.strictEqual(await evaluate('Promise.resolve(6 * 7)', { awaitPromise: true }), 42);
    await assert.rejects(dbg.sendCommand('No.such'), /'No.such' wasn't found/);
    const { data } = await dbg.sendCommand('Page.captureScreenshot', { clip: { x: 0, y: 50, width: 10, height: 10, scale: 1 } });
    assert.strictEqual(Buffer.from(data, 'base64').toString('latin1', 1, 4), 'PNG');
    await dbg.sendCommand('Input.insertText', { text: 'typed' });
    assert.strictEqual(await evaluate('document.querySelector("input").value'), 'typed');
    const { root } = await dbg.sendCommand('DOM.getDocument', { depth: -1 });
    const { nodeId } = await dbg.sendCommand('DOM.querySelector', { nodeId: root.nodeId, selector: 'input' });
    assert.match((await dbg.sendCommand('DOM.getOuterHTML', { nodeId })).outerHTML, /^<input autofocus/);
  },
  async 'network'() {
    await dbg.sendCommand('Network.enable');
    const text = await evaluate(`fetch(location.href).then((r) => r.text())`, { awaitPromise: true });
    const { requestId } = await message('Network.loadingFinished');
    assert.strictEqual((await dbg.sendCommand('Network.getResponseBody', { requestId })).body, text);
    await dbg.sendCommand('Network.disable');
  },
  async 'stopping'() {
    await dbg.sendCommand('Runtime.enable');
    await dbg.sendCommand('Debugger.enable');
    await dbg.sendCommand('Page.enable');
    await dbg.sendCommand('Page.navigate', { url: 'file://' + page });
    await message('Page.loadEventFired');
    const sum = evaluate('add(1, 2)');
    const { callFrames } = await message('Debugger.paused');
    assert.strictEqual(callFrames[0].functionName, 'add');
    await dbg.sendCommand('Debugger.evaluateOnCallFrame', { callFrameId: callFrames[0].callFrameId, expression: 'a = 40' });
    await dbg.sendCommand('Debugger.resume');
    assert.strictEqual(await within(sum, 'the sum'), 42);
  },
  async 'the end'() {
    const reasons = [];
    dbg.on('detach', (_e, reason) => reasons.push(reason));
    dbg.detach();
    assert.ok(!dbg.isAttached());
    dbg.attach();
    const waiting = assert.rejects(dbg.sendCommand('Runtime.evaluate', { expression: 'new Promise(() => {})', awaitPromise: true }), /target closed/);
    await evaluate('1');
    app.once('window-all-closed', () => {});
    win.destroy();
    await waiting;
    assert.deepStrictEqual(reasons, ['target closed', 'target closed']);
  },
});
