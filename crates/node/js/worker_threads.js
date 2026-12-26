'use strict';
const { Buffer } = require('buffer');
const process = require('process');
const w = native('worker');
const EventEmitter = require('events');
const { checkInteger, codedError, invalidArgType } = require('internal/errors');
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
define(MessagePort.prototype, { hasRef() { return w.state(this)[1]; } });
Object.defineProperty(MessagePort.prototype, Symbol.for('nodejs.util.inspect.custom'), {
  configurable: true,
  value(depth, options, inspect) {
    const [active, refed] = w.state(this) ?? [];
    return `MessagePort ${inspect({ active, refed }, options)}`;
  },
});
define(MessagePort.prototype, { addListener: MessagePort.prototype.on, removeListener: MessagePort.prototype.off });

/** Closed threads and those that do not listen look the same to the sender. */
function postMessageToThread(id, value, transferList, timeout) {
  if (typeof transferList === 'number' && timeout === undefined) { timeout = transferList; transferList = []; }
  checkInteger(id, 'threadId', 0);
  if (timeout !== undefined) checkInteger(timeout, 'timeout', 0);
  const fail = (code, text) => codedError(Error, `ERR_WORKER_MESSAGING_${code}`, text);
  return new Promise((resolve, reject) => {
    if (id === threadId) throw fail('SAME_THREAD', 'Cannot sent a message to the same thread');
    const { port1, port2 } = new MessageChannel();
    const end = (e) => { clearTimeout(timer); port1.close(); if (e) reject(e); else resolve(); };
    const lost = () => end(fail('FAILED', 'Cannot find the destination thread or listener'));
    const timer = timeout && setTimeout(end, timeout, fail('TIMEOUT', 'Sending a message to another thread timed out'));
    port1.on('close', lost);
    port1.on('message', (result) => {
      if (result === 'heard') end(); else if (result === 'threw') end(fail('ERRORED', 'The destination thread threw an error while processing the message')); else lost();
    });
    if (!w.postTo(id, { value, source: threadId, reply: port2 }, [port2, ...(transferList ?? [])])) lost();
  });
}
/** Hears what other threads send to this one. */
function hear(port) {
  port.on('message', ({ value, source, reply }) => {
    let result = 'threw';
    try { result = process.emit('workerMessage', value, source) ? 'heard' : 'nobody'; } catch { /* The sender is told. */ }
    reply.postMessage(result);
    reply.close();
  });
  port.unref();
}
const threadId = own?.id ?? 0;
if (own) hear(own.data.inbox);
else {
  const { port1, port2 } = new MessageChannel();
  w.setThread(0, port2);
  hear(port1);
}

const running = new Set();
class Worker extends EventEmitter {
  #handle; #port; #exit = Promise.withResolvers(); #channel;
  constructor(file, options = {}) {
    super();
    options ??= {};
    let main, isCode = !!options.eval;
    if (isCode) main = String(file);
    else if (file instanceof URL && file.protocol === 'data:') { isCode = true; main = `import(${JSON.stringify(file.href)})`; }
    else if (file instanceof URL) main = require('url').fileURLToPath(file);
    else if (typeof file !== 'string') throw invalidArgType('filename', ['string', 'URL'], file);
    else if (!/^(?:\/|\.\.?\/)/.test(file)) {
      const scheme = ['file://', 'data:'].find((s) => file.startsWith(s));
      throw codedError(TypeError, 'ERR_WORKER_PATH', `The worker script or module filename must be an absolute path or a relative path starting with './' or '../'.${scheme ? ` Wrap ${scheme} URLs with \`new URL\`.` : ''} Received "${file}"`);
    } else main = file;
    for (const k of ['argv', 'execArgv']) if (options[k] != null && !Array.isArray(options[k])) throw invalidArgType(`options.${k}`, 'Array', options[k]);
    const env = options.env == null || options.env === SHARE_ENV ? process.env : options.env;
    if (typeof env !== 'object') throw invalidArgType('options.env', ['object', 'undefined', 'null', 'worker_threads.SHARE_ENV'], env);
    const { port1, port2 } = new MessageChannel();
    this.#port = port1;
    const { Readable, Writable } = require('stream');
    const outputs = ['stdout', 'stderr'].map((name) => {
      const s = new Readable({ read() {} });
      if (!options[name]) s.on('data', (c) => process[name].write(c));
      return s;
    });
    const inbox = new MessageChannel();
    const stdin = options.stdin ? new MessageChannel() : null;
    this.stdin = stdin && new Writable({ write(chunk, _, cb) { stdin.port1.postMessage(chunk); cb(); }, final(cb) { stdin.port1.postMessage(null); cb(); } });
    const data = { workerData: options.workerData, port: port2, inbox: inbox.port1, stdin: stdin?.port2, environment };
    [this.#handle, this.threadId, this.#channel] = w.start({
      main, eval: isCode, name: options.name ?? '', execArgv: (options.execArgv ?? process.execArgv).map(String), argv: [process.execPath, isCode ? '[worker eval]' : require('path').resolve(main), ...(options.argv ?? []).map(String)],
      env: Object.entries(env).filter(([, v]) => v !== undefined).flatMap(([k, v]) => [k, `${v}`]),
    }, data, [port2, inbox.port1, ...(stdin ? [stdin.port2] : []), ...(options.transferList ?? [])], (event, v, bytes) => {
      if (event === 'error') this.emit('error', v);
      else if (event === 'output') outputs[v - 1].push(Buffer.from(bytes.buffer));
      else if (event === 'exit') {
        w.finish(this.#handle, this.#channel);
        running.delete(this);
        w.setThread(this.threadId);
        this.threadId = -1;
        this.threadName = null;
        port1.close();
        for (const type of ['message', 'messageerror']) this.removeAllListeners(type);
        for (const o of outputs) o.push(null);
        this.#exit.resolve(v);
        this.emit('exit', v);
      }
    });
    w.setThread(this.threadId, inbox.port2);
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
  const { port, stdin } = own.data;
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
  for (const fd of [1, 2]) {
    const s = new Writable({ write(chunk, _, cb) { w.output(fd, chunk); cb(); } });
    s.fd = fd;
    Object.defineProperty(process, fd === 1 ? 'stdout' : 'stderr', { value: s, writable: true, enumerable: true, configurable: true });
    native('process').setStdio(fd, s);
  }
  process._fatal = (e) => { try { w.fail(e); } catch { w.fail(new Error(require('internal/inspect').inspect(e))); } };
  const refuse = (what) => { throw codedError(TypeError, 'ERR_WORKER_UNSUPPORTED_OPERATION', `${what} is not supported in workers`); };
  for (const name of ['abort', 'chdir', 'execve', 'setuid', 'seteuid', 'setgid', 'setegid', 'setgroups', 'initgroups']) if (process[name]) process[name] = Object.assign(() => refuse(`process.${name}()`), { disabled: true });
  const { umask } = process;
  process.umask = (mask) => (mask === undefined ? umask() : refuse('Setting process.umask()'));
}
function checkPort(port) {
  const state = w.state(port);
  if (!state) throw codedError(TypeError, 'ERR_INVALID_ARG_TYPE', 'The "port" argument must be a MessagePort instance');
  return state;
}

module.exports = {
  isMainThread: !own, isInternalThread: false, threadId, threadName: own?.name ?? '', parentPort, workerData: own?.data.workerData ?? null, resourceLimits: {},
  Worker, MessageChannel, MessagePort, BroadcastChannel, SHARE_ENV, postMessageToThread,
  getEnvironmentData: (k) => environment.get(k),
  setEnvironmentData(k, v) { if (v === undefined) environment.delete(k); else environment.set(k, v); },
  receiveMessageOnPort(port) { checkPort(port); const r = w.receive(port); return r && { message: r[0] }; },
  markAsUntransferable(o) { w.mark(o, false); },
  markAsUncloneable(o) { w.mark(o, true); },
  isMarkedAsUntransferable: w.isUntransferable,
  moveMessagePortToContext(port) {
    if (!checkPort(port)[0]) throw codedError(Error, 'ERR_CLOSED_MESSAGE_PORT', 'Cannot send data on closed MessagePort');
    return port;
  },
};
