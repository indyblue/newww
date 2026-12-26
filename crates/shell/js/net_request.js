// `net.request`: the older interface, on top of `net.fetch`.
'use strict';

const { Readable, Writable } = require('stream');

class IncomingMessage extends Readable {
  #reader;
  constructor({ status, statusText, headers, body }) {
    super();
    this.statusCode = status;
    this.statusMessage = statusText;
    this.headers = {};
    this.rawHeaders = [];
    for (const [k, v] of headers) {
      if (k === 'set-cookie') (this.headers[k] ??= []).push(v);
      else this.headers[k] = v;
      this.rawHeaders.push(k, v);
    }
    this.httpVersion = '1.1';
    this.httpVersionMajor = this.httpVersionMinor = 1;
    this.#reader = body?.getReader();
  }
  _read() {
    if (!this.#reader) return void this.push(null);
    this.#reader.read().then(({ done, value }) => this.push(done ? null : Buffer.from(value)), (e) => this.destroy(e));
  }
  _destroy(e, done) {
    this.#reader?.cancel().catch(() => {});
    done(e);
  }
}

class ClientRequest extends Writable {
  #options;
  #headers = new Map();
  #parts = [];
  #abort = new AbortController();
  #follow = null;
  /** Only for compatibility: the body is sent in one piece. */
  chunkedEncoding = false;
  constructor(options, listener) {
    super({ autoDestroy: false });
    if (typeof options === 'string' || options instanceof URL) options = { url: String(options) };
    let { url, protocol = 'http:', host, hostname, port, path = '/' } = options;
    url ??= `${protocol}//${hostname ?? host ?? 'localhost'}${port ? `:${port}` : ''}${path}`;
    if (!/^https?:/i.test(url)) throw new Error('ClientRequest only supports http: and https: protocols');
    this.#options = { ...options, url, method: (options.method ?? 'GET').toUpperCase() };
    for (const [k, v] of Object.entries(options.headers ?? {})) this.setHeader(k, v);
    if (listener) this.once('response', listener);
  }
  setHeader(name, value) {
    if (this.writableEnded) throw new Error("Can't set headers after they are sent");
    this.#headers.set(name.toLowerCase(), [name, value]);
  }
  getHeader(name) {
    return this.#headers.get(name.toLowerCase())?.[1];
  }
  removeHeader(name) {
    this.#headers.delete(name.toLowerCase());
  }
  _write(chunk, _encoding, done) {
    this.#parts.push(chunk);
    done();
  }
  _final(done) {
    done();
    this.#send().catch((e) => this.#abort.signal.aborted || this.destroy(e.cause ?? e));
  }
  async #send() {
    let { url, method, credentials, useSessionCookies, redirect = 'follow' } = this.#options;
    credentials ??= useSessionCookies ? 'include' : 'omit';
    const headers = [...this.#headers.values()].flatMap(([k, v]) => [].concat(v).map((v) => [k, String(v)]));
    let body = this.#parts.length ? Buffer.concat(this.#parts) : undefined;
    for (;;) {
      const manual = redirect === 'manual';
      const session = this.#options.session ?? require('newww').session.fromPartition(this.#options.partition);
      const response = await session.fetch(url, { method, headers, body, credentials, redirect, signal: this.#abort.signal });
      const to = manual && [301, 302, 303, 307, 308].includes(response.status) && response.headers.get('location');
      if (!to) {
        const message = new IncomingMessage(response);
        message.once('close', () => this.destroy());
        this.#abort.signal.addEventListener('abort', () => message.emit('aborted'));
        if (!this.emit('response', message)) message.resume();
        return;
      }
      url = new URL(to, url).href;
      if (response.status === 303 || (response.status < 303 && method === 'POST')) [method, body] = ['GET', undefined];
      this.#follow = false;
      const all = {};
      for (const [k, v] of response.headers) (all[k] ??= []).push(v);
      this.emit('redirect', response.status, method, url, all);
      if (!this.#follow) throw new Error('Redirect was cancelled');
    }
  }
  followRedirect() {
    if (this.#follow === null) throw new Error('followRedirect() called, but was not waiting for a redirect');
    this.#follow = true;
  }
  abort() {
    if (this.#abort.signal.aborted || this.destroyed) return;
    this.#abort.abort();
    this.emit('abort');
    this.destroy();
  }
  getUploadProgress() {
    return { active: this.writableEnded, started: this.writableEnded, current: 0, total: 0 };
  }
}
module.exports = { ClientRequest };
