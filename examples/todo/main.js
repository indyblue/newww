// Main process: the window, the menu, and the list on disk.
const { app, BrowserWindow, Menu, dialog, ipcMain, nativeTheme } = require('newww');
const fs = require('fs');
const path = require('path');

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

function createWindow() {
  win = new BrowserWindow({
    width: 560,
    height: 720,
    minWidth: 380,
    minHeight: 420,
    title: 'Todo',
    backgroundColor: load().theme === 'dark' ? '#16181d' : '#f4f5f7',
    webPreferences: { preload: path.join(__dirname, 'preload.js') },
  });
  win.loadFile('index.html');
}

const send = (command) => () => win?.webContents.send('command', command);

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
});

app.whenReady().then(createWindow);
app.on('window-all-closed', () => app.quit());
