const { contextBridge, ipcRenderer } = require('newww');

contextBridge.exposeInMainWorld('notebook', {
  load: () => ipcRenderer.invoke('load'),
  save: (text, as) => ipcRenderer.invoke('save', text, as),
  edited: () => ipcRenderer.send('edited'),
  restart: () => ipcRenderer.send('restart'),
  onRunAll: (callback) => ipcRenderer.on('run-all', () => callback()),
});
// Ports pass to the page as messages of its window.
ipcRenderer.on('runner', (event) => window.postMessage('runner', '*', event.ports));
