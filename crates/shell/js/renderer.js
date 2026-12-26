// The `newww` module inside windows, for preload scripts and pages with `nodeIntegration`.
'use strict';

const EventEmitter = require('events');
const page = native('page');

const calls = new Map();
let nextCall = 1;

class IpcRenderer extends EventEmitter {
  send(channel, ...args) {
    page.send(String(channel), page.pack(args), null);
  }
  invoke(channel, ...args) {
    return new Promise((resolve, reject) => {
      const data = page.pack(args);
      const id = nextCall++;
      calls.set(id, { resolve, reject, channel });
      page.send(String(channel), data, id);
    });
  }
  sendSync(channel, ...args) {
    return page.unpack(page.sendSync(String(channel), page.pack(args)));
  }
  postMessage(channel, message, transfer) {
    page.send(String(channel), page.pack([message], transfer), null);
  }
}
const ipcRenderer = new IpcRenderer();

page.onMessage((channel, data) => {
  const ports = [];
  const args = page.unpack(data, ports);
  ipcRenderer.emit(channel, { sender: ipcRenderer, ports }, ...args);
});
page.onReply((id, ok, data) => {
  const call = calls.get(id);
  calls.delete(id);
  const value = page.unpack(data);
  if (ok) return call?.resolve(value);
  const name = value.name && value.name !== 'Error' ? value.name + ': ' : '';
  call?.reject(new Error(`Error invoking remote method '${call.channel}': ${name}${value.message}`));
});

// Preload scripts and pages share one context, so this only defines a global. The API object is
// frozen, as code written for isolated contexts expects.
const contextBridge = {
  exposeInMainWorld(key, api) {
    if (key in globalThis) throw new Error(`Cannot bind an API on top of an existing property '${key}'`);
    freeze(api);
    Object.defineProperty(globalThis, key, { value: api, enumerable: true });
  },
};
function freeze(v) {
  if (v === null || typeof v !== 'object' || Object.isFrozen(v)) return;
  const proto = Object.getPrototypeOf(v);
  if (proto !== Object.prototype && proto !== null && !Array.isArray(v)) return;
  Object.freeze(v);
  Object.values(v).forEach(freeze);
}

const clipboard = {
  readText: () => page.clipboardRead(),
  writeText: (text) => page.clipboardWrite(String(text)),
};
const webFrame = {
  setZoomFactor: (f) => page.setZoom(+f),
  getZoomFactor: () => page.zoom(),
};

let remote;
module.exports = {
  ipcRenderer,
  contextBridge,
  clipboard,
  webFrame,
  get remote() {
    return (remote ??= require('newww/remote').connect(ipcRenderer));
  },
};
// In Electron, windows have these too.
Object.defineProperties(module.exports, Object.fromEntries(['shell', 'nativeImage'].map((k) => [k, { get: () => module.exports.remote[k], enumerable: true }])));

