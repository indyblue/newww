// `webContents.debugger`: the DevTools protocol without a connection. Little is about the
// window and answered here, the rest by `crates/inspect` in the page.
'use strict';

const EventEmitter = require('events');
const ui = native('ui');

const COMMANDS = {
  'Browser.getVersion': (c) => ({ protocolVersion: '1.3', product: `Chrome/${process.versions.chrome}`, revision: '', userAgent: c.getUserAgent(), jsVersion: '' }),
  'Network.setUserAgentOverride': (c, { userAgent }) => c.setUserAgent(userAgent),
  'Emulation.setUserAgentOverride': (c, { userAgent }) => c.setUserAgent(userAgent),
};

class Debugger extends EventEmitter {
  #contents;
  #attached;
  #session = 0;
  #next = 1;
  #calls = new Map();
  constructor(contents) {
    super();
    this.#contents = contents;
    contents.once('destroyed', () => this.#end('target closed'));
  }
  attach(version = '1.3') {
    if (this.#attached) throw new Error('Debugger is already attached to the target');
    if (!/^1(\.[0-3])?$/.test(version)) throw new Error('Requested protocol version is not supported');
    // What arrives of an earlier session is told apart by the number.
    this.#attached = ui.ask(this.#contents.id, 'debug', ++this.#session);
  }
  isAttached() {
    return !!this.#attached;
  }
  detach() {
    this.#end('target closed');
  }
  #end(reason) {
    if (!this.#attached) return;
    this.#attached = undefined;
    ui.debuggerDetach(this.#contents.id);
    for (const { reject } of this.#calls.values()) reject(new Error('target closed while handling command'));
    this.#calls.clear();
    this.emit('detach', {}, reason);
  }
  async sendCommand(method, params = {}) {
    if (!this.#attached) throw new Error('No target available');
    if (Object.hasOwn(COMMANDS, method)) return (await COMMANDS[method](this.#contents, params)) ?? {};
    const session = this.#session;
    await this.#attached;
    return new Promise((resolve, reject) => {
      if (!this.#attached || session !== this.#session) return reject(new Error('target closed while handling command'));
      const id = this.#next++;
      this.#calls.set(id, { resolve, reject });
      ui.debuggerSend(this.#contents.id, JSON.stringify({ id, method, params }));
    });
  }
  /** From the page: an answer, an event, or null when another debugger took over. */
  _receive(session, text) {
    if (session !== this.#session || !this.#attached) return;
    if (text === null) return this.#end('replaced_with_devtools');
    const { id, method, params, result, error } = JSON.parse(text);
    if (method) return this.emit('message', {}, method, params, '');
    const call = this.#calls.get(id);
    this.#calls.delete(id);
    if (error) call?.reject(new Error(error.message));
    else call?.resolve(result);
  }
}

module.exports = { Debugger };
