const { contextBridge, ipcRenderer, webUtils } = require('newww');

contextBridge.exposeInMainWorld('photos', {
  onCommand: (callback) => ipcRenderer.on('command', (_event, ...args) => callback(...args)),
  dropped: (file) => ipcRenderer.send('dropped', webUtils.getPathForFile(file)),
  write: (name, bytes) => ipcRenderer.send('write', name, bytes),
  copy: (png) => ipcRenderer.send('copy', png),
});
