// `webContents.debugger`: the DevTools protocol without a connection. What is about the window is
// answered here, the rest by `crates/inspect` in the page.
'use strict';

const EventEmitter = require('events');
const ui = native('ui');

const TYPES = { mousePressed: 'mouseDown', mouseReleased: 'mouseUp', mouseMoved: 'mouseMove', mouseWheel: 'mouseWheel', keyDown: 'keyDown', rawKeyDown: 'rawKeyDown', keyUp: 'keyUp', char: 'char' };
const modifiers = (bits = 0) => ['alt', 'control', 'meta', 'shift'].filter((_, i) => bits & (1 << i));
const COMMANDS = {
  'Browser.getVersion': (c) => ({ protocolVersion: '1.3', product: `Chrome/${process.versions.chrome}`, revision: '', userAgent: c.getUserAgent(), jsVersion: '' }),
  async 'Page.captureScreenshot'(c, { clip }) {
    const { devicePixelRatio: d } = clip ? await c.executeJavaScript('({ devicePixelRatio })') : {};
    const image = await c.capturePage(clip && { x: clip.x * d, y: clip.y * d, width: clip.width * d, height: clip.height * d });
    return { data: image.toPNG().toString('base64') };
  },
  async 'Page.navigate'(c, { url }) {
    const frameId = String(c.id);
    return c.loadURL(url).then(() => ({ frameId, loaderId: frameId }), (e) => ({ frameId, errorText: e.message }));
  },
  'Page.printToPDF': async (c, { paperWidth, paperHeight, marginTop, marginBottom, marginLeft, marginRight, ...o }) => {
    const pageSize = paperWidth && paperHeight ? { width: paperWidth, height: paperHeight } : 'Letter';
    const margins = { top: marginTop, bottom: marginBottom, left: marginLeft, right: marginRight };
    for (const side in margins) margins[side] ??= 0.4;
    return { data: (await c.printToPDF({ ...o, pageSize, margins })).toString('base64') };
  },
  'Input.dispatchMouseEvent'(c, { type, x, y, button, clickCount, deltaX = 0, deltaY = 0, modifiers: bits }) {
    c.sendInputEvent({ type: TYPES[type], x, y, button: button === 'none' ? undefined : button, clickCount, deltaX: -deltaX, deltaY: -deltaY, modifiers: modifiers(bits) });
  },
  'Input.dispatchKeyEvent'(c, { type, key, text, modifiers: bits }) {
    if (type !== 'char') c.sendInputEvent({ type: TYPES[type], keyCode: key, modifiers: modifiers(bits) });
    if (text && (type === 'char' || type === 'keyDown') && key !== 'Enter') c.sendInputEvent({ type: 'char', keyCode: text });
  },
  'Input.insertText': (c, { text }) => c.insertText(text),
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
    contents.on('did-finish-load', () => this.#attached && this.emit('message', {}, 'Page.loadEventFired', { timestamp: performance.now() / 1000 }, ''));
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
