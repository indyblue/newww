// Run by `newww --test`.
const { test } = require('node:test');
const assert = require('node:assert');
const { app, BrowserWindow } = require('electron');

test('a test can open windows', async () => {
  await app.whenReady();
  const win = new BrowserWindow();
  await win.loadURL('data:text/html,<title>Hi</title>');
  assert.strictEqual(win.getTitle(), 'Hi');
});
