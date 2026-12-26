'use strict';
// `--watch`: files of the main process restart the app, all others reload its windows.

const { app, BrowserWindow } = require('newww');
const fs = require('fs');
const path = require('path');
const Module = require('module');

const IGNORED = /(^|\/)(node_modules|\.[^/]+)(\/|$)|(~|\.tmp|\.swp|\.log)$/;

exports.start = (dir, main) => {
  const changed = new Set();
  let timer;
  const apply = () => {
    const files = [...changed];
    changed.clear();
    if (files.some((f) => f === main || f in Module._cache)) {
      app.relaunch();
      app.exit(0);
    }
    for (const win of BrowserWindow.getAllWindows()) win.reload();
  };
  fs.watch(dir, { recursive: true }, (_type, name) => {
    if (!name || IGNORED.test(name)) return;
    changed.add(path.join(dir, name));
    // Editors write in several steps.
    clearTimeout(timer);
    timer = setTimeout(apply, 80);
  });
};
