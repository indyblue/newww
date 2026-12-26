// Drives the notebook:
//   newww --headless --require examples/notebook/test.js examples/notebook
const { app, dialog } = require('newww');
const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');

const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'notebook-')), 'saved.js');
dialog.showSaveDialog = async () => ({ canceled: false, filePath: file });

app.once('browser-window-created', (_event, win) => {
  win.webContents.once('did-finish-load', () => {
    run(win)
      .then(
        () => (console.log('All steps passed.'), 0),
        (e) => (console.log(e), 1),
      )
      .then((code) => (fs.rmSync(path.dirname(file), { recursive: true }), app.exit(code)));
  });
});

async function run(win) {
  const page = (code) => win.webContents.executeJavaScript(code);
  const until = async (what, f, expected = /** @type {unknown} */ (true)) => {
    let value;
    for (const end = Date.now() + 10000; ; await new Promise((r) => setTimeout(r, 20))) {
      if ((value = await f()) === expected) return console.log(`ok ${what}`);
      assert(Date.now() < end, `${what}: ${value}`);
    }
  };
  const key = (keyCode, ...modifiers) => {
    win.webContents.sendInputEvent({ type: 'keyDown', keyCode, modifiers });
    if (keyCode.length === 1 && !modifiers.length) win.webContents.sendInputEvent({ type: 'char', keyCode });
    win.webContents.sendInputEvent({ type: 'keyUp', keyCode, modifiers });
  };
  const idle = () => page(`!document.querySelector('.running') && !document.getElementById('state').textContent`);
  const output = (i) => page(`document.querySelectorAll('section.js')[${i}]?.querySelector('.output').textContent`);
  /** Replaces the code of the last cell and runs it. */
  const last = async (code) => {
    await page(`{ const area = [...document.querySelectorAll('.js textarea')].pop(); area.focus(); area.select(); document.execCommand('insertText', false, ${JSON.stringify(code)}); }`);
    key('Enter', 'control');
  };
  const lastOutput = () => page(`[...document.querySelectorAll('.js .output')].pop().textContent`);

  await until('tour', () => page(`document.querySelectorAll('section').length`), 8);
  await page(`document.getElementById('run-all').click()`);
  await until('started', async () => !(await idle()));
  await until('ran', idle);
  assert.strictEqual(await page(`[...document.querySelectorAll('.failed, .error')].map((e) => e.textContent).join()`), '');
  assert.strictEqual(await output(0), '[ 1193, 1201, 1213, 1217, 1223 ]\n');
  assert.strictEqual(await page(`document.querySelectorAll('.plot .line').length`), 3);
  assert.strictEqual(await page(`document.querySelectorAll('tbody tr').length`), 4);
  assert.match(await output(4), /^ready\nsteady\ngo\nMap\(2\) \{ 'took' => '1.2s'/);
  if (process.env.SHOT) fs.writeFileSync(process.env.SHOT, (await win.webContents.capturePage()).toPNG());

  await page(`[...document.querySelectorAll('.js textarea')].pop().focus(); document.querySelector('[data-add=js]').click()`);
  await last('primes.length + 1');
  await until('names stay', lastOutput, '201\n');
  await last('null.x');
  await until('error', async () => (await lastOutput()).startsWith('TypeError'));
  await last('while (true);');
  await until('busy', () => page(`!!document.querySelector('.running')`));
  await page(`document.getElementById('stop').click()`);
  await until('stopped', idle);
  await last('typeof primes');
  await until('forgotten', lastOutput, `'undefined'\n`);

  await last('Math.');
  await until('no completion by itself', idle);
  key('Tab');
  await until('completion', () => page(`!hits.hidden && [...hits.children].some((e) => e.textContent === 'hypot')`));
  if (process.env.SHOT) fs.writeFileSync(process.env.SHOT + '.png', (await win.webContents.capturePage()).toPNG());
  key('h');
  key('y');
  await until('narrowed', () => page(`[document.activeElement.value, hits.hidden, hits.textContent].join()`), 'Math.hy,false,hypot');
  key('Enter');
  await until('completed', () => page(`document.activeElement.value`), 'Math.hypot');

  assert(win.getTitle().startsWith('•'));
  assert(await page('save()'));
  assert.strictEqual(win.getTitle(), 'saved.js – Notebook');
  const text = fs.readFileSync(file, 'utf8');
  const tour = fs.readFileSync(path.join(__dirname, 'tour.js'), 'utf8');
  assert.strictEqual(text, tour + '\n// %%\nMath.hypot\n');
  console.log('ok saved');
  win.reload();
  await until('reopened', () => page(`document.querySelectorAll('section').length`), 9);
}
