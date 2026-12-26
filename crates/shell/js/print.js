// Pages on paper: options of `printToPDF` and `print` in Electron's terms.
'use strict';

const fs = require('fs');
const { execFile } = require('child_process');

// Width and height in inches.
const SIZES = {
  A0: [33.11, 46.81], A1: [23.39, 33.11], A2: [16.54, 23.39], A3: [11.69, 16.54], A4: [8.27, 11.69], A5: [5.83, 8.27], A6: [4.13, 5.83],
  LEGAL: [8.5, 14], LETTER: [8.5, 11], TABLOID: [11, 17], LEDGER: [17, 11],
};

/** What the page needs, in CSS pixels. */
function layout(options = {}) {
  const { pageSize = 'Letter', landscape = false, margins = {}, scale = 1, printBackground = false, preferCSSPageSize = false, pageRanges = '' } = options;
  let [width, height] = typeof pageSize === 'string' ? (SIZES[pageSize.toUpperCase()] ?? []) : [pageSize.width, pageSize.height];
  if (!(width > 0 && height > 0)) throw new TypeError(`Unknown pageSize ${JSON.stringify(pageSize)}`);
  if (!(scale >= 0.1 && scale <= 2)) throw new RangeError('scale must be between 0.1 and 2');
  if (landscape) [width, height] = [height, width];
  const side = (name) => {
    const v = margins.marginType === 'none' ? 0 : (margins[name] ?? 0.4);
    if (!(v >= 0)) throw new TypeError(`Bad margin ${name}`);
    return v * 96;
  };
  const edges = ['top', 'right', 'bottom', 'left'].map(side);
  if (edges[0] + edges[2] >= height * 96 || edges[1] + edges[3] >= width * 96) throw new RangeError('The margins leave no room for content');
  const pages = String(pageRanges).split(',').filter((r) => r.trim()).map((r) => {
    const m = /^\s*(\d*)\s*(-?)\s*(\d*)\s*$/.exec(r);
    if (!m || !(m[1] || m[3])) throw new TypeError(`Bad page range ${r}`);
    return [+m[1] || 1, m[2] ? +m[3] || 1e6 : +m[1]];
  });
  return { width: width * 96, height: height * 96, margins: edges, scale, printBackground, pages, css: !!preferCSSPageSize };
}

/** Hands a PDF to the print service. */
function send(pdf, { deviceName, copies = 1, collate = true, duplexMode, color = true } = {}) {
  const args = ['-t', 'newww', '-n', String(copies)];
  if (deviceName) args.push('-d', deviceName);
  if (collate) args.push('-o', 'collate=true');
  if (duplexMode && duplexMode !== 'simplex') args.push('-o', `sides=two-sided-${duplexMode === 'longEdge' ? 'long' : 'short'}-edge`);
  if (!color) args.push('-o', 'print-color-mode=monochrome');
  return new Promise((resolve, reject) => {
    const child = execFile('lp', args, (e, _out, err) => (e ? reject(new Error(e.code === 'ENOENT' ? 'Printing needs CUPS (the lp command)' : err.trim() || e.message)) : resolve()));
    child.stdin.on('error', () => {});
    child.stdin.end(pdf);
  });
}

/** The printers `lpstat` knows. */
function printers() {
  const run = (...args) => new Promise((resolve) => execFile('lpstat', args, { env: { ...process.env, LC_ALL: 'C' } }, (e, out) => resolve(e ? '' : out)));
  return Promise.all([run('-e'), run('-d')]).then(([names, standard]) =>
    names.split('\n').filter(Boolean).map((name) => ({ name, displayName: name, description: '', status: 0, isDefault: standard.trim().endsWith(`: ${name}`), options: {} })));
}

/** What `window.print()` and `print()` without `silent` do: ask where to. */
async function choose(win, options) {
  const { dialog } = require('newww');
  const list = await printers();
  const buttons = ['Save as PDF…', ...(list.length ? ['Print'] : []), 'Cancel'];
  const { response } = await dialog.showMessageBox(win, {
    type: 'question', message: `Print “${win.webContents.getTitle()}”?`, buttons, defaultId: 0, cancelId: buttons.length - 1,
    detail: list.length ? `Printer: ${options.deviceName || (list.find((p) => p.isDefault) ?? list[0]).name}` : 'No printer is set up.',
  });
  if (buttons[response] === 'Cancel') return false;
  const background = { printBackground: true, ...options };
  if (response > 0) {
    await send(await win.webContents.printToPDF(background), { deviceName: list.some((p) => p.isDefault) ? undefined : list[0].name, ...options });
    return true;
  }
  const { filePath } = await dialog.showSaveDialog(win, { defaultPath: `${win.webContents.getTitle().replace(/[/\\]/g, '-') || 'page'}.pdf`, filters: [{ name: 'PDF', extensions: ['pdf'] }] });
  if (!filePath) return false;
  fs.writeFileSync(filePath, await win.webContents.printToPDF(background));
  return true;
}

module.exports = { layout, send, printers, choose };
