// newww --headless --require examples/monitor/test.js examples/monitor
const { app } = require('newww');
const assert = require('assert');
const { spawn } = require('child_process');

// The only process this test ends.
const victim = spawn('sleep', ['600']);
const ended = new Promise((resolve) => victim.on('exit', (_code, signal) => resolve(signal)));

app.once('browser-window-created', (_event, win) => {
  win.webContents.once('did-finish-load', () => {
    run(win.webContents).then(
      () => (console.log('All steps passed.'), 0),
      (e) => (console.error(e), 1),
    ).then((code) => {
      victim.kill();
      app.exit(code);
    });
  });
});

async function run(page) {
  const js = (code) => page.executeJavaScript(code);
  /** Waits until an expression is true. */
  const until = async (what) => {
    for (let i = 0; i < 100; i++) {
      if (await js(what)) return;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    assert.fail(`never true: ${what}`);
  };
  const click = async (selector) => {
    const at = await js(`(() => { const r = document.querySelector('${selector}').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
    page.sendInputEvent({ type: 'mouseDown', ...at });
    page.sendInputEvent({ type: 'mouseUp', ...at });
  };

  await until(`document.querySelectorAll('tbody tr').length > 5`);
  assert.strictEqual(await js(`document.querySelectorAll('.cores i').length`), require('os').cpus().length);
  await click('th.name');
  await until(`document.querySelector('th.name').ariaSort === 'ascending'`);

  await click('input[type=search]');
  await page.insertText(String(victim.pid));
  await until(`document.querySelectorAll('tbody tr').length === 1`);
  assert.strictEqual(await js(`document.querySelector('tbody .name').textContent`), 'sleep');

  // Without a screen, `confirm` says yes.
  await click('tbody tr');
  await until(`!document.querySelector('.bar button').disabled`);
  await click('.bar button');
  assert.strictEqual(await ended, 'SIGTERM');
  await until(`document.querySelector('.bar button').disabled`);
}
