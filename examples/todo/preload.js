// The only things the page may ask the main process for.
const { contextBridge, ipcRenderer } = require('newww');

contextBridge.exposeInMainWorld('store', {
  load: () => ipcRenderer.invoke('load'),
  save: (state) => ipcRenderer.invoke('save', state),
  /** Shows the menu of an item; resolves to what was picked. */
  menu: (todo) => ipcRenderer.invoke('menu', todo),
  onCommand: (callback) => {
    const listener = (_event, ...args) => callback(...args);
    ipcRenderer.on('command', listener);
    return () => ipcRenderer.off('command', listener);
  },
});
