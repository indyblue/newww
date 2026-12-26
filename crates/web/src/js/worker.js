// `Worker`. The thread itself is started by `worker.rs`.
const handler = Symbol('handler');
class Worker extends EventTarget {
  #thread; #port;
  constructor(url, options = {}) {
    super();
    url = new URL(url, globalThis.document?.baseURI ?? location.href).href;
    const { port1, port2 } = new MessageChannel();
    this.#port = port1;
    port1.onmessage = e => this.dispatchEvent(new MessageEvent('message', { data: e.data, ports: e.ports }));
    port1.onmessageerror = () => this.dispatchEvent(new MessageEvent('messageerror'));
    this.#thread = native.startWorker(url, options?.type === 'module', String(options?.name ?? ''), port2, (message, filename, lineno, colno) => {
      const e = new ErrorEvent('error', { message, filename, lineno, colno, cancelable: true });
      if (this.dispatchEvent(e)) console.error(`${message} (${filename}:${lineno}:${colno})`);
    });
  }
  postMessage(value, transfer) { this.#port.postMessage(value, transfer); }
  terminate() { this.#thread = null; this.#port.close(); }
}
for (const name of ['message', 'messageerror', 'error']) {
  Object.defineProperty(Worker.prototype, 'on' + name, {
    configurable: true, enumerable: true,
    get() { return this[handler]?.[name]?.f ?? null; },
    set(f) {
      const all = this[handler] ??= {};
      if (all[name]) all[name].f = f; else {
        all[name] = { f };
        this.addEventListener(name, e => { if (typeof all[name].f === 'function' && all[name].f.call(this, e) === false) e.preventDefault(); });
      }
    },
  });
}
return { Worker };
