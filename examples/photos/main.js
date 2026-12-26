// A photo editor: light and color, crop, turn; the picture itself stays as it is until it is saved.
//   newww examples/photos [picture]
const { app, BrowserWindow, Menu, clipboard, dialog, ipcMain, nativeImage, nativeTheme } = require('newww');
const fs = require('fs');
const path = require('path');

const READ = [{ name: 'Pictures', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp', 'svg'] }];
const WRITE = [
  { name: 'JPEG', extensions: ['jpg', 'jpeg'] },
  { name: 'PNG', extensions: ['png'] },
];

let win;
/** Undefined for the painted picture and for pasted ones. */
let file;

const tell = (command, ...args) => win.webContents.send('command', command, ...args);
const command = (name) => () => tell(name);

function show(name) {
  file = path.resolve(name);
  app.addRecentDocument(file);
  win.setTitle(`${path.basename(file)} – Photos`);
  tell('show', fs.readFileSync(file));
}
async function open() {
  const { canceled, filePaths } = await dialog.showOpenDialog(win, { filters: READ });
  if (!canceled) show(filePaths[0]);
}
async function save() {
  const { name, dir } = path.parse(file ?? path.join(app.getPath('pictures'), 'picture'));
  const { canceled, filePath } = await dialog.showSaveDialog(win, { defaultPath: path.join(dir, `${name} edited.jpg`), filters: WRITE });
  if (!canceled) tell('save', filePath, /\.png$/i.test(filePath) ? 'image/png' : 'image/jpeg');
}
function paste() {
  const picture = clipboard.readImage();
  if (!picture.isEmpty()) tell('show', picture.toPNG());
}

ipcMain.on('dropped', (_event, name) => show(name));
ipcMain.on('write', (_event, name, bytes) => fs.writeFileSync(name, bytes));
ipcMain.on('copy', (_event, png) => clipboard.writeImage(nativeImage.createFromBuffer(Buffer.from(png))));

Menu.setApplicationMenu(
  Menu.buildFromTemplate([
    {
      label: 'File',
      submenu: [
        { label: 'Open…', accelerator: 'CmdOrCtrl+O', click: open },
        { label: 'Save As…', accelerator: 'CmdOrCtrl+S', click: save },
        { type: 'separator' },
        { role: 'quit' },
      ],
    },
    {
      label: 'Edit',
      submenu: [
        { label: 'Undo', accelerator: 'CmdOrCtrl+Z', click: command('undo') },
        { label: 'Redo', accelerator: 'CmdOrCtrl+Shift+Z', click: command('redo') },
        { type: 'separator' },
        { label: 'Copy', accelerator: 'CmdOrCtrl+C', click: command('copy') },
        { label: 'Paste', accelerator: 'CmdOrCtrl+V', click: paste },
      ],
    },
    {
      label: 'Picture',
      submenu: [
        { label: 'Turn Left', accelerator: 'CmdOrCtrl+Left', click: command('left') },
        { label: 'Turn Right', accelerator: 'CmdOrCtrl+Right', click: command('right') },
        { label: 'Mirror', accelerator: 'CmdOrCtrl+M', click: command('mirror') },
        { type: 'separator' },
        { label: 'Improve', accelerator: 'CmdOrCtrl+I', click: command('improve') },
        { label: 'Back to the Original', click: command('reset') },
      ],
    },
    { role: 'viewMenu' },
  ]),
);

app.whenReady().then(async () => {
  nativeTheme.themeSource = 'dark';
  win = new BrowserWindow({ width: 1040, height: 700, minWidth: 620, minHeight: 420, title: 'Photos', webPreferences: { preload: path.join(__dirname, 'preload.js') } });
  await win.loadFile('index.html');
  const name = process.argv.slice(2).find((a) => !a.startsWith('-'));
  if (name) show(name);
});
