// A notebook: cells of JavaScript with their results below, kept in a plain `.js` file.
//   newww examples/notebook [file]
// The cells run in a process of their own, so one that never ends can be stopped.
const { app, BrowserWindow, Menu, MessageChannelMain, dialog, ipcMain, shell, utilityProcess } = require('newww');
const fs = require('fs');
const path = require('path');

let win;
/** Undefined for a new notebook, as for the tour. */
let file;
let edited = false;
let runner;

const TOUR = path.join(__dirname, 'tour.js');
const FILTERS = [{ name: 'Notebooks', extensions: ['js', 'mjs'] }];

/** Starts over with nothing defined. The page gets a port to the new process. */
function restart() {
  runner?.kill();
  const { port1, port2 } = new MessageChannelMain();
  runner = utilityProcess.fork(path.join(__dirname, 'runner.js'), [], { cwd: file ? path.dirname(file) : app.getPath('home'), serviceName: 'Notebook runner' });
  runner.postMessage(null, [port1]);
  win.webContents.postMessage('runner', null, [port2]);
}

function showName() {
  win.setTitle(`${edited ? '• ' : ''}${file ? path.basename(file) : 'Untitled'} – Notebook`);
  win.setDocumentEdited(edited);
}

let first = TOUR;
ipcMain.handle('load', () => {
  edited = false;
  showName();
  const text = file || first ? fs.readFileSync(file ?? first, 'utf8') : '';
  first = undefined;
  restart();
  return text;
});
ipcMain.on('restart', restart);
ipcMain.on('edited', () => ((edited = true), showName()));
ipcMain.handle('save', async (_event, text, as) => {
  if (!file || as) {
    const { canceled, filePath } = await dialog.showSaveDialog(win, { defaultPath: file ?? 'notebook.js', filters: FILTERS });
    if (canceled) return false;
    file = filePath;
  }
  fs.writeFileSync(file, text);
  edited = false;
  showName();
  return true;
});

const save = (as) => win.webContents.executeJavaScript(`save(${!!as})`);
/** Whether the notebook may go: it is saved, or the user does not want it. */
async function finished() {
  if (!edited) return true;
  const { response } = await dialog.showMessageBox(win, { type: 'question', message: 'Save the changes to this notebook?', buttons: ['Save', 'Cancel', 'Don’t Save'], defaultId: 0, cancelId: 1 });
  return response === 2 || (response === 0 && save());
}
async function show(path) {
  if (!(await finished())) return;
  file = path;
  win.reload();
}
async function open() {
  const { canceled, filePaths } = await dialog.showOpenDialog(win, { filters: FILTERS });
  if (!canceled) show(filePaths[0]);
}

const tell = (command) => () => win.webContents.send(command);
Menu.setApplicationMenu(
  Menu.buildFromTemplate([
    {
      label: 'File',
      submenu: [
        { label: 'New', accelerator: 'CmdOrCtrl+N', click: () => show() },
        { label: 'Open…', accelerator: 'CmdOrCtrl+O', click: open },
        { label: 'Tour', click: () => ((first = TOUR), show()) },
        { type: 'separator' },
        { label: 'Save', accelerator: 'CmdOrCtrl+S', click: () => save() },
        { label: 'Save As…', accelerator: 'CmdOrCtrl+Shift+S', click: () => save(true) },
        { type: 'separator' },
        { role: 'quit' },
      ],
    },
    { role: 'editMenu' },
    {
      label: 'Run',
      submenu: [
        { label: 'Run All', accelerator: 'CmdOrCtrl+Shift+Enter', click: tell('run-all') },
        { label: 'Stop and Forget', accelerator: 'CmdOrCtrl+.', click: restart },
      ],
    },
    { role: 'viewMenu' },
  ]),
);

app.whenReady().then(() => {
  const name = process.argv.slice(2).find((a) => !a.startsWith('-'));
  if (name) file = path.resolve(name);
  win = new BrowserWindow({ width: 860, height: 820, minWidth: 420, minHeight: 300, webPreferences: { preload: path.join(__dirname, 'preload.js') } });
  win.on('close', async (event) => {
    if (!edited) return;
    event.preventDefault();
    if (await finished()) win.destroy();
  });
  // Links lead to the browser.
  win.webContents.setWindowOpenHandler(({ url }) => (shell.openExternal(url), { action: 'deny' }));
  win.loadFile('index.html');
});
app.on('quit', () => runner?.kill());
