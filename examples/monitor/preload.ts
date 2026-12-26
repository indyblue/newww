import { contextBridge, ipcRenderer } from 'newww';

contextBridge.exposeInMainWorld('system', {
  machine: () => ipcRenderer.invoke('machine'),
  sample: () => ipcRenderer.invoke('sample'),
  end: (pid: number) => ipcRenderer.invoke('end', pid),
});
