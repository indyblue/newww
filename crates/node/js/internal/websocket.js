'use strict';
const ws = native('websocket');
const { fire, defineHandlers } = native('events');

class WebSocket extends EventTarget {
  #url; #socket; #state = 0; #protocol = ''; #queued = 0; #binary = 'blob';
  constructor(url, protocols = []) {
    super();
    let u;
    try { u = new URL(url, globalThis.location?.href); } catch { throw new DOMException(`Invalid URL: ${url}`, 'SyntaxError'); }
    if (u.protocol === 'http:') u.protocol = 'ws:';
    if (u.protocol === 'https:') u.protocol = 'wss:';
    if (!/^wss?:$/.test(u.protocol) || u.hash) throw new DOMException(`Invalid WebSocket URL: ${url}`, 'SyntaxError');
    if (!Array.isArray(protocols)) protocols = protocols && typeof protocols === 'object' && protocols.protocols ? [].concat(protocols.protocols) : typeof protocols === 'string' ? [protocols] : [];
    if (new Set(protocols).size !== protocols.length || protocols.some((p) => !/^[!#$%&'*+\-.^_`|~\w]+$/.test(p))) throw new DOMException('Invalid subprotocol', 'SyntaxError');
    this.#url = u.href;
    this.#socket = ws.connect(this.#url, protocols.join(', '), (...args) => this.#on(...args));
  }
  #on(event, a, b, clean, error) {
    switch (event) {
      case 'open':
        if (this.#state !== 0) return;
        this.#state = 1;
        this.#protocol = a;
        fire(this, 'Event', 'open');
        break;
      case 'text': case 'binary':
        if (this.#state !== 1) return;
        fire(this, 'MessageEvent', 'message', { data: event === 'text' ? a : this.#binary === 'blob' ? new Blob([a]) : a, origin: new URL(this.#url).origin });
        break;
      case 'sent': this.#queued -= a; break;
      case 'close':
        this.#state = 3;
        if (error !== undefined) {
          const e = new Error(error);
          fire(this, 'ErrorEvent', 'error', { message: e.message, error: e });
        }
        fire(this, 'CloseEvent', 'close', { code: a, reason: b, wasClean: clean });
    }
  }
  send(data) {
    if (this.#state === 0) throw new DOMException("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.", 'InvalidStateError');
    if (this.#state !== 1) return;
    if (data instanceof Blob) data = require('internal/blob').bytesOf(data);
    else if (!(data instanceof ArrayBuffer) && !ArrayBuffer.isView(data)) data = String(data);
    this.#queued += ws.send(this.#socket, data);
  }
  close(code, reason = '') {
    if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999)) throw new DOMException('The close code must be 1000 or between 3000 and 4999', 'InvalidAccessError');
    if (new TextEncoder().encode(reason).length > 123) throw new DOMException('The close reason is too long', 'SyntaxError');
    if (this.#state >= 2) return;
    const opening = this.#state === 0;
    this.#state = 2;
    if (opening) ws.abort(this.#socket);
    else {
      ws.close(this.#socket, code, reason);
      // The server should answer; do not wait forever.
      const { setTimeout, setRef } = native('timers');
      setRef(setTimeout(() => ws.abort(this.#socket), 5000), false);
    }
  }
  get url() { return this.#url; }
  get readyState() { return this.#state; }
  get protocol() { return this.#protocol; }
  get extensions() { return ''; }
  get bufferedAmount() { return this.#queued; }
  get binaryType() { return this.#binary; }
  set binaryType(v) { if (v === 'blob' || v === 'arraybuffer') this.#binary = v; }
  get [Symbol.toStringTag]() { return 'WebSocket'; }
}
['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED'].forEach((k, value) => {
  Object.defineProperty(WebSocket, k, { value, enumerable: true });
  Object.defineProperty(WebSocket.prototype, k, { value, enumerable: true });
});
defineHandlers(WebSocket.prototype, ['open', 'message', 'error', 'close']);
exports.WebSocket = WebSocket;
