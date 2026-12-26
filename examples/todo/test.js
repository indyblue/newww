// Drives the app like a user would:
//   newww --headless --require examples/todo/test.js examples/todo
// Set SHOTS to a folder to keep pictures of the steps.
const { app, Menu, clipboard } = require('newww');
process.env.TODO_HOST = '127.0.0.1';
const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'todo-test-'));
app.setPath('userData', dir);
fs.writeFileSync(path.join(dir, 'again.js'), `require('newww').app.setPath('userData', ${JSON.stringify(dir)})`);
const saved = () => JSON.parse(fs.readFileSync(path.join(dir, 'todos.json'), 'utf8'));

app.once('browser-window-created', (_event, win) => {
  win.webContents.once('did-finish-load', () => {
    run(win).then(
      () => finish(0, 'All steps passed.'),
      (e) => finish(1, e),
    );
  });
});
function finish(code, message) {
  console.log(message);
  fs.rmSync(dir, { recursive: true });
  app.exit(code);
}

async function run(win) {
  const page = win.webContents;
  const js = (code) => page.executeJavaScript(code);
  const input = (type, more) => page.sendInputEvent({ type, ...more });
  const middle = async (selector, nth = 0) => {
    const r = await js(`(() => {
      const r = document.querySelectorAll(${JSON.stringify(selector)})[${nth}]?.getBoundingClientRect();
      return r && { x: r.x + r.width / 2, y: r.y + r.height / 2 };
    })()`);
    assert(r, `nothing matches ${selector}`);
    return r;
  };
  const click = async (selector, nth, times = 1) => {
    const at = await middle(selector, nth);
    input('mouseMove', at);
    for (let i = 0; i < times; i++) {
      input('mouseDown', at);
      input('mouseUp', at);
    }
    await page.settle();
  };
  const key = async (keyCode, ...modifiers) => {
    input('keyDown', { keyCode, modifiers });
    input('keyUp', { keyCode, modifiers });
    await page.settle();
  };
  const type = async (text) => {
    for (const c of text) input('char', { keyCode: c });
    await page.settle();
  };
  const texts = () => js(`[...document.querySelectorAll('.todo .text')].map((e) => e.textContent)`);
  let shots = 0;
  const step = async (name, check) => {
    await page.settle();
    if (process.env.SHOTS) {
      fs.writeFileSync(path.join(process.env.SHOTS, `${++shots}-${name}.png`), (await win.capturePage()).toPNG());
    }
    await check();
    console.log(`ok ${name}`);
  };

  await step('empty', async () => assert.deepStrictEqual(await texts(), []));

  await click('.composer input');
  for (const t of ['Write the engine', 'Render some CSS', 'Buy milk', 'Water the plants']) {
    await type(t);
    await key('Enter');
  }
  const all = ['Water the plants', 'Buy milk', 'Render some CSS', 'Write the engine'];
  await step('added', async () => {
    assert.deepStrictEqual(await texts(), all);
    assert.deepStrictEqual(saved().todos.map((t) => t.text), all);
  });

  await click('.todo input[type=checkbox]', 3);
  await click('.todo .priority', 1);
  await click('.todo .priority', 1);
  await step('completed', async () => {
    assert.deepStrictEqual(saved().todos.map((t) => t.done), [false, false, false, true]);
    assert.strictEqual(saved().todos[1].priority, 2);
    assert.strictEqual(await js(`document.querySelector('.ring text').textContent`), '25%');
  });

  await click('.todo .text', 1, 2);
  await type('Buy oat milk');
  await step('editing', async () => assert.strictEqual(await js(`document.activeElement.value`), 'Buy oat milk'));
  await key('Enter');
  await step('edited', async () => assert.strictEqual(saved().todos[1].text, 'Buy oat milk'));

  /** Uses the menu of the first item by keyboard. */
  const menu = async (keys, picture) => {
    const at = await middle('.todo .text', 0);
    for (const type of ['mouseDown', 'mouseUp']) input(type, { ...at, button: 'right' });
    await new Promise((resolve) => setTimeout(resolve, 50));
    for (const k of keys) await key(k);
    await step(picture, async () => {});
    await key('Enter');
    await new Promise((resolve) => setTimeout(resolve, 50));
  };
  const due = () => js(`document.querySelector('.due').textContent`);
  await menu(['Down', 'Down', 'Right', 'Down'], 'context-menu');
  await step('due', async () => assert.strictEqual(await due(), 'Tomorrow'));

  // Every month: done, it comes again.
  await menu(['Down', 'Down', 'Down', 'Right', 'Down', 'Down', 'Down'], 'repeat-menu');
  await step('repeats', async () => assert.strictEqual(await due(), '↻ Tomorrow'));
  await click('.todo input[type=checkbox]', 0);
  await step('comes again', async () => {
    const [next, done] = saved().todos;
    const tomorrow = Temporal.Now.plainDateISO().add({ days: 1 });
    assert.deepStrictEqual([next.done, next.due, next.text], [false, String(tomorrow.add({ months: 1 })), done.text]);
    assert.deepStrictEqual([done.done, done.due, done.repeat], [true, String(tomorrow), undefined]);
  });
  await click('.todo .danger', 1);

  await click('nav button', 2);
  await step('filtered', async () => assert.deepStrictEqual(await texts(), ['Write the engine']));
  await key('1', 'control');
  await click('input[type=search]');
  await type('the');
  await step('searched', async () => assert.deepStrictEqual(await texts(), ['Water the plants', 'Write the engine']));
  await key('a', 'control');
  await key('Backspace');

  const [from, to] = [await middle('.grip', 0), await middle('.grip', 2)];
  input('mouseMove', from);
  input('mouseDown', from);
  for (let i = 1; i <= 8; i++) {
    input('mouseMove', { x: from.x, y: from.y + ((to.y - from.y) * i) / 8 });
    await page.settle();
  }
  input('mouseUp', to);
  await step('reordered', async () => assert.deepStrictEqual(await texts(), ['Buy oat milk', 'Render some CSS', 'Water the plants', 'Write the engine']));

  await click('.todo .danger', 0);
  await step('deleted', async () => assert.strictEqual(saved().todos.length, 3));
  await click('.toast button');
  await step('restored', async () => assert.strictEqual(saved().todos[0].text, 'Buy oat milk'));

  await key('t', 'control');
  await step('dark', async () => assert.strictEqual(saved().theme, 'dark'));

  // The View menu, by mouse: the menu bar is above the page.
  input('mouseDown', { x: 108, y: -14 });
  input('mouseUp', { x: 108, y: -14 });
  await step('menu', async () => {});
  await key('Escape');

  const list = path.join(dir, 'list.txt');
  fs.writeFileSync(list, '- [ ] From a file\n- Another one\n');
  input('dropFiles', { x: 200, y: 300, files: [list] });
  await new Promise((resolve) => setTimeout(resolve, 50));
  await step('dropped', async () => assert.deepStrictEqual((await texts()).slice(0, 2), ['From a file', 'Another one']));

  // The list goes to the clipboard as HTML and Markdown. Pasted lines are added one by one.
  const before = await texts();
  await key('C', 'control', 'shift');
  assert.match(clipboard.readHTML(), /^<ul><li>From a file<\/li>/);
  await click('.composer input');
  await key('v', 'control');
  await step('pasted', async () => assert.deepStrictEqual(await texts(), [...before, ...before]));
  await js(`document.querySelector('.composer input').blur()`);
  clipboard.writeText('');
  for (let i = 0; i < before.length; i++) await click('.todo .danger', 0);

  /** The window that `open` makes appear, once loaded. */
  const appears = async (event, open) => {
    const loaded = new Promise((resolve) => app.once(event, (_event, w) => w.webContents.once('did-finish-load', () => resolve(w))));
    await open();
    return loaded;
  };
  const stats = await appears('browser-window-created', () => key('i', 'control'));
  await click('.todo input[type=checkbox]', 0);
  await stats.webContents.settle();
  if (process.env.SHOTS) fs.writeFileSync(path.join(process.env.SHOTS, 'stats.png'), (await stats.capturePage()).toPNG());
  assert.strictEqual(await stats.webContents.executeJavaScript(`document.getElementById('done').textContent`), '2');
  console.log('ok statistics');
  stats.close();

  const notes = await appears('browser-window-created', () => key('e', 'control'));
  const write = async (text) => {
    for (const keyCode of text) notes.webContents.sendInputEvent({ type: 'char', keyCode });
    await notes.webContents.settle();
  };
  const press = async (keyCode, ...modifiers) => {
    for (const type of ['keyDown', 'keyUp']) notes.webContents.sendInputEvent({ type, keyCode, modifiers });
    await notes.webContents.settle();
  };
  // By now the page has what was saved, which is nothing.
  await notes.webContents.executeJavaScript('notes.load()');
  await press('b', 'control');
  await write('Pack');
  await press('b', 'control');
  await write(' the bags, then pack the car');
  await press('f', 'control');
  await write('pack');
  assert.strictEqual(await notes.webContents.executeJavaScript('count.dataset.count'), '1 of 2');
  if (process.env.SHOTS) fs.writeFileSync(path.join(process.env.SHOTS, 'notes.png'), (await notes.capturePage()).toPNG());
  await press('Escape');
  const closed = new Promise((resolve) => notes.once('closed', resolve));
  notes.close();
  await closed;
  const file = path.join(dir, 'notes.html');
  while (!fs.existsSync(file)) await new Promise((resolve) => setTimeout(resolve, 5));
  assert.match(fs.readFileSync(file, 'utf8'), /<b>Pack<\/b> the bags/);
  console.log('ok notes');

  // Another device, played by this script.
  const shareItem = Menu.getApplicationMenu().items[0].submenu.items.find((i) => i.label.startsWith('Share'));
  const message = await appears('dialog-created', () => void shareItem.click());
  const [url] = (await message.webContents.executeJavaScript('document.body.textContent')).match(/http:\S+\//);
  message.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Escape' });
  assert.match(await (await fetch(url)).text(), /<h1>Todo/);
  assert.strictEqual((await fetch(new URL('/wrong/', url))).status, 404);
  const events = (await fetch(url + 'events')).body.pipeThrough(new TextDecoderStream()).getReader();
  assert.strictEqual(JSON.parse((await events.read()).value.slice(5)).length, 6);
  await fetch(url + 'change', { method: 'POST', body: JSON.stringify({ add: 'From the phone' }) });
  assert.strictEqual(JSON.parse((await events.read()).value.slice(5))[0].text, 'From the phone');
  await step('shared', async () => assert.strictEqual((await texts())[0], 'From the phone'));

  // The window without a frame.
  // Printing asks where to. The first choice saves a PDF, through the file dialog.
  const pdf = path.join(dir, 'list.pdf');
  const question = await appears('dialog-created', () => key('p', 'control'));
  const save = await appears('dialog-created', () => question.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Enter' }));
  await save.webContents.executeJavaScript(`document.querySelector('#name').select()`);
  await save.webContents.insertText(pdf);
  save.webContents.sendInputEvent({ type: 'keyDown', keyCode: 'Enter' });
  for (let i = 0; i < 100 && !fs.existsSync(pdf); i++) await new Promise((resolve) => setTimeout(resolve, 20));
  await step('printed', async () => assert.match(fs.readFileSync(pdf, 'latin1'), /^%PDF-[^]*%%EOF\s*$/));
  if (process.env.SHOTS) fs.copyFileSync(pdf, path.join(process.env.SHOTS, 'list.pdf'));

  const mini = await appears('browser-window-created', () => key('M', 'control'));
  await mini.webContents.settle();
  if (process.env.SHOTS) fs.writeFileSync(path.join(process.env.SHOTS, 'mini.png'), (await mini.capturePage()).toPNG());
  const inMini = (code) => mini.webContents.executeJavaScript(code);
  const open = await inMini('document.querySelectorAll("li").length');
  await inMini('document.querySelector("input").click()');
  // The change goes from there to the main process, to the main window, and back.
  while (!saved().todos[0].done || (await inMini('document.querySelectorAll("li").length')) === open) await new Promise((r) => setTimeout(r, 5));
  await step('mini', async () => {
    assert.strictEqual(await inMini('document.querySelector("header").textContent'), `${open - 1} open×`);
  });
  await inMini('document.querySelector("button").click()');

  // Running the app again adds to this one.
  const again = require('child_process').spawn(process.execPath, ['--headless', '--require', path.join(dir, 'again.js'), __dirname, '--add', 'From a terminal']);
  await new Promise((resolve) => again.once('close', resolve));
  await page.settle();
  await step('second-run', async () => assert.strictEqual((await texts())[0], 'From a terminal'));

  win.reload();
  await new Promise((resolve) => page.once('did-finish-load', resolve));
  await step('reloaded', async () => {
    assert.strictEqual((await texts()).length, 8);
    assert.strictEqual(await js('document.documentElement.dataset.theme'), 'dark');
  });
}
