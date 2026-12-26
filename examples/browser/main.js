// Tabs with a page each: `WebContentsView`s below a toolbar, which is the window's own page.
//   newww examples/browser [address]
// For documentation and pages of your own. There is no sandbox, so stay away from the rest.
const { app, BrowserWindow, WebContentsView, Menu, ipcMain, clipboard, shell } = require('newww');
const path = require('path');

const BAR = 78;
const HOME = 'file://' + path.join(__dirname, 'home.html');

let win;
/** In the order of the tab strip. */
const tabs = [];
let active;

/** What was typed: an address, a file, or something to look up. */
function toURL(text) {
  text = text.trim();
  if (/^[a-z][a-z+.-]*:/i.test(text) && !/^localhost:|^[\w.-]+:\d+/.test(text)) return text;
  if (text.startsWith('/')) return 'file://' + encodeURI(text);
  if (/^localhost\b|^\d+(\.\d+){3}\b/.test(text)) return 'http://' + text;
  if (/^[^\s/]+\.[^\s/]{2,}/.test(text)) return 'https://' + text;
  return 'https://en.wikipedia.org/w/index.php?search=' + encodeURIComponent(text);
}

function layout() {
  const [width, height] = win.getContentSize();
  for (const tab of tabs) {
    tab.view.setVisible(tab === active);
    tab.view.setBounds({ x: 0, y: BAR, width, height: Math.max(0, height - BAR) });
  }
}
/** Tells the toolbar. */
function report() {
  if (win.isDestroyed()) return;
  const page = active?.view.webContents;
  win.webContents.send('state', {
    tabs: tabs.map((t) => ({ id: t.id, title: t.view.webContents.getTitle() || t.view.webContents.getURL(), loading: t.loading, active: t === active })),
    url: page?.getURL() === HOME ? '' : page?.getURL(),
    back: page?.canGoBack(),
    forward: page?.canGoForward(),
  });
  win.setTitle(`${page?.getTitle() || 'New Tab'} – Browser`);
}

function open(url = HOME, background = false) {
  const view = new WebContentsView();
  const page = view.webContents;
  const tab = { id: page.id, view, loading: false };
  tabs.splice(tabs.indexOf(active) + 1, 0, tab);
  win.contentView.addChildView(view);
  const loading = (on) => () => ((tab.loading = on), report());
  page.on('did-start-loading', loading(true));
  page.on('did-stop-loading', loading(false));
  page.on('did-fail-load', (_event, code, reason, address) => {
    // -3 is a download.
    if (code === -3) return;
    const text = `${address}\n${reason}`.replace(/[&<]/g, (c) => `&#${c.charCodeAt(0)};`);
    page.loadHTML(`<title>Not loaded</title><body style="font:16px system-ui;padding:3em"><h2>This page could not be loaded</h2><p style="white-space:pre-line">${text}`, address);
  });
  for (const event of ['page-title-updated', 'did-navigate', 'did-navigate-in-page']) page.on(event, report);
  page.setWindowOpenHandler((details) => (open(details.url), { action: 'deny' }));
  page.on('context-menu', (_event, at) => contextMenu(page, at));
  if (background) layout();
  else select(tab);
  page.loadURL(url).catch(() => {});
  if (url === HOME) focusBar('address');
  return tab;
}
/** Puts the keyboard into a field of the toolbar instead of the page. */
function focusBar(field) {
  win.webContents.focus();
  win.webContents.send('focus', field);
}
function select(tab) {
  active = tab;
  layout();
  active.view.webContents.focus();
  report();
}
function close(tab) {
  const i = tabs.indexOf(tab);
  tabs.splice(i, 1);
  win.contentView.removeChildView(tab.view);
  tab.view.webContents.close();
  if (!tabs.length) return win.close();
  if (tab === active) select(tabs[Math.min(i, tabs.length - 1)]);
  else report();
}
const step = (n) => () => select(tabs[(tabs.indexOf(active) + n + tabs.length) % tabs.length]);

function contextMenu(page, { linkURL, srcURL, mediaType, selectionText, isEditable, editFlags }) {
  const item = (label, click) => ({ label, click });
  /** @type {any[]} */
  const groups = [
    linkURL && [item('Open Link in New Tab', () => open(linkURL, true)), item('Copy Link Address', () => clipboard.writeText(linkURL)), item('Save Link As…', () => page.downloadURL(linkURL))],
    mediaType === 'image' && [item('Open Image in New Tab', () => open(srcURL, true)), item('Save Image As…', () => page.downloadURL(srcURL))],
    isEditable && [{ role: 'cut', enabled: editFlags.canCut }, { role: 'copy', enabled: editFlags.canCopy }, { role: 'paste' }],
    !isEditable && selectionText && [{ role: 'copy' }, item(`Look up “${selectionText.slice(0, 20)}”`, () => open(toURL(selectionText)))],
    [item('Back', () => page.goBack()), item('Forward', () => page.goForward()), item('Reload', () => page.reload())],
    [item('Print…', () => page.print()), item('Open in Other Browser', () => shell.openExternal(page.getURL()))],
  ];
  Menu.buildFromTemplate(groups.filter(Boolean).flatMap((g, i) => (i ? [{ type: 'separator' }, ...g] : g))).popup({ window: win });
}

const page = () => active.view.webContents;
const commands = {
  open: () => open(),
  select: (id) => select(tabs.find((t) => t.id === id)),
  close: (id) => close(tabs.find((t) => t.id === id)),
  go(text) {
    page().loadURL(toURL(text)).catch(() => {});
    page().focus();
  },
  back: () => page().goBack(),
  forward: () => page().goForward(),
  reload: () => page().reload(),
  find: (text, options) => (text ? page().findInPage(text, options) : page().stopFindInPage('clearSelection')),
  'stop-find': () => (page().stopFindInPage('keepSelection'), page().focus()),
};
for (const name in commands) ipcMain.on(name, (_event, ...args) => commands[name](...args));

Menu.setApplicationMenu(
  Menu.buildFromTemplate([
    {
      label: 'Tab',
      submenu: [
        { label: 'New Tab', accelerator: 'CmdOrCtrl+T', click: () => open() },
        { label: 'Close Tab', accelerator: 'CmdOrCtrl+W', click: () => close(active) },
        { label: 'Next Tab', accelerator: 'Ctrl+Tab', click: step(1) },
        { label: 'Previous Tab', accelerator: 'Ctrl+Shift+Tab', click: step(-1) },
        { type: 'separator' },
        { label: 'Address', accelerator: 'CmdOrCtrl+L', click: () => focusBar('address') },
        { label: 'Find…', accelerator: 'CmdOrCtrl+F', click: () => focusBar('find') },
        { label: 'Print…', accelerator: 'CmdOrCtrl+P', click: () => page().print() },
        { type: 'separator' },
        { role: 'quit' },
      ],
    },
    { role: 'editMenu' },
    {
      label: 'Page',
      submenu: [
        { label: 'Back', accelerator: 'Alt+Left', click: commands.back },
        { label: 'Forward', accelerator: 'Alt+Right', click: commands.forward },
        { label: 'Reload', accelerator: 'CmdOrCtrl+R', click: commands.reload },
      ],
    },
  ]),
);

app.whenReady().then(async () => {
  win = new BrowserWindow({ width: 1100, height: 760, minWidth: 420, minHeight: 300, webPreferences: { preload: path.join(__dirname, 'preload.js') } });
  win.on('resize', layout);
  await win.loadFile('index.html');
  const address = process.argv.slice(2).find((a) => !a.startsWith('-'));
  open(address && toURL(address));
});
