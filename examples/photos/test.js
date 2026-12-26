// Drives the photo editor:
//   newww --headless --require examples/photos/test.js examples/photos
const { app, clipboard, dialog, nativeImage, Menu } = require('newww');
const assert = require('assert');
const fs = require('fs');
const os = require('os');
const path = require('path');

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'photos-'));
const saved = path.join(dir, 'saved.png');
dialog.showSaveDialog = async () => ({ canceled: false, filePath: saved });

app.once('browser-window-created', (_event, win) => {
  win.webContents.once('did-finish-load', () => {
    run(win)
      .then(
        () => (console.log('All steps passed.'), 0),
        (e) => (console.log(e), 1),
      )
      .then((code) => (fs.rmSync(dir, { recursive: true }), app.exit(code)));
  });
});

async function run(win) {
  const page = (code) => win.webContents.executeJavaScript(code);
  const until = async (what, f, expected = /** @type {unknown} */ (true)) => {
    let value;
    for (const end = Date.now() + 10000; ; await new Promise((r) => setTimeout(r, 20))) {
      if ((value = await f()) === expected) break;
      assert(Date.now() < end, `${what}: ${value}`);
    }
    console.log(`ok ${what}`);
    if (process.env.SHOTS) fs.writeFileSync(path.join(process.env.SHOTS, `${what}.png`), (await win.webContents.capturePage()).toPNG());
  };
  const menu = (label) => Menu.getApplicationMenu().items.flatMap((i) => i.submenu.items).find((i) => i.label === label).click();
  const info = () => page(`document.getElementById('info').textContent`);
  /** The color of a place in the shown picture, in parts of its size. */
  const color = (x, y) =>
    page(`(() => { const c = document.getElementById('picture'); return [...c.getContext('2d').getImageData(c.width * ${x}, c.height * ${y}, 1, 1).data].slice(0, 3).join(); })()`);
  const slide = (name, value) => page(`{ const i = document.querySelector('[name=${name}]'); i.value = ${value}; i.dispatchEvent(new Event('input', { bubbles: true })); i.dispatchEvent(new Event('change', { bubbles: true })); }`);
  const mouse = (type, x, y) => win.webContents.sendInputEvent({ type, x: Math.round(x), y: Math.round(y), button: 'left', clickCount: 1 });

  await until('landscape', info, '1600 × 1000');
  await until('counted', () => page(`document.getElementById('picture').dataset.counted > 0`));
  menu('Improve');
  await until('improved', () => page(`document.querySelector('[name=contrast]').value > 0`));
  menu('Undo');

  // Four fields: red and green above, blue and gray below.
  const picture = path.join(dir, 'fields.png');
  const bytes = Buffer.alloc(200 * 100 * 4, 255);
  for (let i = 0; i < 200 * 100; i++) {
    const [left, top] = [i % 200 < 100, Math.floor(i / 200) < 50];
    // BGRA
    bytes.set(top ? (left ? [0, 0, 200] : [0, 200, 0]) : left ? [200, 0, 0] : [100, 100, 100], i * 4);
  }
  fs.writeFileSync(picture, nativeImage.createFromBitmap(bytes, { width: 200, height: 100 }).toPNG());
  dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [picture] });
  menu('Open…');
  await until('opened', info, '200 × 100');
  assert.strictEqual(win.getTitle(), 'fields.png – Photos');
  const fields = async () => [await color(0.25, 0.25), await color(0.75, 0.25), await color(0.25, 0.75), await color(0.75, 0.75)].join(' ');
  const [red, green, blue, gray] = ['200,0,0', '0,200,0', '0,0,200', '100,100,100'];
  await until('fields', fields, [red, green, blue, gray].join(' '));

  await slide('brightness', 20);
  await until('brighter', () => color(0.75, 0.75), '120,120,120');
  await slide('brightness', 50);
  await slide('saturate', -100);
  await until('without color', async () => new Set((await color(0.25, 0.25)).split(',')).size, 1);
  menu('Undo');
  menu('Undo');
  await until('undone', () => color(0.75, 0.75), '120,120,120');
  menu('Redo');
  await until('redone', () => color(0.75, 0.75), '150,150,150');
  menu('Back to the Original');

  menu('Turn Right');
  await until('turned', fields, [blue, red, gray, green].join(' '));
  assert.strictEqual(await info(), '100 × 200');
  menu('Mirror');
  await until('mirrored', fields, [red, blue, green, gray].join(' '));
  menu('Turn Left');
  await until('turned back', fields, [blue, gray, red, green].join(' '));

  // Crops the right half.
  const box = await page(`(({ x, y, width, height }) => ({ x, y, width, height }))(document.getElementById('picture').getBoundingClientRect())`);
  mouse('mouseDown', box.x + box.width / 2, box.y + 1);
  mouse('mouseMove', box.x + box.width * 0.8, box.y + box.height / 2);
  await until('cropping', () => page(`!document.getElementById('crop').hidden`));
  mouse('mouseMove', box.x + box.width + 30, box.y + box.height + 30);
  mouse('mouseUp', box.x + box.width + 30, box.y + box.height + 30);
  await until('cropped', () => color(0.1, 0.75), green);
  assert.strictEqual(await color(0.1, 0.25), gray);

  menu('Save As…');
  await until('saved', info, 'Saved.');
  const { width, height } = nativeImage.createFromPath(saved).getSize();
  assert.deepStrictEqual([width, height > 90], [100, true]);
  menu('Copy');
  await until('copied', info, 'Copied.');
  assert.strictEqual(clipboard.readImage().getSize().width, 100);
  menu('Back to the Original');
  await until('original', info, '200 × 100');
  menu('Paste');
  await until('pasted', async () => (await info()).startsWith('100 × '));

  fs.writeFileSync(picture, 'no picture');
  menu('Open…');
  await until('no picture', info, 'This file is no picture.');
}
