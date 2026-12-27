import { contextBridge, ipcRenderer } from 'newww';
import type { MailBridge } from './types';

const bridge: MailBridge = {
  start: () => ipcRenderer.invoke('start'),
  demo: (index, request) => ipcRenderer.invoke('demo', index, request),
  cancel: id => ipcRenderer.send('cancel', id),
  activity: fn => { ipcRenderer.on('activity', (_, rows) => fn(rows)); },
  registration: () => ipcRenderer.invoke('registration'),
  importClient: (provider, id) => ipcRenderer.invoke('import-client', provider, id),
  connect: (...args) => ipcRenderer.invoke('connect', ...args),
  onMail: fn => { ipcRenderer.on('mail', (_, update) => fn(update)); },
};
contextBridge.exposeInMainWorld('fireChicken', bridge);
