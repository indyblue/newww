// The other side of utility.js: gives the process its `parentPort`.
'use strict';

const EventEmitter = require('events');
const { bridge } = require('newww/port-bridge');
const { wrap, unwrap } = require('newww/ports');

class ParentPort extends EventEmitter {
  #waiting = [];
  #started = false;
  #bridge = bridge(2, (packet) => process.connected && send(packet), (data, ports) => {
    const event = { data, ports: ports.map(wrap) };
    if (this.#started) this.emit('message', event);
    else this.#waiting.push(event);
  });
  constructor() {
    super();
    process.on('message', this.#bridge.receive);
    // Listening starts it.
    this.on('newListener', (name) => name === 'message' && process.nextTick(() => this.start()));
  }
  start() {
    this.#started = true;
    for (const event of this.#waiting.splice(0)) this.emit('message', event);
  }
  pause() {
    this.#started = false;
  }
  postMessage(message, transfer) {
    this.#bridge.post(message, unwrap(transfer));
  }
}

const send = process.send.bind(process);
delete process.env.NEWWW_UTILITY;
delete process.env.ELECTRON_RUN_AS_NODE;
// It does not outlive the app.
process.on('disconnect', () => process.exit(0));
process._become('utility');
process.parentPort = new ParentPort();
// These belong to `child_process.fork`.
process.send = process.disconnect = undefined;
