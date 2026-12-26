// The only things the page may ask the main process for.
const { contextBridge, ipcRenderer } = require('newww');

const subscribe = (channel, callback) => {
  const listener = (_event, ...args) => callback(...args);
  ipcRenderer.on(channel, listener);
  return () => ipcRenderer.off(channel, listener);
};

contextBridge.exposeInMainWorld('store', {
  load: () => ipcRenderer.invoke('load'),
  save: (state) => ipcRenderer.invoke('save', state),
  /** For the other windows: `{ add }` or `{ id, done }`. */
  change: (what) => ipcRenderer.send('change', what),
  /** Shows the menu of an item; resolves to what was picked. */
  menu: (todo) => ipcRenderer.invoke('menu', todo),
  onCommand: (callback) => subscribe('command', callback),
  onChange: (callback) => subscribe('change', callback),
});
