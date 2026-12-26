// `MessageChannelMain`, `MessagePortMain`, and ports in messages between windows and the main process.
'use strict';

const EventEmitter = require('events');

const inner = new WeakMap();

/** A port as an event emitter: `message` with `{ data, ports }`, after `start()`, and `close`. */
class MessagePortMain extends EventEmitter {
  constructor(port) {
    super();
    inner.set(this, port);
    port.addEventListener('message', (e) => this.emit('message', { data: e.data, ports: e.ports.map(wrap) }));
    port.addEventListener('close', () => this.emit('close'));
  }
  postMessage(message, transfer) {
    inner.get(this).postMessage(message, unwrap(transfer));
  }
  start() {
    inner.get(this).start();
  }
  close() {
    inner.get(this).close();
  }
}
const wrap = (port) => new MessagePortMain(port);
/** The ports themselves, for a transfer list. */
function unwrap(ports = []) {
  if (!Array.isArray(ports)) throw new TypeError('Expected an array of ports');
  return ports.map((p, i) => {
    if (inner.has(p)) return inner.get(p);
    throw new TypeError(`Port at index ${i} is not a valid port`);
  });
}

class MessageChannelMain {
  constructor() {
    const { port1, port2 } = new MessageChannel();
    this.port1 = wrap(port1);
    this.port2 = wrap(port2);
  }
}

module.exports = { MessageChannelMain, MessagePortMain, wrap, unwrap };
