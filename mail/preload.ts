import { contextBridge, ipcRenderer } from 'newww';
import type { MailBridge } from './types';

const bridge: MailBridge = {
  start: () => ipcRenderer.invoke('start'),
  action: request => ipcRenderer.invoke('action', request),
  preferHtml: value => ipcRenderer.invoke('prefer-html', value),
  folders: (account, settings) => ipcRenderer.invoke('folders', account, settings),
  preferences: (account, archive) => ipcRenderer.invoke('preferences', account, archive),
  demo: (index, request) => ipcRenderer.invoke('demo', index, request),
  cancel: id => ipcRenderer.send('cancel', id),
  activity: fn => { ipcRenderer.on('activity', (_, rows) => fn(rows)); },
  password: (current, next) => ipcRenderer.invoke('password', { current, next }),
  registration: () => ipcRenderer.invoke('registration'),
  importClient: (provider, id) => ipcRenderer.invoke('import-client', provider, id),
  connect: (...args) => ipcRenderer.invoke('connect', ...args),
  onMail: fn => { ipcRenderer.on('mail', (_, update) => fn(update)); },
};
contextBridge.exposeInMainWorld('fireChicken', bridge);
