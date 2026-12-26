'use strict';
const { Buffer } = require('buffer');
const process = require('process');
const w = native('worker');
const EventEmitter = require('events');
const { codedError, invalidArgType } = require('internal/errors');
const own = w.own();
const SHARE_ENV = Symbol.for('nodejs.worker_threads.SHARE_ENV');
const environment = own?.data.environment ?? new Map();

// Node's ports are event emitters as well.
const handlers = Symbol('handlers');
const define = (o, list) => { for (const [k, value] of Object.entries(list)) Object.defineProperty(o, k, { value, writable: true, configurable: true }); };
function listen(port, type, f, once) {
  const wrapped = (e) => {
    if (once) port.off(type, f);
    f.call(port, type === 'message' ? e.data : type === 'messageerror' ? e.data ?? e : e.detail);
  };
  ((port[handlers] ??= new Map()).get(type) ?? port[handlers].set(type, []).get(type)).push([f, wrapped]);
  port.addEventListener(type, wrapped);
  if (type === 'message') port.start();
  if (type === 'close') w.watch(port);
  return port;
}
const { close } = MessagePort.prototype;
define(MessagePort.prototype, {
  close(cb) { if (typeof cb === 'function') this.once('close', cb); close.call(this); },
  on(type, f) { return listen(this, type, f, false); },
  once(type, f) { return listen(this, type, f, true); },
  off(type, f) {
    const list = this[handlers]?.get(type) ?? [], i = list.findIndex((x) => x[0] === f);
    if (i >= 0) this.removeEventListener(type, list.splice(i, 1)[0][1]);
    if (type === 'message' && list.length === 0 && i >= 0) this.unref();
    return this;
  },
  removeAllListeners(type) { for (const [t, list] of this[handlers] ?? []) if (type === undefined || t === type) for (const [f] of [...list]) this.off(t, f); return this; },
  listenerCount(type) { return this[handlers]?.get(type)?.length ?? 0; },
  emit(type, v) { this.dispatchEvent(type === 'message' ? new MessageEvent(type, { data: v }) : new CustomEvent(type, { detail: v })); return this.listenerCount(type) > 0; },
});
define(MessagePort.prototype, { addListener: MessagePort.prototype.on, removeListener: MessagePort.prototype.off });

const running = new Set();
class Worker extends EventEmitter {
  #handle; #port; #exit = Promise.withResolvers(); #channel;
  constructor(file, options = {}) {
    super();
    options ??= {};
    let main;
    if (options.eval) main = String(file);
    else if (file instanceof URL || (typeof file === 'string' && file.startsWith('file:'))) main = require('url').fileURLToPath(file);
    else if (typeof file !== 'string') throw invalidArgType('filename', ['string', 'URL'], file);
    else if (!/^(?:\/|\.\.?\/)/.test(file)) throw codedError(TypeError, 'ERR_WORKER_PATH', `The worker script or module filename must be an absolute path or a relative path starting with './' or '../'. Received "${file}"`);
    else main = file;
    if (options.argv != null && !Array.isArray(options.argv)) throw invalidArgType('options.argv', 'Array', options.argv);
    const env = options.env == null || options.env === SHARE_ENV ? process.env : options.env;
    if (typeof env !== 'object') throw invalidArgType('options.env', ['object', 'undefined', 'null', 'worker_threads.SHARE_ENV'], env);
    const { port1, port2 } = new MessageChannel();
    this.#port = port1;
    const captured = [1, 2].filter((fd) => options[fd === 1 ? 'stdout' : 'stderr']);
    const { Readable, Writable } = require('stream');
    const outputs = [1, 2].map(() => new Readable({ read() {} }));
    const stdin = options.stdin ? new MessageChannel() : null;
    this.stdin = stdin && new Writable({ write(chunk, _, cb) { stdin.port1.postMessage(chunk); cb(); }, final(cb) { stdin.port1.postMessage(null); cb(); } });
    const data = { workerData: options.workerData, port: port2, stdin: stdin?.port2, environment, captured };
    [this.#handle, this.threadId, this.#channel] = w.start({
      main, eval: !!options.eval, name: options.name ?? '', argv: [process.execPath, options.eval ? '[worker eval]' : require('path').resolve(main), ...(options.argv ?? []).map(String)],
      env: Object.entries(env).filter(([, v]) => v !== undefined).flatMap(([k, v]) => [k, `${v}`]),
    }, data, [port2, ...(stdin ? [stdin.port2] : []), ...(options.transferList ?? [])], (event, v, bytes) => {
      if (event === 'error') this.emit('error', v);
      else if (event === 'output') outputs[v - 1].push(Buffer.from(bytes.buffer));
      else if (event === 'exit') {
        w.finish(this.#handle, this.#channel);
        running.delete(this);
        this.threadId = -1;
        port1.close();
        for (const o of outputs) o.push(null);
        this.#exit.resolve(v);
        this.emit('exit', v);
      }
    });
    [this.stdout, this.stderr] = outputs;
    this.threadName = options.name ?? '';
    this.resourceLimits = options.resourceLimits ?? {};
    running.add(this);
    let online = false;
    // The first message says that the worker runs.
    port1.on('message', (m) => { if (online) this.emit('message', m); else { online = true; this.emit('online'); } });
    port1.on('messageerror', (e) => this.emit('messageerror', e));
    port1.unref();
    process.nextTick(() => process.emit('worker', this));
  }
  postMessage(...args) {
    if (this.threadId === -1) return;
    if (!args.length) throw codedError(TypeError, 'ERR_MISSING_ARGS', 'The "message" argument must be specified');
    this.#port.postMessage(...args);
  }
  terminate() {
    if (this.threadId === -1) return Promise.resolve();
    this.ref();
    w.terminate(this.#handle);
    return this.#exit.promise;
  }
  ref() { if (this.threadId !== -1) w.setRef(this.#handle, true); return this; }
  unref() { if (this.threadId !== -1) w.setRef(this.#handle, false); return this; }
  [Symbol.asyncDispose]() { return this.terminate(); }
}

let parentPort = null;
if (own) {
  const { port, captured, stdin } = own.data;
  parentPort = port;
  port.postMessage(null);
  const { Readable, Writable } = require('stream');
  // Without the option, there is nothing to read.
  const input = new Readable({ read() { stdin?.ref(); } });
  if (stdin) {
    stdin.on('message', (chunk) => { input.push(chunk && Buffer.from(chunk)); if (!chunk) stdin.close(); });
    stdin.unref();
  } else input.push(null);
  Object.defineProperty(process, 'stdin', { value: input, writable: true, enumerable: true, configurable: true });
  for (const fd of captured) {
    const s = new Writable({ write(chunk, _, cb) { w.output(fd, chunk); cb(); } });
    s.fd = fd;
    Object.defineProperty(process, fd === 1 ? 'stdout' : 'stderr', { value: s, writable: true, enumerable: true, configurable: true });
    native('process').setStdio(fd, s);
  }
  process._fatal = (e) => { try { w.fail(e); } catch { w.fail(new Error(require('internal/inspect').inspect(e))); } };
  process.chdir = () => { throw codedError(TypeError, 'ERR_WORKER_UNSUPPORTED_OPERATION', 'process.chdir() is not supported in workers'); };
}

module.exports = {
  isMainThread: !own, isInternalThread: false, threadId: own?.id ?? 0, threadName: own?.name ?? '', parentPort, workerData: own?.data.workerData ?? null, resourceLimits: {},
  Worker, MessageChannel, MessagePort, SHARE_ENV,
  getEnvironmentData: (k) => environment.get(k),
  setEnvironmentData(k, v) { if (v === undefined) environment.delete(k); else environment.set(k, v); },
  receiveMessageOnPort(port) { const r = w.receive(port); return r && { message: r[0] }; },
  markAsUntransferable() {}, markAsUncloneable() {}, isMarkedAsUntransferable: () => false, moveMessagePortToContext: (port) => port,
};
