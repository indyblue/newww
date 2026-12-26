const { contextBridge, ipcRenderer } = require('newww');

contextBridge.exposeInMainWorld('browser', {
  /** Commands of main.js. */
  send: (command, ...args) => ipcRenderer.send(command, ...args),
  on: (event, callback) => ipcRenderer.on(event, (_event, ...args) => callback(...args)),
});
