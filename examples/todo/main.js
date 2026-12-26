// Main process: the window, the menu, and the list on disk.
const { app, BrowserWindow, Menu, dialog, ipcMain, nativeTheme, clipboard, shell, Notification, Tray, globalShortcut } = require('newww');
const fs = require('fs');
const path = require('path');
const { share } = require('./share');

// Started a second time, the app hands its arguments to the first run and ends:
//   newww examples/todo --add "Buy milk"
const wanted = (argv) => argv.flatMap((a, i) => (argv[i - 1] === '--add' ? [a] : []));
if (!app.requestSingleInstanceLock()) app.exit();
app.on('second-instance', (_event, argv) => {
  for (const add of wanted(argv)) change({ add });
  win?.show();
  win?.focus();
});

const file = () => path.join(app.getPath('userData'), 'todos.json');

function load() {
  try {
    return JSON.parse(fs.readFileSync(file(), 'utf8'));
  } catch (e) {
    if (e.code !== 'ENOENT') console.error(`Ignoring ${file()}: ${e.message}`);
    return { todos: [] };
  }
}
// Written next to the old file and renamed, so a crash never leaves half a list.
function save(state) {
  const temp = file() + '.tmp';
  fs.writeFileSync(temp, JSON.stringify(state, null, 2));
  fs.renameSync(temp, file());
}

let win;
/** Applies `{ add }` or `{ id, done }` from elsewhere; the page of the main window owns the list. */
const change = (what) => win?.webContents.send('command', 'remote', what);
ipcMain.on('change', (_event, what) => change(what));

function createWindow() {
  win = new BrowserWindow({
    width: 560,
    height: 720,
    minWidth: 380,
    minHeight: 420,
    title: 'Todo',
    icon: 'icon.png',
    backgroundColor: load().theme === 'dark' ? '#16181d' : '#f4f5f7',
    webPreferences: { preload: path.join(__dirname, 'preload.js') },
  });
  win.loadFile('index.html').then(() => wanted(process.argv).forEach((add) => change({ add })));
  win.on('closed', () => app.quit());
}

/** Lets phones and other computers in the network see and edit the list. */
let shared;
async function toggleSharing() {
  if (shared) {
    shared.stop();
    shared = null;
    return dialog.showMessageBox(win, { message: 'Sharing is off.' });
  }
  shared = await share({
    list: () => load().todos,
    change,
    host: process.env.TODO_HOST,
  });
  const { response } = await dialog.showMessageBox(win, {
    message: 'Your list is shared in this network',
    detail: `Anyone with this address can read and change it:\n${shared.url}`,
    buttons: ['OK', 'Copy Address', 'Stop Sharing'],
  });
  if (response === 1) clipboard.writeText(shared.url);
  if (response === 2) toggleSharing();
}

/** A second window with the same preload script. */
let stats;
function showStats() {
  if (stats) return stats.focus();
  stats = new BrowserWindow({
    parent: win,
    width: 620,
    height: 420,
    minWidth: 360,
    minHeight: 300,
    title: 'Statistics',
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#16181d' : '#f4f5f7',
    webPreferences: { preload: path.join(__dirname, 'preload.js') },
  });
  stats.setMenu(null);
  stats.loadFile('stats.html');
  stats.on('closed', () => (stats = null));
}

/** Rich text that belongs to no todo. */
let notes;
const notesFile = () => path.join(app.getPath('userData'), 'notes.html');
function showNotes() {
  if (notes) return notes.focus();
  notes = new BrowserWindow({
    parent: win,
    width: 620,
    height: 560,
    minWidth: 360,
    minHeight: 240,
    title: 'Notes',
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#20232a' : '#ffffff',
    webPreferences: { preload: path.join(__dirname, 'preload.js') },
  });
  notes.setMenu(null);
  notes.loadFile('notes.html');
  notes.on('closed', () => (notes = null));
  notes.webContents.on('context-menu', (_event, { linkURL, selectionText, editFlags }) => {
    /** @type {import('newww').MenuItemOptions[]} */
    const link = [
      { label: 'Open Link', click: () => shell.openExternal(linkURL) },
      { label: 'Copy Address', click: () => clipboard.writeText(linkURL) },
      { type: 'separator' },
    ];
    Menu.buildFromTemplate([
      ...(linkURL ? link : []),
      { role: 'cut', enabled: editFlags.canCut },
      { role: 'copy', enabled: editFlags.canCopy },
      { role: 'paste', enabled: editFlags.canPaste },
      { type: 'separator' },
      { label: 'Add as Todo', enabled: !!selectionText, click: () => change({ add: selectionText.trim() }) },
    ]).popup({ window: notes });
  });
}
ipcMain.handle('load-notes', () => (fs.existsSync(notesFile()) ? fs.readFileSync(notesFile(), 'utf8') : ''));
ipcMain.on('save-notes', (_event, html) => fs.writeFileSync(notesFile(), html));
ipcMain.handle('find', ({ sender }, text, options) => {
  return new Promise((resolve) => {
    sender.once('found-in-page', (_event, result) => resolve(result));
    sender.findInPage(text, options);
  });
});
ipcMain.on('stop-find', ({ sender }) => sender.stopFindInPage('keepSelection'));

/** What is open, in a small window without a frame that stays on top. */
let mini;
function toggleMini() {
  if (mini) return mini.close();
  mini = new BrowserWindow({
    width: 260,
    height: 320,
    minWidth: 180,
    minHeight: 120,
    frame: false,
    alwaysOnTop: true,
    webPreferences: { preload: path.join(__dirname, 'preload.js') },
  });
  mini.loadFile('mini.html');
  mini.on('closed', () => (mini = null));
}

const send = (command) => () => win?.webContents.send('command', command);

/** As a list for word processors and mail, and as Markdown for everything else. */
function copyTodos() {
  const { todos } = load();
  const esc = (s) => s.replace(/[&<>]/g, (c) => `&#${c.charCodeAt(0)};`);
  clipboard.write({
    text: todos.map((t) => `- [${t.done ? 'x' : ' '}] ${t.text}`).join('\n'),
    html: `<ul>${todos.map((t) => `<li>${t.done ? `<s>${esc(t.text)}</s>` : esc(t.text)}</li>`).join('')}</ul>`,
  });
}

async function exportTodos() {
  const { canceled, filePath } = await dialog.showSaveDialog(win, {
    title: 'Export Todos',
    defaultPath: path.join(app.getPath('home'), 'todos.json'),
    filters: [{ name: 'JSON', extensions: ['json'] }],
  });
  if (!canceled) fs.writeFileSync(filePath, JSON.stringify(load(), null, 2));
}
async function importTodos() {
  const { canceled, filePaths } = await dialog.showOpenDialog(win, {
    title: 'Import Todos',
    filters: [{ name: 'JSON', extensions: ['json'] }],
  });
  if (canceled) return;
  try {
    const { todos } = JSON.parse(fs.readFileSync(filePaths[0], 'utf8'));
    if (!Array.isArray(todos)) throw new Error('The file has no todo list.');
    win.webContents.send('command', 'import', todos);
  } catch (e) {
    dialog.showErrorBox('Import failed', e.message);
  }
}

Menu.setApplicationMenu(
  Menu.buildFromTemplate([
    {
      label: 'File',
      submenu: [
        { label: 'New Todo', accelerator: 'CmdOrCtrl+N', click: send('new') },
        { type: 'separator' },
        { label: 'Import…', accelerator: 'CmdOrCtrl+O', click: importTodos },
        { label: 'Export…', accelerator: 'CmdOrCtrl+S', click: exportTodos },
        { label: 'Copy List', accelerator: 'CmdOrCtrl+Shift+C', click: copyTodos },
        // Asks for a printer or a PDF file. How it looks is up to `@media print` in style.css.
        { label: 'Print…', accelerator: 'CmdOrCtrl+P', click: () => win.webContents.print({ pageSize: 'A4' }) },
        { label: 'Share on Network…', click: toggleSharing },
        { type: 'separator' },
        { role: 'quit' },
      ],
    },
    { role: 'editMenu' },
    {
      label: 'View',
      submenu: [
        { label: 'All', accelerator: 'CmdOrCtrl+1', click: send('all') },
        { label: 'Active', accelerator: 'CmdOrCtrl+2', click: send('active') },
        { label: 'Done', accelerator: 'CmdOrCtrl+3', click: send('done') },
        { type: 'separator' },
        { label: 'Search', accelerator: 'CmdOrCtrl+F', click: send('search') },
        { label: 'Notes', accelerator: 'CmdOrCtrl+E', click: showNotes },
        { label: 'Statistics', accelerator: 'CmdOrCtrl+I', click: showStats },
        { label: 'Mini Window', accelerator: 'CmdOrCtrl+M', click: toggleMini },
        { label: 'Switch Theme', accelerator: 'CmdOrCtrl+T', click: send('theme') },
        { type: 'separator' },
        { role: 'zoomIn' },
        { role: 'zoomOut' },
        { role: 'resetZoom' },
        { role: 'toggleFullScreen' },
      ],
    },
    { label: 'Help', submenu: [{ role: 'about' }] },
  ]),
);

ipcMain.handle('menu', (_event, todo) => {
  return new Promise((resolve) => {
    const item = (label, value, more) => ({ label, click: () => resolve(value), ...more });
    const due = [['Today', 0], ['Tomorrow', 1], ['In a Week', 7]].map(([label, days]) => item(label, { due: days }));
    Menu.buildFromTemplate([
      item('Edit', 'edit'),
      { label: 'Due', submenu: [...due, { type: 'separator' }, item('No Date', { due: null }, { enabled: !!todo.due })] },
      {
        label: 'Repeat',
        submenu: [['Never', null], ['Every Day', 'days'], ['Every Week', 'weeks'], ['Every Month', 'months']].map(([label, repeat]) =>
          item(label, { repeat }, { type: 'radio', checked: (todo.repeat?.every ?? null) === repeat }),
        ),
      },
      {
        label: 'Priority',
        submenu: ['None', 'Low', 'Medium', 'High'].map((label, priority) =>
          item(label, { priority }, { type: 'radio', checked: todo.priority === priority }),
        ),
      },
      { type: 'separator' },
      { label: 'Copy Text', click: () => clipboard.writeText(todo.text) },
      item('Delete', 'remove'),
    ]).popup({ window: win, callback: () => resolve(null) });
  });
});

/** The icon in the desktop's tray, on desktops that have one. */
let tray;
function createTray() {
  const newTodo = () => (win.show(), win.focus(), send('new')());
  // From any program, where the desktop allows that.
  globalShortcut.register('CmdOrCtrl+Alt+N', newTodo);
  tray = new Tray('icon.png');
  tray.setContextMenu(
    Menu.buildFromTemplate([
      { label: 'Show', click: () => (win.show(), win.focus()) },
      { label: 'New Todo', accelerator: 'CmdOrCtrl+Alt+N', click: newTodo },
      { label: 'Mini Window', click: toggleMini },
      { type: 'separator' },
      { role: 'quit' },
    ]),
  );
  tray.on('click', () => (win.isVisible() ? win.hide() : win.show()));
  countInTray(load());
}
const countInTray = ({ todos }) => tray?.setToolTip(`Todo: ${todos.filter((t) => !t.done).length} open`);

/** One reminder per day for what is due. */
let reminded;
function remind() {
  const today = new Date().toLocaleDateString('sv');
  if (reminded === today) return;
  const due = load().todos.filter((t) => !t.done && t.due && t.due <= today);
  if (!due.length) return;
  reminded = today;
  const n = new Notification({ title: due.length === 1 ? 'Due today' : `${due.length} todos are due`, body: due.map((t) => t.text).join('\n') });
  n.on('click', () => win?.focus());
  n.show();
}

// Menus and dialogs follow the theme of the page.
const followTheme = ({ theme }) => (nativeTheme.themeSource = theme ?? 'system');
ipcMain.handle('load', () => {
  const state = load();
  followTheme(state);
  return state;
});
ipcMain.handle('save', (_event, state) => {
  followTheme(state);
  save(state);
  for (const w of [stats, mini]) w?.webContents.send('change', state);
  shared?.update();
  countInTray(state);
});

app.whenReady().then(() => {
  createWindow();
  if (process.env.TODO_QUIET) return;
  createTray();
  remind();
  setInterval(remind, 60_000).unref();
});
app.on('window-all-closed', () => app.quit());
