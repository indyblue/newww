// What is global in a dedicated worker, and its start.
class WorkerGlobalScope extends EventTarget { constructor() { throw new TypeError('Illegal constructor'); } }
class DedicatedWorkerGlobalScope extends WorkerGlobalScope {}
class WorkerLocation { constructor(url) { const u = new URL(url); for (const k of ['href', 'origin', 'protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash']) Object.defineProperty(this, k, { value: u[k], enumerable: true }); } toString() { return this.href; } }
class WorkerNavigator { constructor(o) { Object.assign(this, o); } get storage() { return native.part('files').storage(); } }
const start = (port, url, name, module, navigator) => {
  const g = globalThis;
  const define = o => { for (const k in o) Object.defineProperty(g, k, { value: o[k], writable: true, configurable: true }); };
  Object.setPrototypeOf(g, DedicatedWorkerGlobalScope.prototype);
  define({
    self: g, name, location: new WorkerLocation(url), origin: new URL(url).origin, isSecureContext: true, crossOriginIsolated: false,
    navigator: new WorkerNavigator({ ...navigator, appName: 'Netscape', product: 'Gecko', languages: [navigator.language] }),
    WorkerGlobalScope, DedicatedWorkerGlobalScope, WorkerLocation, WorkerNavigator,
    postMessage: (value, transfer) => port.postMessage(value, transfer),
    close: () => native.closeWorker(),
    importScripts: (...urls) => { if (module) throw new TypeError('Module workers use import.'); for (const u of urls.map(u => new URL(u, url).href)) native.run(u); },
  });
  // Animation frames, by the clock.
  let next = 0, waiting = new Map(), timer = 0;
  const frame = () => {
    const now = performance.now(), l = waiting;
    timer = 0;
    waiting = new Map();
    for (const f of l.values()) {
      try { f(now); } catch (e) { reportError(e); }
    }
  };
  define({
    requestAnimationFrame(f) {
      if (typeof f !== 'function') throw new TypeError('The callback provided as parameter 1 is not a function.');
      waiting.set(++next, f);
      timer ||= setTimeout(frame, 1000 / 60 - performance.now() % (1000 / 60));
      return next;
    },
    cancelAnimationFrame: id => void waiting.delete(id),
  });
  const open = () => {
    port.onmessage = e => g.dispatchEvent(new MessageEvent('message', { data: e.data, ports: e.ports }));
    port.onmessageerror = () => g.dispatchEvent(new MessageEvent('messageerror'));
  };
  if (!module) { try { native.run(url); } finally { open(); } return; }
  // Messages wait until the module has run.
  return native.import(url).finally(open);
};
return { start };
