// D-Bus calls that block, for the parts of Electron's API that give their answer at once.
'use strict';

const { Worker, receiveMessageOnPort } = require('worker_threads');
const { worker } = native('bus');

let link;
let last = 0;

/**
 * Makes a call as `Bus.call` takes it, on the session bus or the one at `address`, and returns the
 * results. With `until: { path, interface, member }` it waits for that signal, and returns what it
 * carries. A value with a type of its own is `{ variant: type, value }` here.
 */
function call({ address, until, timeout = 5000, ...message }) {
  if (!link) {
    const { port1, port2 } = new MessageChannel();
    const flag = new Int32Array(new SharedArrayBuffer(4));
    new Worker(worker, { eval: true, workerData: { port: port2, flag }, transferList: [port2] }).unref();
    link = { port: port1, flag };
  }
  const id = ++last;
  const end = Date.now() + timeout;
  link.port.postMessage({ id, address: address ?? process.env.DBUS_SESSION_BUS_ADDRESS, until, message: { ...message, timeout } });
  for (;;) {
    const seen = Atomics.load(link.flag, 0);
    const got = receiveMessageOnPort(link.port)?.message;
    // Answers to calls that took too long may still come.
    if (got && got.id !== id) continue;
    if (got) {
      if (got.body) return got.body;
      throw Object.assign(new Error(got.message), { dbusName: got.name });
    }
    const left = end - Date.now();
    if (left <= 0) throw new Error(`No reply to ${message.member}`);
    Atomics.wait(link.flag, 0, seen, left);
  }
}

module.exports = { call };
